//! `vectors.json` is for everybody who writes a client. If one of these changes, clients that are
//! in use cannot read what this one writes.

use freeink_sync::content::{Part, give_ids, page_ids};
use freeink_sync::crypto::{Key, password_key, recovery_key};
use freeink_sync::merge;
use freeink_sync::wire::{Hash, Kdf, Lock, MANIFEST};
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

fn read<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap()
}

fn bytes(hex: &Value) -> Vec<u8> {
    let hex = hex.as_str().unwrap().as_bytes().chunks(2);
    let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    hex.map(byte).collect()
}

#[test]
fn vectors_fit() {
    let all: Value = serde_json::from_str(include_str!("vectors.json")).unwrap();
    let account = Key::from_text(&read::<String>(&all["account_key"])).unwrap();

    let password = &all["password"];
    let kdf: Kdf = read(&password["kdf"]);
    let by_password = password_key(&read::<String>(&password["password"]), &kdf).unwrap();
    let by_code = recovery_key(&read::<String>(&all["recovery"]["code"])).unwrap();
    for (key, lock) in [
        (by_password, &password["lock"]),
        (by_code, &all["recovery"]["lock"]),
    ] {
        let lock: Lock = read(lock);
        assert_eq!(key.auth(), lock.auth);
        assert_eq!(key.unlock(&lock.key).unwrap(), account);
    }

    let part = &all["part"];
    let [note, id, rev] = ["note", "part", "rev"].map(|name| read(&part[name]));
    let note_key = account.of_note(note);
    assert_eq!(part["note_key"], note_key.to_text());
    let objects: Vec<_> = part["objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(bytes)
        .collect();
    let content = Part::open(&objects, &note_key, note, id, rev).unwrap();
    assert_eq!(content, read(&part["content"]));

    let file = &all["file"];
    let content = bytes(&file["content"]);
    let key = account.of_file(Hash::of(&content));
    assert_eq!(file["key"], key.to_text());
    // Piece 0 of 1.
    let object = key.seal(b"file\0\0\0\0\0\0\0\x01", &content);
    assert_eq!(object, bytes(&file["object"]));
    assert_eq!(file["name"], Hash::of(&object).to_string());

    // A large Word file, whose pieces have keys of their own.
    let word = &all["word_file"];
    let objects = word["objects"].as_array().unwrap();
    let objects: Vec<_> = objects.iter().map(bytes).collect();
    let content = Part::open(&objects, &note_key, note, MANIFEST, rev).unwrap();
    assert_eq!(content, read(&word["content"]));
    let to = &word["content"]["files"]["w"];
    for (n, piece) in word["pieces"].as_array().unwrap().iter().enumerate() {
        let key = account.of_file(Hash::of(&bytes(piece)));
        assert_eq!(to["parts"][n]["key"], key.to_text());
        let object = key.seal(b"file\0\0\0\0\0\0\0\x01", &bytes(piece));
        assert_eq!(to["objects"][n], Hash::of(&object).to_string());
    }

    let mut page = all["ids"]["before"].clone();
    give_ids(&mut page);
    assert_eq!(page, all["ids"]["after"]);

    let pages = all["page_ids"]["pages"].as_array().unwrap();
    assert_eq!(
        page_ids(pages.iter().cloned(), &account),
        read::<Vec<Uuid>>(&all["page_ids"]["ids"])
    );

    for case in all["pages"].as_array().unwrap() {
        let base = Some(&case["base"]).filter(|base| !base.is_null());
        let merged = merge::pages(base, &case["local"], &case["remote"]);
        assert_eq!(merged.doc, case["result"], "{}", case["name"]);
        assert_eq!(merged.lost, case["lost"], "{}", case["name"]);
        assert_eq!(
            merged.extra.unwrap_or_default(),
            case["extra"],
            "{}",
            case["name"]
        );
    }
}
