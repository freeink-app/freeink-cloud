//! What the server keeps, and for how long.

mod common;

use common::user::{DAY, User, deleted, json, proof, refused, space};
use common::{Folder, Server, config};
use freeink_cloud::{Cloud, now, repair};
use freeink_sync::wire::*;
use uuid::Uuid;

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
    assert_eq!(ann.api.account().unwrap().bytes, space(1, 2));
    assert_eq!(repair::check(&server.cloud.config, None).unwrap(), []);
}

#[test]
fn an_hour_of_writing_does_not_fill_the_space() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let [note, page, other, gone] = [1, 2, 3, 4].map(Uuid::from_u128);
    let set = |sql: &str, value: i64| {
        let sql = |tx: &rusqlite::Transaction| Ok(tx.execute(sql, [value])?);
        server.cloud.db.write(sql).unwrap();
    };
    for part in [MANIFEST, other, gone] {
        ann.write(note, part, &format!("first {part}"));
    }
    // Every 10 seconds for an hour. In between, a page is deleted and two devices are in conflict.
    for n in 4..=363 {
        let mut parts = vec![ann.part(page, &format!("version {n:03} {}", "x".repeat(988)))];
        match n {
            100 => parts.extend([ann.part(MANIFEST, "without it"), deleted(gone)]),
            200 => {
                let lost = ann.part(page, "lost");
                parts.push(PushPart { copy: true, ..lost });
            }
            // Later than both, so what was there before is not the newest any more.
            300 => parts.extend([ann.part(MANIFEST, "last"), ann.part(other, "changed")]),
            _ => {}
        }
        ann.push(note, parts).unwrap();
    }
    let begin = (now() / DAY - 1) * DAY;
    set(
        "UPDATE revisions SET at = ?1 + seq * 10, until = (SELECT ?1 + min(seq) * 10 FROM revisions AS r
            WHERE r.note = revisions.note AND r.part = revisions.part AND NOT r.copy
                AND r.seq > revisions.seq) WHERE NOT copy",
        begin,
    );
    set(
        "UPDATE revisions SET at = ?1 + 2000, until = ?1 + 2000 WHERE copy",
        begin,
    );
    let digest = ann.api.changes(0).unwrap().digest;
    let mut kept = |after: i64| {
        server.cloud.thin_recent(begin + after).unwrap();
        assert_eq!(ann.api.changes(0).unwrap().digest, digest);
        let numbers = |text: String| text.get(8..11).unwrap_or(&text).to_string();
        let pages: Vec<_> = ann.history(note, page).into_iter().map(numbers).collect();
        let count = |ann: &mut User, part| ann.api.history(note, part).unwrap().len();
        let others = [MANIFEST, other, gone].map(|part| count(&mut ann, part));
        (pages, others, ann.api.account().unwrap().bytes)
    };
    let (pages, others, before) = kept(3600);
    assert_eq!((pages.len(), others), (361, [3, 2, 2]));
    // An hour later there is one of every 5 minutes, and the space is free. What was there when
    // something happened stays, and what came with it.
    let (pages, others, after) = kept(3700 + 3600);
    let special = ["200", "lost", "199", "100", "099"];
    assert!(
        special.iter().all(|n| pages.iter().any(|p| p == n)),
        "{pages:?}"
    );
    assert_eq!((pages.len(), others), (19, [3, 2, 2]));
    assert_eq!(before - after, space(361 - 19, 0));
    assert_eq!(repair::check(&server.cloud.config, None).unwrap(), []);
}

#[test]
fn a_large_word_file_has_a_shorter_history() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    config.quota *= 5;
    let server = Server::with(config);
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
    assert_eq!(ann.api.account().unwrap().bytes, space(0, 2));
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
    config.quota = space(3, 8);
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
    let again = part.clone();
    ann.push(note, vec![part]).unwrap();
    refused(ann.api.put(b"new ink".into()), Problem::QuotaExceeded);
    // A client with a fault sends the same again and again.
    let again = PushPart {
        rev: Uuid::new_v4(),
        ..again
    };
    refused(ann.push(note, vec![again]), Problem::QuotaExceeded);
    refused(
        ann.push(note, vec![deleted(Uuid::new_v4())]),
        Problem::QuotaExceeded,
    );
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
    assert_eq!(forget(&mut ann), space(2, 6));
    assert_eq!(ann.history(note, page), ["ten others"]);
    assert_eq!(ann.api.changes(0).unwrap().digest, digest);
    ann.api.put(b"new ink".into()).unwrap(); // and is not taken for an unused one
    let full = "UPDATE accounts SET quota = 0";
    let full = |tx: &rusqlite::Transaction| Ok(tx.execute(full, [])?);
    server.cloud.db.write(full).unwrap();
    ann.push(note, vec![deleted(MANIFEST)]).unwrap();
    assert_eq!(forget(&mut ann), space(2, 4));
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
fn a_clock_that_is_wrong_does_not_remove_the_history() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let [note, page] = [1, 2].map(Uuid::from_u128);
    ann.write(note, page, "old");
    ann.write(note, page, "new");
    let begin = now();
    server.cloud.take_care(begin).unwrap();
    let years = begin + 3000 * DAY;
    for minutes in [0, 1, 11, 60, 23 * 60] {
        server.cloud.take_care(years + minutes * 60).unwrap();
    }
    assert_eq!(ann.history(note, page), ["new", "old"]);
    // It is right again, and everything goes on.
    server.cloud.take_care(begin + 2 * DAY).unwrap();
    assert_eq!(ann.history(note, page), ["new", "old"]);
    server.cloud.take_care(begin + 20 * DAY).unwrap();
    server.cloud.take_care(begin + 40 * DAY).unwrap();
    server.cloud.take_care(begin + 60 * DAY).unwrap();
    server.cloud.take_care(begin + 85 * DAY).unwrap();
    assert_eq!(ann.history(note, page), ["new", "old"]);
    server.cloud.take_care(begin + 100 * DAY).unwrap();
    assert_eq!(ann.history(note, page), ["new"]);
}
