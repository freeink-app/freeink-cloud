//! What a stranger, a client with a fault or a busy account cannot do to the others.

mod common;

use axum::body::Body;
use axum::http::Request;
use common::user::{User, refused};
use common::{Folder, Server, config};
use freeink_cloud::limits::AT_ONCE;
use freeink_cloud::{Cloud, http};
use freeink_sync::wire::*;
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use tower::ServiceExt;
use uuid::Uuid;

/// A server with limits, which the other tests do without.
fn strict(folder: &Folder) -> Server {
    Server::of(Cloud::open(config(&folder.0)).unwrap())
}

#[test]
fn guessing_passwords_takes_long() {
    let folder = Folder::new();
    let mut cloud = Cloud::open(config(&folder.0)).unwrap();
    cloud.limits.off = false;
    let server = Server::of(cloud);
    let mut api = server.api();
    let guess = SignIn {
        user: "ann".into(),
        proof: Proof::Password("guess".into()),
        device: String::new(),
    };
    let guess = || {
        let body = serde_json::to_vec(&guess).unwrap();
        server.send("POST", "/v1/sessions", None, body).0
    };
    let first: Vec<u16> = (0..30).map(|_| guess()).collect();
    assert!(first.iter().all(|status| *status == 401));
    assert_eq!(guess(), 429);
    refused(
        api.sign_in("bob", "x", "x").map(|_| ()),
        Problem::TooManyRequests,
    );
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
    assert!(server.metrics().lines().count() < 20);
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
