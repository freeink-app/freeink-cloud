//! What a stranger, a client with a fault or a busy account cannot do to the others.

mod common;

use axum::body::Body;
use axum::http::Request;
use common::user::{User, json, proof, refused};
use common::{Folder, Server, config};
use freeink_cloud::limits::AT_ONCE;
use freeink_cloud::{Cloud, http};
use freeink_sync::wire::*;
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;
use uuid::Uuid;

/// A server with limits, which the other tests do without.
fn strict(folder: &Folder) -> Server {
    Server::of(Cloud::open(config(&folder.0)).unwrap())
}

#[test]
fn guessing_passwords_takes_long() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    config.behind_proxy = true;
    let server = Server::of(Cloud::open(config).unwrap());
    let ann = User::new(&server, "ann");
    let guess = |user: &str, address: u8| {
        let ask = SignIn {
            user: user.into(),
            proof: Proof::Password("guess".into()),
            device: String::new(),
        };
        let from = format!("192.0.2.{address}");
        let headers = [("x-forwarded-for", from.as_str())];
        let body = json(&ask);
        server.ask("POST", "/v1/sessions", &headers, body).0
    };
    assert!((0..10).all(|_| guess("ann", 1) == 401));
    assert_eq!(guess("Ann", 1), 429);
    // The same address may still be that of another user. And it does not keep Ann out elsewhere.
    assert_eq!(guess("bob", 1), 401);
    assert!((0..20).all(|n| guess("ann", 2 + n % 2) == 401));
    assert_eq!(guess("ann", 4), 429, "all addresses together");

    // A stolen device may send from many addresses.
    let bearer = format!("Bearer {}", ann.api.token.as_ref().unwrap());
    let prove = |n: u8| {
        let from = format!("192.0.2.{}", 100 + n);
        let headers = [("authorization", &*bearer), ("x-forwarded-for", &from)];
        let wrong = proof("wrong");
        match n % 3 {
            0 => {
                let ask = json(&DeleteAccount { proof: wrong });
                server.ask("DELETE", "/v1/account", &headers, ask).0
            }
            1 => {
                let notes = Vec::new();
                let ask = json(&Forget {
                    proof: wrong,
                    notes,
                });
                server.ask("POST", "/v1/notes/forget", &headers, ask).0
            }
            _ => {
                let ask = json(&NewLocks {
                    proof: wrong,
                    password: None,
                    recovery: None,
                    end_other_sessions: false,
                });
                server.ask("PUT", "/v1/account/locks", &headers, ask).0
            }
        }
    };
    assert!((0..10).all(|n| prove(n) == 403));
    assert!((10..13).all(|n| prove(n) == 429));
}

#[test]
fn strangers_get_little_memory_and_few_lines_in_the_log() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let answer = |size| server.send("POST", "/v1/sessions", None, vec![b' '; size]);
    assert_eq!(answer(16 * 1024).0, 400);
    let (status, failure) = answer(16 * 1024 + 1);
    let failure: Failure = serde_json::from_slice(&failure).unwrap();
    assert_eq!((status, failure.error), (413, Problem::TooLarge));

    // Everybody can make up addresses and methods.
    for (method, path) in [
        ("GET", "/nothing"),
        ("GET", "/health/ready"),
        ("DELETE", "/v1/push"),
    ] {
        let folder = Folder::new();
        let server = strict(&folder);
        let ask = || server.send(method, path, None, "").0;
        assert!((0..30).all(|_| ask() != 429), "{path}");
        assert_eq!(ask(), 429, "{path}");
    }
    for n in 0..100 {
        server.send(&format!("METHOD{n}"), "/v1/push", None, "");
    }
    server.send("GET", "/v1/server", None, "");
    let metrics = server.metrics();
    assert!(metrics.lines().count() < 20);
    // Prometheus requires all samples of one metric family to stay in one contiguous block.
    let mut seen = Vec::new();
    for line in metrics.lines() {
        let family = line.split(['{', ' ']).next().unwrap();
        if seen.last() != Some(&family) {
            assert!(
                !seen.contains(&family),
                "interleaved metric {family}:\n{metrics}"
            );
            seen.push(family);
        }
    }
}

