//! What the server allows and refuses, and whom it tells what.

mod common;

use axum::body::{Body, Bytes};
use common::user::{DAY, User, deleted, json, proof, refused, space};
use common::{Folder, Server, config};
use freeink_cloud::news::PLACES;
use freeink_cloud::now;
use freeink_sync::Error;
use freeink_sync::api::{Api, Secret};
use freeink_sync::wire::*;
use futures_util::stream;
use std::collections::BTreeSet;
use uuid::Uuid;

#[test]
fn nobody_reaches_the_data_of_somebody_else() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let (mut ann, mut bob) = (User::new(&server, "ann"), User::new(&server, "bob"));
    let [note, page] = [1, 2].map(Uuid::from_u128);
    let part = ann.part(page, "secret");
    let push = ann.push(note, vec![part.clone()]).unwrap();
    let (hash, rev) = (part.body[0], part.rev);
    let session = ann.api.account().unwrap().sessions[0].id;
    let link = Uuid::new_v4();
    let new = PutLink {
        note,
        days: 30,
        parts: vec![LinkPart {
            part: MANIFEST,
            rev,
            body: vec![hash],
            files: Vec::new(),
        }],
    };
    ann.api.put_link(link, &new).unwrap();

    // Every request that needs a session, as somebody without one and as Bob.
    let routes: BTreeSet<&str> = concat!(
        include_str!("../src/http.rs"),
        include_str!("../src/http/links.rs")
    )
    .split(".route(")
    .skip(1)
    .filter_map(|rest| rest.split('"').nth(1))
    .collect();
    let mut tried = BTreeSet::from(["/v1/server", "/v1/accounts", "/v1/kdf", "/v1/sessions"]);
    tried.extend(["/health/live", "/health/ready", "/health/backup"]);
    // `links.rs` has those for everybody who has a link.
    tried.extend(["/v1/shared/{link}", "/v1/shared/{link}/{hash}"]);
    tried.extend(["/s", "/s/page.js", "/s/page.css"]);
    let mut ask = |route, method: &str, path: String, body: String| {
        tried.insert(route);
        let (status, _) = server.send(method, &path, None, body.clone());
        assert_eq!(status, 401, "{method} {path}");
        let (status, _) = server.send(method, &path, Some("wrong"), body.clone());
        assert_eq!(status, 401, "{method} {path}");
        let (status, answer) = server.send(method, &path, bob.api.token.as_deref(), body);
        (status, String::from_utf8_lossy(&answer).to_string())
    };
    let mut get = |route, path: String| ask(route, "GET", path, String::new());
    assert_eq!(get("/v1/notes/{note}", format!("/v1/notes/{note}")).0, 404);
    assert_eq!(
        get(
            "/v1/notes/{note}/{part}",
            format!("/v1/notes/{note}/{page}")
        )
        .0,
        404
    );
    assert_eq!(
        get("/v1/objects/{hash}", format!("/v1/objects/{hash}")).0,
        404
    );
    let changes = get("/v1/changes", "/v1/changes?after=0".into()).1;
    assert!(
        serde_json::from_str::<Changes>(&changes)
            .unwrap()
            .parts
            .is_empty()
    );
    assert!(!get("/v1/account", "/v1/account".into()).1.contains("ann"));
    let mut post = |route: &'static str, body: String| ask(route, "POST", route.into(), body);
    assert_eq!(post("/v1/objects/missing", json(&[hash])).1, json(&[hash]));
    assert_eq!(post("/v1/revisions/unknown", json(&[rev])).1, json(&[rev]));
    // The object is there, but not for Bob.
    let stolen = Push {
        seen: 0,
        ..push.clone()
    };
    assert_eq!(post("/v1/push", json(&stolen)).0, 422);
    // Neither a proof of Ann nor the id of her note helps him.
    let forget = |name| Forget {
        proof: proof(name),
        notes: vec![note],
    };
    assert_eq!(post("/v1/notes/forget", json(&forget("ann"))).0, 403);
    assert_eq!(post("/v1/notes/forget", json(&forget("bob"))).0, 200);
    let locks = |name| NewLocks {
        proof: proof(name),
        password: None,
        recovery: None,
        end_other_sessions: true,
    };
    let mut put = |body: String| ask("/v1/account/locks", "PUT", "/v1/account/locks".into(), body);
    assert_eq!(put(json(&locks("ann"))).0, 403);
    assert_eq!(put(json(&locks("bob"))).0, 200);
    let path = format!("/v1/sessions/{session}");
    assert_eq!(
        ask("/v1/sessions/{id}", "DELETE", path, String::new()).0,
        404
    );
    let delete = |name| json(&DeleteAccount { proof: proof(name) });
    assert_eq!(
        ask("/v1/account", "DELETE", "/v1/account".into(), delete("ann")).0,
        403
    );
    let path = format!("/v1/links/{link}");
    assert_eq!(
        ask("/v1/links", "GET", "/v1/links".into(), String::new()).1,
        "[]"
    );
    assert_eq!(
        ask("/v1/links/{link}", "PUT", path.clone(), json(&new)).0,
        409
    );
    assert_eq!(
        ask("/v1/links/{link}", "DELETE", path, String::new()).1,
        "null"
    );
    assert_eq!(ann.api.links().unwrap().len(), 1, "it is still there");
    assert_eq!(tried, routes, "a new request needs a test here");
    ann.api.end_link(link).unwrap();

    // Bob may use the same ids for his own things, and Ann does not notice.
    let part = bob.part(page, "of Bob");
    bob.push(note, vec![PushPart { rev, ..part }]).unwrap();
    bob.push(note, vec![deleted(MANIFEST)]).unwrap();
    assert_eq!(ann.history(note, page), ["secret"]);
    assert_eq!(ann.api.changes(0).unwrap().parts.len(), 1);
    assert_eq!(ann.api.account().unwrap().bytes, space(1, 2));
    let (status, _) = server.send(
        "DELETE",
        "/v1/account",
        bob.api.token.as_deref(),
        delete("bob"),
    );
    assert_eq!(status, 200);
    refused(bob.api.account(), Problem::SignIn);
    server.cloud.clear_deleted_accounts().unwrap();
    assert_eq!(ann.history(note, page), ["secret"]);
}

