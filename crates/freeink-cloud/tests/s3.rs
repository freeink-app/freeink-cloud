//! Objects and backups in S3. Needs a server for it, and does nothing without one:
//!
//! `FREEINK_TEST_S3=s3://bucket AWS_ENDPOINT_URL=… AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…`

mod common;

use common::user::{User, proof, refused};
use common::{Folder, Server, config};
use freeink_cloud::objects::Store;
use freeink_cloud::{backup, now, repair};
use freeink_sync::wire::*;
use std::process::Command;
use uuid::Uuid;

/// A new folder in the bucket.
fn place() -> Option<String> {
    let bucket = std::env::var("FREEINK_TEST_S3").ok()?;
    Some(format!("{bucket}/test-{}", Uuid::new_v4()))
}

#[test]
fn a_bucket_works_like_a_folder() {
    let Some(place) = place() else { return };
    let folder = Folder::new();
    std::fs::create_dir_all(&folder.0).unwrap();
    let (store, file) = (Store::open(&place).unwrap(), folder.0.join("file"));
    let read = |name: &str| {
        let mut bytes = Vec::new();
        let mut object = store.get(name).unwrap()?;
        object.read_to_end(&mut bytes).unwrap();
        Some(bytes)
    };
    let large = vec![7; MAX_OBJECT];
    std::fs::write(&file, &large).unwrap();
    store.put("1/aa/large", &file, false).unwrap();
    assert!(read("1/aa/large") == Some(large) && store.has("1/aa/large").unwrap());
    assert!(read("1/aa/other").is_none() && !store.has("1/aa/other").unwrap());

    // More than one answer can list.
    std::fs::write(&file, "x").unwrap();
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let (store, file) = (&store, &file);
            scope.spawn(move || {
                let mine = (0..1010).filter(|n| n % 8 == thread);
                mine.for_each(|n| store.put(&format!("2/{n}"), file, false).unwrap());
            });
        }
    });
    let mut names = std::collections::BTreeSet::new();
    let mut add = |name: &str, at: i64| {
        assert!((now() - at).abs() < 600, "{at}");
        assert!(names.insert(name.to_string()));
        Ok(())
    };
    store.list("2", &mut add).unwrap();
    assert_eq!(names.len(), 1010);
    names.iter().for_each(|name| store.remove(name).unwrap());
    store.remove("1/aa/large").unwrap();
    store.remove("1/aa/large").unwrap();
    let mut none = |name: &str, _| panic!("{name} is left");
    store.list("2", &mut none).unwrap();
}

#[test]
fn a_server_lives_in_a_bucket_and_comes_back_from_one() {
    let Some(place) = place() else { return };
    let folder = Folder::new();
    let config = |name: &str| {
        let mut config = config(&folder.0.join(name));
        config.objects = format!("{place}/{name}");
        config
    };
    let server = Server::with(config("first"));
    let mut ann = User::new(&server, "ann");
    let [note, page] = [1, 2].map(Uuid::from_u128);
    ann.write(note, page, "old");
    ann.write(note, page, "new");
    let to = format!("{place}/backup");
    assert_eq!(backup::backup(&server.cloud.config, &to).unwrap().new, 2);
    assert_eq!(backup::restore(&config("second"), &to, None).unwrap(), 0);
    assert_eq!(repair::check(&config("second"), None).unwrap(), []);

    assert_eq!(ann.history(note, page), ["new", "old"]);
    let delete = serde_json::to_vec(&DeleteAccount {
        proof: proof("ann"),
    })
    .unwrap();
    let token = ann.api.token.clone();
    let (status, _) = server.send("DELETE", "/v1/account", token.as_deref(), delete);
    assert_eq!(status, 200);
    refused(ann.api.account(), Problem::SignIn);
    server.cloud.clear_deleted_accounts().unwrap();
    let mut none = |name: &str, _| panic!("{name} is left");
    server.cloud.objects.list("1", &mut none).unwrap();
    assert_eq!(repair::check(&config("second"), None).unwrap(), []);
}

#[test]
fn a_backup_can_have_a_key_of_its_own() {
    let Some(place) = place() else { return };
    let folder = Folder::new();
    let mut command = Command::new(env!("CARGO_BIN_EXE_freeink-cloud"));
    command
        .args(["backup", &place])
        .env("FREEINK_DATA", &folder.0);
    // The server itself has another one, which is not good here.
    for name in ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"] {
        command.env(format!("BACKUP_{name}"), std::env::var(name).unwrap());
        command.env(name, "wrong");
    }
    drop(Server::new(&folder));
    let mut run = || command.output().unwrap();
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    command.env_remove("BACKUP_AWS_SECRET_ACCESS_KEY");
    assert!(!command.output().unwrap().status.success());
}