#[test]
fn a_silent_client_is_not_waited_for_but_a_device_that_waits_is() {
    let folder = Folder::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true) // the clock jumps when there is nothing to do
        .build()
        .unwrap();
    let mut token = None;
    for path in ["/v1/sessions", "/v1/push", "/v1/changes?after=0&wait=25"] {
        let server = Server::new(&folder);
        if token.is_none() {
            token = User::new(&server, "ann").api.token.clone();
        }
        let app = http::app(server.cloud.clone());
        let begin = stream::iter([Ok::<_, std::io::Error>("{")]);
        let is_silent = !path.contains("wait");
        let request = Request::builder()
            .method(if is_silent { "POST" } else { "GET" })
            .uri(path)
            .header(
                "authorization",
                format!("Bearer {}", token.as_ref().unwrap()),
            )
            .body(match is_silent {
                true => Body::from_stream(begin.chain(stream::pending())),
                false => Body::empty(),
            })
            .unwrap();
        let (status, seconds) = runtime.block_on(async {
            let begin = tokio::time::Instant::now();
            let answer = app.oneshot(request).await.unwrap();
            let status = answer.status().as_u16();
            answer.into_body().collect().await.unwrap();
            (status, begin.elapsed().as_secs())
        });
        let expected = if is_silent { (500, 30) } else { (200, 25) };
        assert_eq!((status, seconds), expected, "{path}");
    }
}

#[test]
fn an_account_has_only_so_many_requests_at_once() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let (mut ann, mut bob) = (User::new(&server, "ann"), User::new(&server, "bob"));
    let token = ann.api.token.clone().unwrap();
    (0..AT_ONCE - 1).for_each(|_| server.hang("POST", "/v1/push", &token));
    let begin = std::time::Instant::now();
    while ann.api.account().is_ok() {
        // Asking takes a place, too, so perhaps the last one got none.
        server.hang("POST", "/v1/push", &token);
        assert!(begin.elapsed().as_secs() < 10);
    }
    refused(ann.api.account(), Problem::TooManyRequests);
    bob.write(Uuid::from_u128(1), MANIFEST, "goes on");
}

#[test]
fn a_busy_account_does_not_hold_up_the_others() {
    let folder = Folder::new();
    let server = Server::new(&folder); // only four threads may work at the disk
    let (ann, mut bob) = (User::new(&server, "ann"), User::new(&server, "bob"));
    let many: Vec<Uuid> = (0..MAX_OBJECTS as u128).map(Uuid::from_u128).collect();
    let many = json(&many);
    let done = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..30 {
            scope.spawn(|| {
                let token = ann.api.token.as_deref();
                let ask = server.send("POST", "/v1/revisions/unknown", token, many.clone());
                assert_eq!(ask.0, 200);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        while done.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        let before = done.load(Ordering::SeqCst);
        bob.api.account().unwrap();
        let meanwhile = done.load(Ordering::SeqCst) - before;
        assert!(meanwhile < 6, "Bob had to wait for {meanwhile} of Ann");
    });
}

#[test]
fn the_accounts_together_cannot_fill_the_disk() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    let server = Server::of(Cloud::open(config.clone()).unwrap());
    User::new(&server, "ann");
    let there = server.cloud.db.read(|tx| server.cloud.room(tx)).unwrap();
    let there = there.unwrap().there;

    // Two of them fit, but not three.
    config.quota = there / 5 * 2;
    let open = Server::of(Cloud::open(config.clone()).unwrap());
    config.registration = Registration::Invite;
    let server = Server::of(Cloud::open(config).unwrap());
    let invite = server.cloud.new_invite().unwrap();
    let why = server.cloud.new_invite().unwrap_err().to_string();
    assert!(why.contains("FREEINK_QUOTA_MB"), "{why}");
    let mut bob = open.api();
    refused(
        bob.register("bob", "horse", None, "").map(drop),
        Problem::SignIn,
    );
    server
        .api()
        .register("bob", "horse", Some(invite), "")
        .unwrap();
    assert!(server.cloud.set_quota("bob", there).is_err());
    assert!(server.cloud.set_quota("bob", 1 << 20).unwrap());
    assert!(!server.cloud.set_quota("eve", 1 << 20).unwrap());
    server.cloud.new_invite().unwrap();
}
