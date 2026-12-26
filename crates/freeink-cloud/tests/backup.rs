//! Backups, and what comes back from them. `devices.rs` has the part of the clients.

mod common;

use common::user::{DAY, User};
use common::{Folder, Server, config};
use freeink_cloud::{backup, now};
use freeink_sync::wire::*;
use uuid::Uuid;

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
    let (first, objects) = backup::backup(&config("first"), &to).unwrap();
    assert_eq!(objects, 3);
    // A second one writes only what is new.
    ann.write(note, page, "newest");
    std::thread::sleep(std::time::Duration::from_millis(1100)); // names are seconds
    assert_eq!(backup::backup(&config("first"), &to).unwrap().1, 1);

    let name = |content: &str| {
        let name = freeink_cloud::objects::name(1, &Hash::of(content.as_bytes()));
        at("backup/objects").join(name)
    };
    std::fs::write(name("newest"), "damaged").unwrap();
    std::fs::remove_file(name("title")).unwrap();
    assert_eq!(backup::restore(&config("second"), &to, None).unwrap(), 2);
    assert!(
        backup::restore(&config("second"), &to, None).is_err(),
        "it is not empty"
    );
    assert_eq!(backup::check(&config("second")).unwrap(), 0);
    let restored = Server::with(config("second"));
    let access = |tx: &rusqlite::Transaction| -> Result<(), freeink_cloud::Fault> {
        let none: i64 = tx.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))?;
        assert_eq!(none, 0, "a stolen backup must not open an account");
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
    assert_eq!(ann.history(note, page), ["new", "old"]);
    let changes = ann.api.changes(0).unwrap();
    assert_eq!(changes.parts.len(), 1);
    assert_eq!(changes.digest.0, changes.parts[0].rev);
    assert!(changes.seq > 1 << 40, "numbers are never used twice");
    assert_eq!(ann.api.account().unwrap().bytes, 6);

    // An older copy by its name.
    assert_eq!(
        backup::restore(&config("third"), &to, Some(&first)).unwrap(),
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
    let sql = "UPDATE removed SET at = at - ?1";
    server
        .cloud
        .db
        .write(|tx| Ok(tx.execute(sql, [12 * DAY])?))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    backup::backup(&config, &to.to_string_lossy()).unwrap();
    assert!(!object(b"unused").exists());
    assert!(object(b"kept").exists());
}
