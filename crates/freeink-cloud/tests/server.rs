//! What the server allows, refuses, keeps and deletes.

mod common;

use axum::body::{Body, Bytes};
use common::user::{DAY, User, deleted, json, proof, refused};
use common::{Folder, Server, config};
use freeink_cloud::{Cloud, backup, now};
use freeink_sync::Error;
use freeink_sync::api::Secret;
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

    // Every request that needs a session, as somebody without one and as Bob.
    let routes: BTreeSet<&str> = include_str!("../src/http.rs")
        .split(".route(")
        .skip(1)
        .filter_map(|rest| rest.split('"').nth(1))
        .collect();
    let mut tried = BTreeSet::from(["/v1/server", "/v1/accounts", "/v1/kdf", "/v1/sessions"]);
    tried.extend(["/health/live", "/health/ready", "/metrics"]);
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
    assert_eq!(tried, routes, "a new request needs a test here");

    // Bob may use the same ids for his own things, and Ann does not notice.
    let part = bob.part(page, "of Bob");
    bob.push(note, vec![PushPart { rev, ..part }]).unwrap();
    bob.push(note, vec![deleted(MANIFEST)]).unwrap();
    assert_eq!(ann.history(note, page), ["secret"]);
    assert_eq!(ann.api.changes(0).unwrap().parts.len(), 1);
    assert_eq!(ann.api.account().unwrap().bytes, 6);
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
fn history_gets_thinner_and_keeps_what_was_good() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let [note, page] = [1, 2].map(Uuid::from_u128);
    let time = |cloud: &Cloud, sql: &str, value: i64| {
        cloud.db.write(|tx| Ok(tx.execute(sql, [value])?)).unwrap();
    };
    // One version every 20 minutes for 100 days would take long, so the times are set afterwards.
    for n in 0..60 {
        ann.write(note, page, &format!("version {n}"));
    }
    let begin = (now() / DAY - 10) * DAY;
    let sql = "UPDATE revisions SET until = ?1 + seq * 1200 WHERE until IS NOT NULL";
    time(&server.cloud, sql, begin);
    time(
        &server.cloud,
        "UPDATE sessions SET used = ?1",
        begin + 500 * DAY,
    );
    let digest = ann.api.changes(0).unwrap().digest;
    let kept = |ann: &mut User, after: i64| {
        server.cloud.upkeep(begin + after).unwrap();
        assert_eq!(ann.api.changes(0).unwrap().digest, digest);
        ann.history(note, page)
    };
    // 59 versions were replaced within 20 hours, three in each hour.
    assert_eq!(kept(&mut ann, DAY).len(), 60);
    let hourly = kept(&mut ann, 2 * DAY);
    assert_eq!(hourly.len(), 21);
    assert_eq!(hourly[..3], ["version 59", "version 58", "version 55"]);
    assert_eq!(kept(&mut ann, 9 * DAY), ["version 59", "version 58"]);

    // The newest version was fine for a year. Today somebody deletes all of it.
    let year = begin + 365 * DAY;
    assert_eq!(kept(&mut ann, 365 * DAY), ["version 59"]);
    ann.write(note, page, "damaged");
    time(
        &server.cloud,
        "UPDATE revisions SET until = ?1 WHERE until IS NOT NULL",
        year,
    );
    server.cloud.upkeep(year + 80 * DAY).unwrap();
    assert_eq!(ann.history(note, page), ["damaged", "version 59"]);
    server.cloud.upkeep(year + 91 * DAY).unwrap();
    assert_eq!(ann.history(note, page), ["damaged"]);
    // What no version needs goes, too.
    server.cloud.upkeep(year + 100 * DAY).unwrap();
    assert_eq!(ann.api.account().unwrap().bytes, 7);
    assert_eq!(backup::check(&server.cloud.config).unwrap(), 0);
}

#[test]
fn a_large_word_file_has_a_shorter_history() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let [large, small, gone] = [1, 2, 3].map(Uuid::from_u128);
    let begin = (now() / DAY - 100) * DAY;
    // The small one has a large picture, but always the same.
    let picture = ann.part(MANIFEST, &"p".repeat(1_100_000)).body;
    // Every 12 hours for 30 days, always another file.
    for n in 0..60 {
        for (note, size) in [(large, 1_100_000), (small, 1000), (gone, 1_100_000)] {
            let file = ann.part(MANIFEST, &format!("{note} {n} {}", "x".repeat(size)));
            let mut part = ann.part(MANIFEST, &format!("{note} {n}"));
            part.files = file.body;
            if note == small {
                part.files.extend(&picture);
            }
            ann.push(note, vec![part]).unwrap();
        }
    }
    ann.push(gone, vec![deleted(MANIFEST)]).unwrap();
    let set = |sql: &str| {
        let sql = |tx: &rusqlite::Transaction| Ok(tx.execute(sql, [begin])?);
        server.cloud.db.write(sql).unwrap();
    };
    // Three pushes for each version, and the first was replaced after 12 hours.
    set("UPDATE revisions SET until = ?1 + (seq + 2) / 3 * 43200 WHERE until IS NOT NULL");
    set("UPDATE notes SET deleted = ?1 + 30 * 86400 WHERE deleted IS NOT NULL");
    set("UPDATE sessions SET used = ?1 + 500 * 86400");
    let mut kept = |days: i64| {
        server.cloud.upkeep(begin + days * DAY + 1).unwrap();
        [large, small, gone].map(|note| ann.api.history(note, MANIFEST).unwrap().len())
    };
    // Of the large one: what is there, what was until today, and one of each of 14 days.
    assert_eq!(kept(30), [16, 38, 33]);
    assert_eq!(kept(43), [2, 31, 32]);
    // The last one before it was deleted is there as long as the note can come back.
    assert_eq!(kept(59), [1, 31, 32]);
    assert_eq!(kept(61), [1, 31, 1]);
}