#[test]
fn every_refusal_can_be_read_by_a_program() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let ann = User::new(&server, "ann");
    let token = ann.api.token.as_deref();
    for (method, path, body, status, problem) in [
        ("GET", "/v1/changes?after=x", "", 400, Problem::Invalid),
        ("GET", "/v1/notes/x", "", 400, Problem::Invalid),
        ("GET", "/v1/objects/x", "", 400, Problem::Invalid),
        ("DELETE", "/v1/sessions/x", "", 400, Problem::Invalid),
        ("POST", "/v1/push", "{}", 400, Problem::Invalid),
        ("OPTIONS", "/v1/push", "", 404, Problem::NotFound),
        ("GET", "/v2/changes", "", 404, Problem::NotFound),
    ] {
        let (told, answer) = server.send(method, path, token, body);
        let failure: Failure = serde_json::from_slice(&answer).expect(path);
        assert_eq!((told, failure.error), (status, problem), "{path}");
    }
    // What a newer client says in addition does not matter.
    let (status, _) = server.send("GET", "/v1/changes?after=0&new=1", token, "");
    assert_eq!(status, 200);
    let (status, _) = server.send("POST", "/v1/kdf", None, r#"{"user": "ann", "new": 1}"#);
    assert_eq!(status, 200);
}

