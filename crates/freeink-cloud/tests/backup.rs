//! Backups, and what comes back from them. `devices.rs` has the part of the clients.

mod common;

use common::user::{DAY, User, space};
use common::{Folder, Server, config};
use freeink_cloud::{backup, now, repair};
use freeink_sync::wire::*;
use uuid::Uuid;

/// Reading a folder fails like a bad place on the disk.
fn bad_place(file: &std::path::Path) {
    std::fs::remove_file(file).unwrap();
    std::fs::create_dir(file).unwrap();
}

#[test]
fn a_backup_with_gaps_is_still_good_for_the_rest() {
    let folder = Folder::new();
    let at = |name: &str| folder.0.join(name);
    let to = at("backup").to_string_lossy().to_string();
    let config = |name: &str| config(&at(name));
    let server = Server::with(config("first"));
    let mut ann = User::new(&server, "ann");
    let [note, page] = [1, 2].map(Uuid::from_u128);
    ann.write(note, page, "old");
    ann.write(note, page, "new");
    ann.write(note, MANIFEST, "title");
    let first = backup::backup(&config("first"), &to).unwrap();
    assert_eq!((first.new, first.bad), (3, 0));
    // A second one writes only what is new, and another one in the same second gets its own name.
    ann.write(note, page, "newest");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = backup::backup(&config("first"), &to).unwrap();
    let third = backup::backup(&config("first"), &to).unwrap();
    assert_eq!((second.new, third.new), (1, 0));
    assert_ne!(third.name, second.name);

    let name = |content: &str| {
        let name = freeink_cloud::objects::name(1, &Hash::of(content.as_bytes()));
        at("backup/objects").join(name)
    };
    std::fs::write(name("newest"), "damaged").unwrap();
    bad_place(&name("title"));
    let bad = repair::check_backup(&config("first"), &to).unwrap();
    assert_eq!(bad, 2, "one that cannot be read does not hide the others");
    // A retry finds a damaged object from the first attempt at the destination.
    let leftover = at("second/objects").join(freeink_cloud::objects::name(1, &Hash::of(b"new")));
    std::fs::create_dir_all(leftover.parent().unwrap()).unwrap();
    std::fs::write(&leftover, "bad").unwrap();
    assert_eq!(backup::restore(&config("second"), &to, None).unwrap(), 2);
    assert_eq!(std::fs::read(leftover).unwrap(), b"new");
    assert!(
        backup::restore(&config("second"), &to, None).is_err(),
        "it is not empty"
    );
    assert_eq!(repair::check(&config("second"), None).unwrap(), []);
    let restored = Server::with(config("second"));
    let access = |tx: &rusqlite::Transaction| -> Result<(), freeink_cloud::Fault> {
        let none: i64 = tx.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))?;
        assert_eq!(none, 0, "a stolen backup must not open an account");
        assert!(!tx.prepare("PRAGMA foreign_key_check")?.exists([])?);
        Ok(())
    };
    restored.cloud.db.read(access).unwrap();
    let body = serde_json::to_vec(&SignIn {
        user: "ann".into(),
        proof: Proof::Password(format!("ann password {}", "x".repeat(32))),
        device: "again".into(),
    });
    let (_, answer) = restored.send("POST", "/v1/sessions", None, body.unwrap());
    let mut api = restored.api();
    api.token = Some(serde_json::from_slice::<SignedIn>(&answer).unwrap().token);
    let mut ann = User { api, seen: 0 };
    assert_eq!(ann.history(note, page), ["new"], "one of 5 minutes");
    let changes = ann.api.changes(0).unwrap();
    assert_eq!(changes.parts.len(), 1);
    assert_eq!(changes.digest.0, changes.parts[0].rev);
    assert!(changes.seq > 1 << 40, "numbers are never used twice");
    assert_eq!(ann.api.account().unwrap().bytes, space(1, 2));

    // An older copy by its name.
    assert_eq!(
        backup::restore(&config("third"), &to, Some(&first.name)).unwrap(),
        1
    );
}