#[test]
fn deleted_notes_can_come_back_for_a_month() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let [note, page] = [1, 2].map(Uuid::from_u128);
    let parts = vec![ann.part(page, "ink"), ann.part(MANIFEST, "title")];
    ann.push(note, parts).unwrap();
    ann.push(note, vec![deleted(MANIFEST)]).unwrap();
    let before = ann.api.changes(0).unwrap();
    server.cloud.upkeep(now() + 29 * DAY).unwrap();
    assert_eq!(ann.history(note, page), ["ink"]);
    assert_eq!(ann.api.history(note, MANIFEST).unwrap().len(), 2);

    server.cloud.upkeep(now() + 31 * DAY).unwrap();
    let after = ann.api.changes(0).unwrap();
    // A device that was away for so long still learns that the note is deleted.
    assert_eq!((after.digest, after.parts.len()), (before.digest, 2));
    assert!(after.parts.iter().all(|p| p.body.is_empty()));
    assert_eq!(ann.api.account().unwrap().bytes, 0);
    refused(ann.api.get(Hash::of(b"ink")), Problem::NotFound);
    let store = &server.cloud.objects;
    assert!(
        !store
            .has(&freeink_cloud::objects::name(1, &Hash::of(b"ink")))
            .unwrap()
    );

    // It is edited on that device, and all of it comes back.
    let parts = vec![ann.part(page, "ink"), ann.part(MANIFEST, "title")];
    ann.push(note, parts).unwrap();
    server.cloud.upkeep(now() + 32 * DAY).unwrap();
    let back = ann.api.note(note).unwrap();
    assert!(back.iter().all(|p| ann.api.get(p.body[0]).is_ok()));
}

#[test]
fn a_full_account_can_make_room_at_once() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    config.quota = 30;
    let server = Server::with(config);
    let mut ann = User::new(&server, "ann");
    let [note, other, page] = [1, 2, 3].map(Uuid::from_u128);
    ann.write(note, page, "ten bytes.");
    ann.write(note, page, "ten others");
    let shared = ann.part(page, "in both");
    ann.push(other, vec![shared.clone()]).unwrap();
    let part = PushPart {
        rev: Uuid::new_v4(),
        part: MANIFEST,
        ..shared
    };
    ann.push(note, vec![part]).unwrap();
    refused(ann.api.put(b"new ink".into()), Problem::QuotaExceeded);
    let digest = ann.api.changes(0).unwrap().digest;
    let forget = |ann: &mut User| {
        let ask = json(&Forget {
            proof: proof("ann"),
            notes: vec![note],
        });
        let token = ann.api.token.clone();
        let (status, _) = server.send("POST", "/v1/notes/forget", token.as_deref(), ask);
        assert_eq!(status, 200);
        ann.api.account().unwrap().bytes
    };

    // Of a note that is still there, only old versions go.
    assert_eq!(forget(&mut ann), 17);
    assert_eq!(ann.history(note, page), ["ten others"]);
    assert_eq!(ann.api.changes(0).unwrap().digest, digest);
    ann.api.put(b"new ink".into()).unwrap(); // and is not taken for an unused one
    ann.push(note, vec![deleted(MANIFEST)]).unwrap();
    assert_eq!(forget(&mut ann), 14);
    let left = ann.api.changes(0).unwrap().parts;
    assert!(left.iter().all(|p| p.body.is_empty() == (p.note == note)));
    assert_eq!(ann.history(other, page), ["in both"]);
    assert_eq!(ann.api.missing(&[Hash::of(b"new ink")]).unwrap(), []);
    let gone = freeink_cloud::objects::name(1, &Hash::of(b"ten others"));
    let begin = std::time::Instant::now();
    while server.cloud.objects.has(&gone).unwrap() {
        assert!(begin.elapsed().as_secs() < 10, "it is still on the disk");
    }
}

#[test]
fn objects_wait_a_week_for_their_push() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    ann.api.put(b"slow".into()).unwrap();
    server.cloud.upkeep(now() + 6 * DAY).unwrap();
    assert_eq!(ann.api.missing(&[Hash::of(b"slow")]).unwrap(), []);
    server.cloud.upkeep(now() + 8 * DAY).unwrap();
    assert_eq!(
        ann.api.missing(&[Hash::of(b"slow")]).unwrap(),
        [Hash::of(b"slow")]
    );
    ann.write(Uuid::from_u128(1), MANIFEST, "slow");
    // The server stopped before it wrote down an object.
    let stray = freeink_cloud::objects::name(1, &Hash::of(b"stray"));
    let stray = folder.0.join("objects").join(stray);
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::write(&stray, "stray").unwrap();
    server.cloud.upkeep(now()).unwrap();
    assert!(stray.exists());
    server.cloud.upkeep(now() + 2 * DAY).unwrap();
    assert!(!stray.exists());
    assert_eq!(ann.api.get(Hash::of(b"slow")).unwrap(), b"slow");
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
    refused(register(Some(&invite)).map(|_| ()), Problem::Taken);
    register(Some(&invite))
        .map(|_| ())
        .expect_err("the invitation is still good, not the name");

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