#[test]
fn bad_uploads_leave_nothing_behind() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    config.quota = 20 * 1024 * 1024;
    let server = Server::with(config);
    let mut ann = User::new(&server, "ann");
    let token = ann.api.token.clone();
    let put = |hash: Hash, body: Body| {
        let path = format!("/v1/objects/{hash}");
        server.send("PUT", &path, token.as_deref(), body).0
    };
    let content = vec![7; MAX_OBJECT];
    let hash = Hash::of(&content);
    let pieces = |bytes: Vec<u8>, broken: bool| {
        let pieces: Vec<_> = bytes
            .chunks(100_000)
            .map(|b| Ok(Bytes::copy_from_slice(b)))
            .collect();
        let end = broken.then(|| Err(std::io::Error::other("gone")));
        Body::from_stream(stream::iter(pieces.into_iter().chain(end)))
    };
    assert_eq!(put(hash, content[1..].to_vec().into()), 400, "damaged");
    assert_eq!(
        put(hash, pieces(content[1..].to_vec(), true)),
        400,
        "interrupted"
    );
    assert_eq!(put(Hash::of(b"ink"), pieces(b"ink".to_vec(), true)), 400);
    assert_eq!(put(Hash::of(b""), Body::empty()), 400, "empty");
    let large = vec![7; MAX_OBJECT + 1];
    assert_eq!(
        put(Hash::of(&large), large.clone().into()),
        413,
        "too large"
    );
    // Without a length that tells it before.
    assert_eq!(
        put(Hash::of(&large), pieces(large, false)),
        413,
        "too large"
    );
    let (status, _) = server.send("PUT", "/v1/objects/..%2F..%2Fx", token.as_deref(), "x");
    assert_eq!(status, 400);

    let files = |name: &str| {
        let mut files = 0;
        let store = freeink_cloud::objects::Store::open(&folder.0.to_string_lossy()).unwrap();
        let mut count = |_: &str, _| {
            files += 1;
            Ok(())
        };
        store.list(name, &mut count).unwrap();
        files
    };
    assert_eq!((files("objects"), files("incoming")), (0, 0));
    assert_eq!(ann.api.account().unwrap().bytes, 0);

    // Twice is once.
    assert_eq!(put(hash, pieces(content.clone(), false)), 204);
    assert_eq!(put(hash, content.clone().into()), 204);
    assert_eq!(ann.api.account().unwrap().bytes, MAX_OBJECT as u64);
    assert_eq!(ann.api.get(hash).unwrap(), content);
    // Not more than the quota, also if many come at the same time.
    ann.api.put(vec![8; MAX_OBJECT]).unwrap();
    refused(ann.api.put(vec![9; MAX_OBJECT]), Problem::QuotaExceeded);
    assert_eq!((files("objects"), files("incoming")), (2, 0));
}

#[test]
fn slow_clients_do_not_hold_up_the_others() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let path = format!("/v1/objects/{}", Hash::of(b"slow"));
    let token = ann.api.token.clone().unwrap();
    (0..20).for_each(|_| server.hang("PUT", &path, &token));
    let begin = std::time::Instant::now();
    ann.write(Uuid::from_u128(1), MANIFEST, "fast");
    assert!(begin.elapsed().as_secs() < 10);
}