#[test]
fn old_backups_go_and_take_their_objects_with_them() {
    let folder = Folder::new();
    let to = folder.0.join("backup");
    let mut config = config(&folder.0.join("data"));
    config.backup_keep = 3 * DAY;
    let server = Server::with(config.clone());
    let mut ann = User::new(&server, "ann");
    ann.write(Uuid::from_u128(1), MANIFEST, "kept");
    ann.api.put(b"unused".into()).unwrap();
    backup::backup(&config, &to.to_string_lossy()).unwrap();
    // As if there had been one every 12 hours for 8 days.
    let copy = std::fs::read_dir(to.join("db"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for n in 1..=16 {
        let time = now() - n * DAY / 2 - 60;
        std::fs::copy(&copy, to.join(format!("db/{time}.db"))).unwrap();
    }
    server.cloud.upkeep(now() + 8 * DAY).unwrap();
    let object = |content: &[u8]| {
        to.join("objects")
            .join(freeink_cloud::objects::name(1, &Hash::of(content)))
    };
    std::thread::sleep(std::time::Duration::from_millis(1100));
    backup::backup(&config, &to.to_string_lossy()).unwrap();
    let left = std::fs::read_dir(to.join("db")).unwrap().count();
    assert!(
        (6..=7).contains(&left),
        "all of two days and one or two of the third: {left}"
    );
    assert!(object(b"unused").exists(), "an old copy may need it");
    let later = |tx: &rusqlite::Transaction| {
        tx.execute("UPDATE removed SET at = at - ?1", [12 * DAY])?;
        let sql = "UPDATE done SET at = at - ?1 WHERE name LIKE 'tidy %'";
        Ok(tx.execute(sql, [12 * DAY])?)
    };
    server.cloud.db.write(later).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // A key that cannot delete is the best one for a backup.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let object = object(b"unused");
        let allow = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(object.parent().unwrap(), mode).unwrap();
        };
        allow(0o555);
        let done = backup::backup(&config, &to.to_string_lossy());
        allow(0o755);
        assert_eq!(done.unwrap().bad, 0);
        assert!(object.exists());
    }
    backup::backup(&config, &to.to_string_lossy()).unwrap();
    assert!(!object(b"unused").exists());
    assert!(object(b"kept").exists());
    // It is not asked for again and again. There may be a million of them.
    std::fs::write(object(b"unused"), "").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    backup::backup(&config, &to.to_string_lossy()).unwrap();
    assert!(object(b"unused").exists());
}