#[test]
fn a_push_is_done_once_or_not_at_all() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let [note, one, two] = [1, 2, 3].map(Uuid::from_u128);
    let part = ann.part(one, "1");
    let first = ann.push(note, vec![part.clone()]).unwrap();
    // The answer was lost, so the client asks again, also after others went on.
    ann.write(note, one, "2");
    assert_eq!(ann.api.push(&first).unwrap().seq, 1);
    let later = Push {
        seen: 2,
        ..first.clone()
    };
    assert_eq!(ann.api.push(&later).unwrap().seq, 1);
    assert_eq!(ann.history(note, one), ["2", "1"]);

    let lacks = PushPart {
        body: vec![Hash::of(b"no")],
        ..deleted(two)
    };
    let both = vec![ann.part(one, "3"), lacks];
    match ann.push(note, both) {
        Err(Error::Refused(Problem::MissingObjects, _, missing)) => {
            assert_eq!(missing, [Hash::of(b"no")])
        }
        other => panic!("{other:?}"),
    }
    let old = Push {
        note,
        era: first.era,
        seen: 1,
        parts: vec![ann.part(two, "3")],
    };
    refused(ann.api.push(&old), Problem::Conflict);
    // Before the server came back from a backup, 2 was another change.
    let other = Push {
        era: Uuid::nil(),
        seen: 2,
        ..old.clone()
    };
    refused(ann.api.push(&other), Problem::Ahead);
    refused(ann.api.push(&Push { seen: 99, ..old }), Problem::Conflict);
    let again = PushPart {
        rev: part.rev,
        ..deleted(two)
    };
    refused(ann.push(note, vec![again, deleted(one)]), Problem::Invalid);
    // Reusing a revision on another note, as a copy, or mixed with a new part in a later push.
    let other_note = Uuid::from_u128(99);
    let cross_note = PushPart {
        rev: part.rev,
        ..deleted(one)
    };
    refused(ann.push(other_note, vec![cross_note]), Problem::Invalid);
    let as_copy = PushPart {
        rev: part.rev,
        copy: true,
        ..part.clone()
    };
    refused(ann.push(note, vec![as_copy]), Problem::Invalid);
    let mixed = vec![part.clone(), ann.part(two, "sneaky")];
    refused(ann.push(note, mixed), Problem::Invalid);
    refused(ann.push(note, vec![]), Problem::Invalid);
    refused(
        ann.push(note, vec![deleted(one), deleted(one)]),
        Problem::Invalid,
    );
    refused(
        ann.push(
            note,
            (0..=1000).map(|n| deleted(Uuid::from_u128(n))).collect(),
        ),
        Problem::Invalid,
    );
    assert_eq!(
        ann.history(note, one),
        ["2", "1"],
        "nothing of all this was done"
    );

    // The same, after one of the revisions has left the history.
    let both = vec![ann.part(one, "4"), ann.part(two, "4")];
    let both = ann.push(note, both).unwrap();
    ann.write(note, one, "5");
    ann.write(note, one, "6");
    server.cloud.upkeep(now() + 2 * DAY).unwrap();
    assert_eq!(ann.history(note, one), ["6", "5"]);
    assert_eq!(ann.api.push(&both).unwrap().seq, both.seen + 1);
    assert_eq!(ann.history(note, one), ["6", "5"]);

    refused(ann.api.changes(99), Problem::Ahead);
    let (status, _) = server.send("POST", "/v1/push", ann.api.token.as_deref(), "{\"note\":");
    assert_eq!(status, 400);
}

#[test]
fn long_lists_come_in_pieces_that_do_not_cut_a_push() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    for note in 1..=5u128 {
        let parts = (0..700).map(|n| deleted(Uuid::from_u128(note << 64 | n)));
        ann.push(Uuid::from_u128(note), parts.collect()).unwrap();
    }
    let (mut after, mut revs, mut digest) = (0, BTreeSet::new(), Digest::default());
    loop {
        let changes = ann.api.changes(after).unwrap();
        assert_eq!(changes.parts.len() % 700, 0);
        for part in &changes.parts {
            assert!(revs.insert(part.rev));
            digest.flip(part.rev);
        }
        after = changes.seq;
        if !changes.more {
            assert_eq!((revs.len(), digest), (3500, changes.digest));
            return;
        }
    }
}

#[test]
fn news_come_at_once_to_those_who_wait() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let (mut ann, mut bob) = (User::new(&server, "ann"), User::new(&server, "bob"));
    let [note, page] = [1, 2].map(Uuid::from_u128);
    ann.write(note, page, "one");
    let token = ann.api.token.clone().unwrap();
    let second = ann.api.token.clone();
    let mut second = Api::new(&server, second);
    let time = |ask: &mut dyn FnMut() -> Changes| {
        let begin = std::time::Instant::now();
        (ask(), begin.elapsed().as_secs_f64())
    };
    // What is new already, and a time that is over.
    let (changes, seconds) = time(&mut || second.wait_for_changes(0, 20).unwrap());
    assert!(changes.seq == 1 && seconds < 1.0);
    let (changes, seconds) = time(&mut || second.wait_for_changes(1, 1).unwrap());
    assert!(changes.seq == 1 && changes.parts.is_empty() && (1.0..2.0).contains(&seconds));

    let waiting = |count: usize| {
        let begin = std::time::Instant::now();
        while server.cloud.news.count() != count {
            assert!(begin.elapsed().as_secs() < 10, "{count} do not wait");
        }
    };
    let wait = |token: &str| {
        let mut api = Api::new(&server, Some(token.to_string()));
        time(&mut || api.wait_for_changes(1, 20).unwrap())
    };
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..PLACES).map(|_| scope.spawn(|| wait(&token))).collect();
        waiting(PLACES);
        // One more does not have to wait, and somebody else still can.
        let (changes, seconds) = wait(&token);
        assert!(changes.seq == 1 && seconds < 1.0);
        bob.write(note, page, "of Bob");
        assert_eq!(server.cloud.news.count(), PLACES, "that is nothing to Ann");
        let begin = std::time::Instant::now();
        ann.write(note, page, "two");
        for one in all {
            let (changes, _) = one.join().unwrap();
            assert_eq!((changes.seq, changes.parts.len()), (2, 1));
        }
        assert!(begin.elapsed().as_secs_f64() < 1.0);
    });
    waiting(0);

    // A device that was signed out meanwhile learns nothing more.
    let proof = proof("ann");
    let sign_in = json(&SignIn {
        user: "ann".into(),
        proof,
        device: "stolen".into(),
    });
    let (_, answer) = server.send("POST", "/v1/sessions", None, sign_in);
    let stolen: SignedIn = serde_json::from_slice(&answer).unwrap();
    std::thread::scope(|scope| {
        let mut api = Api::new(&server, Some(stolen.token));
        let ask = scope.spawn(move || api.wait_for_changes(2, 20));
        waiting(1);
        let sessions = ann.api.account().unwrap().sessions;
        let stolen = sessions.iter().find(|s| s.device == "stolen").unwrap();
        ann.api.end_session(stolen.id).unwrap();
        ann.write(note, page, "three");
        refused(ask.join().unwrap(), Problem::SignIn);
    });

    // The server does not wait for them when it ends.
    std::thread::scope(|scope| {
        let mut api = Api::new(&server, Some(token.clone()));
        let ask = scope.spawn(move || api.wait_for_changes(3, 20).unwrap());
        waiting(1);
        server.cloud.news.stop();
        assert_eq!(ask.join().unwrap().seq, 3);
        let (_, seconds) = time(&mut || second.wait_for_changes(3, 20).unwrap());
        assert!(seconds < 1.0);
    });
}