#[test]
fn a_second_deletion_restarts_the_wait_for_backup_objects() {
    let folder = Folder::new();
    let to = folder.0.join("backup").to_string_lossy().to_string();
    let mut settings = config(&folder.0.join("data"));
    settings.backup_keep = DAY;
    let server = Server::with(settings.clone());
    let mut ann = User::new(&server, "ann");
    let hash = Hash::of(b"again");
    ann.api.put(b"again".into()).unwrap();
    let copy = backup::backup(&settings, &to).unwrap();
    // The same object had been deleted once before this backup, and once after.
    server.cloud.upkeep(now() + 8 * DAY).unwrap();
    server
        .cloud
        .db
        .write(|tx| {
            // Even with a shorter setting, all snapshots of the last two days stay.
            tx.execute("UPDATE removed SET at = ?1", [now() - 36 * 3600])?;
            let old = now() - 3 * DAY;
            tx.execute(
                "INSERT INTO removed VALUES (1, ?1, ?2)",
                rusqlite::params![hash.0, old],
            )?;
            tx.execute("UPDATE done SET at = ?1 WHERE name LIKE 'tidy %'", [old])?;
            Ok(())
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    backup::backup(&settings, &to).unwrap();
    let restored = config(&folder.0.join("other"));
    assert_eq!(
        backup::restore(&restored, &to, Some(&copy.name)).unwrap(),
        0
    );
}

#[test]
fn a_backup_has_one_version_of_5_minutes_and_everything_that_they_need() {
    let folder = Folder::new();
    let place = folder.0.join("backup");
    let to = place.to_string_lossy().to_string();
    let config = |name: &str| config(&folder.0.join(name));
    let server = Server::with(config("first"));
    let mut ann = User::new(&server, "ann");
    let [note, page] = [1, 2].map(Uuid::from_u128);
    for n in 0..60 {
        ann.write(note, page, &format!("version {n}"));
    }
    ann.api.put(b"not sent yet".into()).unwrap();
    let set = |sql: &str, value: i64| {
        let sql = |tx: &rusqlite::Transaction| Ok(tx.execute(sql, [value])?);
        server.cloud.db.write(sql).unwrap();
    };
    let block = now() / 300 * 300 - 600;
    let sql = "UPDATE revisions SET until = ?1 + seq WHERE until IS NOT NULL";
    set(sql, block);
    let backup = || {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let done = backup::backup(&config("first"), &to).unwrap();
        (done.new, done.name)
    };
    let (new, name) = backup();
    assert_eq!(new, 3, "the newest, the one before, and an upload");
    // What was left out may be needed later. And the clock was wrong at the last backup.
    let wrong = format!("db/{}.db", now() + DAY / 2);
    std::fs::rename(place.join(name), place.join(wrong)).unwrap();
    set(
        "UPDATE done SET at = at + ?1 WHERE name LIKE 'last %'",
        DAY / 2,
    );
    ann.write(note, page, "version 7");
    ann.write(note, MANIFEST, "not sent yet");
    set("UPDATE objects SET added = added - ?1", DAY);
    assert_eq!(backup().0, 1);
    let copy = std::fs::read_dir(place.join("db")).unwrap();
    let copy = copy.map(|copy| copy.unwrap().file_name().into_string().unwrap());
    let copy = format!("db/{}", copy.min().unwrap());
    let missing = backup::restore(&config("second"), &to, Some(&copy)).unwrap();
    assert_eq!(missing, 0);
    // A new disk for the backups is empty.
    std::fs::remove_dir_all(&place).unwrap();
    assert_eq!(backup().0, 4);
}

#[test]
fn a_new_server_does_not_write_over_the_backup_of_another_one() {
    let folder = Folder::new();
    let to = folder.0.join("backup").to_string_lossy().to_string();
    let config = |name: &str| config(&folder.0.join(name));
    let server = Server::with(config("first"));
    User::new(&server, "ann").write(Uuid::from_u128(1), MANIFEST, "note");
    backup::backup(&config("first"), &to).unwrap();
    // The computer is gone, and somebody starts a new one before the backup is back.
    drop(Server::with(config("empty")));
    let refused = backup::backup(&config("empty"), &to).err().unwrap();
    assert!(refused.to_string().contains("another server"), "{refused}");
    let damaged = folder.0.join(format!("backup/db/{}.db", now() + DAY));
    std::fs::write(&damaged, "bad").unwrap();
    assert!(backup::backup(&config("empty"), &to).is_err());
    assert!(backup::backup(&config("first"), &to).is_err());
    std::fs::remove_file(damaged).unwrap();
    assert_eq!(backup::restore(&config("second"), &to, None).unwrap(), 0);
    assert_eq!(repair::check(&config("second"), None).unwrap(), []);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    backup::backup(&config("second"), &to).unwrap();
}

#[test]
fn a_damaged_object_does_not_stop_a_backup() {
    let folder = Folder::new();
    let mut config = config(&folder.0.join("data"));
    let to = folder.0.join("backup");
    config.backup_to = Some(to.to_string_lossy().into());
    let server = Server::with(config.clone());
    let health = || server.send("GET", "/health/backup", None, "").0;
    let mut ann = User::new(&server, "ann");
    let place = |content: &str| freeink_cloud::objects::name(1, &Hash::of(content.as_bytes()));
    for content in ["damaged", "missing", "good"] {
        ann.write(Uuid::new_v4(), MANIFEST, content);
    }
    let object = |content: &str| folder.0.join("data/objects").join(place(content));
    std::fs::write(object("damaged"), "?").unwrap();
    std::fs::remove_file(object("missing")).unwrap();

    server.cloud.take_care(now()).unwrap();
    let copies = || std::fs::read_dir(to.join("db")).map_or(0, |all| all.count());
    let has = |content: &str| to.join("objects").join(place(content)).exists();
    assert_eq!(copies(), 1);
    assert!(has("good") && !has("damaged") && !has("missing"));
    assert_eq!(health(), 503, "somebody has to know");

    // Long after, both are there again. No object is as old as that.
    std::fs::write(object("damaged"), "damaged").unwrap();
    std::fs::create_dir_all(object("missing").parent().unwrap()).unwrap();
    std::fs::write(object("missing"), "missing").unwrap();
    let sql = "UPDATE objects SET added = added - ?1";
    let old = |tx: &rusqlite::Transaction| Ok(tx.execute(sql, [9 * DAY])?);
    server.cloud.db.write(old).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let done = backup::backup(&config, config.backup_to.as_ref().unwrap()).unwrap();
    assert_eq!((done.new, done.bad), (2, 0));
    assert!(has("damaged") && has("missing"));
    assert_eq!(repair::check(&config, None).unwrap(), []); // or the server itself within a week
    assert_eq!(health(), 200);

    // Somebody deletes one in the backup. The server looks once a day, and the next
    // backup has it again.
    std::fs::remove_file(to.join("objects").join(place("good"))).unwrap();
    let sql = "UPDATE revisions SET at = at - ?1";
    let old = |tx: &rusqlite::Transaction| Ok(tx.execute(sql, [9 * DAY])?);
    server.cloud.db.write(old).unwrap();
    for day in 1..=2 {
        assert!(!has("good"));
        server.cloud.take_care(now() + day * (DAY + 1)).unwrap();
    }
    assert!(has("good"));

    // If a skipped object is deleted before the next backup, its note in `done` is cleaned up.
    ann.write(Uuid::new_v4(), MANIFEST, "ephemeral");
    std::fs::remove_file(object("ephemeral")).unwrap();
    assert_eq!(
        backup::backup(&config, config.backup_to.as_ref().unwrap())
            .unwrap()
            .bad,
        1
    );
    server
        .cloud
        .db
        .write(|tx| {
            let h = Hash::of(b"ephemeral");
            tx.execute(
                "DELETE FROM revisions WHERE rev IN (SELECT rev FROM revision_objects WHERE hash = ?1)",
                [h.0],
            )?;
            tx.execute("DELETE FROM objects WHERE hash = ?1", [h.0])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        backup::backup(&config, config.backup_to.as_ref().unwrap())
            .unwrap()
            .bad,
        0
    );
    let stale_skipped: bool = server
        .cloud
        .db
        .read(|tx| {
            Ok(tx
                .prepare("SELECT 1 FROM done WHERE name LIKE 'skipped %'")?
                .exists([])?)
        })
        .unwrap();
    assert!(!stale_skipped);

    // The objects are all there, but a page of the database is not as it was.
    let place = to.to_string_lossy();
    assert_eq!(repair::check_backup(&config, &place).unwrap(), 0);
    let newest = std::fs::read_dir(to.join("db")).unwrap();
    let newest = newest.map(|copy| copy.unwrap().path()).max().unwrap();
    let copy = rusqlite::Connection::open(&newest).unwrap();
    let sql = "SELECT (rootpage - 1) * (SELECT page_size FROM pragma_page_size)
         FROM sqlite_schema WHERE name = 'history'";
    let page: usize = copy.query_row(sql, [], |r| r.get(0)).unwrap();
    drop(copy);
    let mut bytes = std::fs::read(&newest).unwrap();
    bytes[page..page + 100].fill(b'?');
    std::fs::write(&newest, bytes).unwrap();
    assert!(repair::check_backup(&config, &place).is_err());
}

#[test]
fn a_job_that_fails_is_tried_again_after_an_hour() {
    let folder = Folder::new();
    let mut config = config(&folder.0.join("data"));
    let to = folder.0.join("disk/backup");
    config.backup_to = Some(to.to_string_lossy().into());
    let server = Server::with(config);
    // The other disk is not there.
    std::fs::write(folder.0.join("disk"), "").unwrap();
    let begin = now();
    assert!(server.cloud.take_care(begin).is_err());
    assert_eq!(server.send("GET", "/health/backup", None, "").0, 503);
    std::fs::remove_file(folder.0.join("disk")).unwrap();
    let copies = || std::fs::read_dir(to.join("db")).map_or(0, |all| all.count());
    server.cloud.take_care(begin + 59 * 60).unwrap();
    assert_eq!(copies(), 0, "not all the time");
    server.cloud.take_care(begin + 61 * 60).unwrap();
    assert_eq!(copies(), 1);
    server.cloud.take_care(begin + 3 * 60 * 60).unwrap();
    assert_eq!(copies(), 1, "the next one is due in a day");

    let is_done = |at| server.cloud.db.was_done("upkeep", 60, at).unwrap();
    let day = begin + DAY + 1;
    let objects = folder.0.join("data/objects");
    User::new(&server, "ann");
    let _ = std::fs::remove_dir_all(&objects);
    std::fs::write(&objects, "").unwrap();
    assert!(server.cloud.take_care(day).is_err());
    std::fs::remove_file(&objects).unwrap();
    server.cloud.take_care(day + 60 * 60 + 1).unwrap();
    assert!(!is_done(day) && is_done(day + 60 * 60 + 1));
}

#[test]
fn repair_leaves_revisions_alone_when_the_backup_cannot_be_read() {
    let folder = Folder::new();
    let mut config = config(&folder.0.join("data"));
    let to = folder.0.join("backup");
    config.backup_to = Some(to.to_string_lossy().into());
    let server = Server::with(config.clone());
    let note = Uuid::new_v4();
    User::new(&server, "ann").write(note, MANIFEST, "note");
    backup::backup(&config, config.backup_to.as_ref().unwrap()).unwrap();
    drop(server);
    std::fs::remove_dir_all(&config.objects).unwrap();
    let offline = folder.0.join("offline");
    std::fs::rename(&to, &offline).unwrap();
    std::fs::write(&to, "unavailable").unwrap();
    assert!(repair::repair(&config).is_err());
    std::fs::remove_file(&to).unwrap();
    assert!(
        repair::repair(&config).is_err(),
        "the backup disk is absent"
    );
    std::fs::remove_dir(&to).unwrap();
    std::fs::rename(offline, to).unwrap();
    assert_eq!(repair::repair(&config).unwrap(), 0);
    let name = freeink_cloud::objects::name(1, &Hash::of(b"note"));
    let object = folder.0.join("data/objects").join(&name);
    assert_eq!(std::fs::read(&object).unwrap(), b"note");

    // One bad place on the disk, and nothing in the backup: the command says what is in the way.
    std::fs::remove_file(folder.0.join("backup/objects").join(&name)).unwrap();
    bad_place(&object);
    let why = repair::repair(&config).unwrap_err().to_string();
    assert!(why.contains(&name), "{why}");
    let daily = (0..7).filter_map(|part| repair::check(&config, Some(part)).err());
    let daily: Vec<_> = daily.map(|why| why.to_string()).collect();
    assert_eq!(daily.len(), 1);
    assert!(!daily[0].contains(&name), "no names in the log");
    std::fs::remove_dir(&object).unwrap();
    assert_eq!(repair::repair(&config).unwrap(), 1);
}

#[test]
fn damaged_objects_are_found_within_a_week_and_come_back_from_the_backup() {
    let folder = Folder::new();
    let mut config = config(&folder.0.join("data"));
    let to = folder.0.join("backup");
    config.backup_to = Some(to.to_string_lossy().into());
    let server = Server::with(config.clone());
    let mut ann = User::new(&server, "ann");
    let all: Vec<String> = (0..20).map(|n| format!("page {n}")).collect();
    for content in &all {
        ann.write(Uuid::new_v4(), MANIFEST, content);
    }
    let name = |content: &str| freeink_cloud::objects::name(1, &Hash::of(content.as_bytes()));
    let read = |content: &String| {
        std::fs::read_to_string(folder.0.join("data/objects").join(name(content)))
    };
    server.cloud.take_care(now()).unwrap();
    assert_eq!(
        repair::check_backup(&config, &to.to_string_lossy()).unwrap(),
        0
    );
    for content in &all {
        std::fs::write(folder.0.join("data/objects").join(name(content)), "?").unwrap();
    }
    std::fs::write(to.join("objects").join(name(&all[7])), "?").unwrap();
    assert_eq!(
        repair::check_backup(&config, &to.to_string_lossy()).unwrap(),
        1
    );
    for day in 1..=7 {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        server.cloud.take_care(now() + day * DAY).unwrap();
    }
    let bad: Vec<_> = all.iter().filter(|c| read(c).unwrap() != **c).collect();
    assert_eq!(bad, [&all[7]]);
    assert_eq!(server.send("GET", "/health/backup", None, "").0, 503);
    // A note that was deleted and later brought back falls back to deleted if the reviving object
    // is lost, so `upkeep` still purges its older objects after 30 days.
    let revived = Uuid::new_v4();
    let page = Uuid::new_v4();
    let parts = vec![ann.part(page, "old page"), ann.part(MANIFEST, "v1")];
    ann.push(revived, parts).unwrap();
    ann.push(revived, vec![common::user::deleted(MANIFEST)])
        .unwrap();
    ann.write(revived, MANIFEST, "v2");
    std::fs::remove_file(folder.0.join("data/objects").join(name("v2"))).unwrap();
    // Of this note only a copy in the history is left.
    let copy = PushPart {
        copy: true,
        ..ann.part(page, "a copy")
    };
    let only_copy = Uuid::new_v4();
    let parts = vec![copy, ann.part(MANIFEST, "gone")];
    ann.push(only_copy, parts).unwrap();
    std::fs::remove_file(folder.0.join("data/objects").join(name("gone"))).unwrap();

    assert_eq!(repair::check(&config, None).unwrap().len(), 3);
    let token = ann.api.token.take();
    drop(server);

    // The devices learn that the server lacks it, because the digest is that of the others.
    assert_eq!(repair::repair(&config).unwrap(), 3);
    let server = Server::with(config);
    let mut api = server.api();
    api.token = token;
    let changes = api.changes(0).unwrap();
    let mut digest = Digest::default();
    changes.parts.iter().for_each(|p| digest.flip(p.rev));
    assert_eq!((changes.parts.len(), changes.digest), (21, digest));
    let known = |tx: &rusqlite::Transaction| {
        let sql = "SELECT 1 FROM notes WHERE note = ?1";
        Ok(tx.prepare(sql)?.exists([only_copy])?)
    };
    assert!(server.cloud.db.read(known).unwrap());
    server.cloud.upkeep(now() + 31 * DAY).unwrap();
    assert!(
        api.get(Hash::of(b"old page")).is_err(),
        "the revived note reverted to deleted, so its old page was purged"
    );
    assert_ne!(
        server.send("GET", "/health/backup", None, "").1,
        b"objects are missing or damaged"
    );
}