#[test]
fn accounts_open_with_password_or_recovery_code_only() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    config.registration = Registration::Invite;
    let mut server = Server::with(config.clone());
    let mut api = server.api();
    let mut register = |invite: Option<&str>| {
        api.register(
            "Ann@example.org",
            "password 1",
            invite.map(String::from),
            "one",
        )
    };
    refused(register(None).map(|_| ()), Problem::SignIn);
    refused(register(Some("wrong")).map(|_| ()), Problem::SignIn);
    let invite = server.cloud.new_invite().unwrap();
    let (access, code) = register(Some(&invite)).unwrap();
    refused(register(Some(&invite)).map(|_| ()), Problem::SignIn);
    let invite = server.cloud.new_invite().unwrap();
    let [(name, 30)] = &server.cloud.invites().unwrap()[..] else {
        panic!("one is open, and good for 30 days");
    };
    refused(register(Some(name)).map(|_| ()), Problem::SignIn); // the list is no secret
    refused(register(Some(&invite)).map(|_| ()), Problem::Taken);
    register(Some(&invite))
        .map(|_| ())
        .expect_err("the invitation is still good, not the name");
    let second = server.cloud.new_invite().unwrap();
    assert!(server.cloud.remove_invite(name).unwrap());
    assert!(server.cloud.remove_invite(&second).unwrap());
    assert!(!server.cloud.remove_invite(name).unwrap());
    assert_eq!(server.cloud.invites().unwrap(), []);
    refused(register(Some(&invite)).map(|_| ()), Problem::SignIn);

    let user = "ann@example.org";
    let mut other = server.api();
    let bad = [
        other.sign_in(user, "password 2", "two"),
        other.sign_in("nobody", "password 1", "two"),
        other.recover(user, &freeink_sync::crypto::new_recovery_code(), "two"),
    ];
    let messages = bad.map(|bad| bad.err().unwrap().to_string());
    assert!(messages.iter().all(|m| *m == messages[0]), "{messages:?}");
    // Nobody can find out which users there are.
    assert_eq!(
        server.cloud.kdf("nobody").unwrap(),
        server.cloud.kdf("Nobody").unwrap()
    );
    assert_ne!(
        server.cloud.kdf("nobody").unwrap(),
        server.cloud.kdf("nobody2").unwrap()
    );

    assert_eq!(
        other.sign_in(user, "password 1", "two").unwrap().key,
        access.key
    );
    let recovered = server.api().recover(user, &code, "three").unwrap();
    assert_eq!(recovered.key, access.key);
    // Whoever has the device, but neither the password nor the code, cannot lock the owner out.
    let no = Secret::Password("guess");
    refused(
        api.set_password(user, no, "x", &access.key, true),
        Problem::WrongProof,
    );
    refused(
        api.renew_recovery_code(user, no, &access.key),
        Problem::WrongProof,
    );
    refused(api.forget(user, no, &[MANIFEST]), Problem::WrongProof);
    let old = Secret::Password("password 1");
    api.set_password(user, old, "password 2", &access.key, false)
        .unwrap();
    let new_code = api
        .renew_recovery_code(user, Secret::RecoveryCode(&code), &access.key)
        .unwrap();
    assert!(server.api().sign_in(user, "password 1", "x").is_err());
    assert!(server.api().recover(user, &code, "x").is_err());
    assert_eq!(
        server.api().recover(user, &new_code, "x").unwrap().key,
        access.key
    );
    assert_eq!(
        server.api().sign_in(user, "password 2", "x").unwrap().key,
        access.key
    );

    let account = api.account().unwrap();
    assert_eq!((account.user.as_str(), account.sessions.len()), (user, 5));
    let two = account.sessions.iter().find(|s| s.device == "two").unwrap();
    assert!(!two.current);
    api.end_session(two.id).unwrap();
    refused(other.account(), Problem::SignIn);
    // Devices that nobody uses any more.
    let sql = "UPDATE sessions SET used = used - ?1 WHERE device = 'three'";
    server
        .cloud
        .db
        .write(|tx| Ok(tx.execute(sql, [181 * DAY])?))
        .unwrap();
    refused(server.api().account(), Problem::SignIn);
    server.cloud.upkeep(now()).unwrap();
    assert_eq!(api.account().unwrap().sessions.len(), 3);

    let new = Secret::Password("password 2");
    api.set_password(user, new, "password 2", &access.key, true)
        .unwrap();
    assert_eq!(api.account().unwrap().sessions.len(), 1);

    api.put(b"mine".into()).unwrap();
    refused(api.delete_account(user, old), Problem::WrongProof);
    api.delete_account(user, Secret::Password("password 2"))
        .unwrap();
    refused(api.account(), Problem::SignIn);
    server.cloud.clear_deleted_accounts().unwrap();
    assert!(
        !server
            .cloud
            .objects
            .has(&freeink_cloud::objects::name(1, &Hash::of(b"mine")))
            .unwrap()
    );

    config.registration = Registration::Closed;
    server = Server::with(config);
    refused(
        server.api().register("bob", "p", None, "x").map(|_| ()),
        Problem::SignIn,
    );
}
