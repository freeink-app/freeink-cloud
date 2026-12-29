//! `vectors.json` is for everybody who writes a client. If one of these changes, clients that are
//! in use cannot read what this one writes.

use freeink_sync::content::{Common, Part, Reader, content_hash, give_ids, page_ids};
use freeink_sync::crypto::{Key, PIECE, password_key, recovery_key};
use freeink_sync::merge;
use freeink_sync::share::Address;
use freeink_sync::wire::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

fn read<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap()
}

fn bytes(hex: &Value) -> Vec<u8> {
    let hex = hex.as_str().unwrap().as_bytes().chunks(2);
    let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    hex.map(byte).collect()
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors.json")).unwrap()
}

#[test]
fn vectors_fit() {
    let all = vectors();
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

    let shared = &all["link"];
    let link = read(&shared["link"]);
    let link_key = account.of_link(link);
    assert_eq!(shared["key"], link_key.to_text());
    let server = read::<String>(&shared["server"]);
    let address = Address::new(&server, link, &account).unwrap();
    assert_eq!(shared["address"], address.to_string());
    assert_eq!(Address::read(&address.to_string()).unwrap(), address);
    let [id, link_rev] = ["part", "rev"].map(|name| read(&shared[name]));
    let objects = shared["objects"].as_array().unwrap();
    let objects: Vec<_> = objects.iter().map(bytes).collect();
    let content = Part::open(&objects, &link_key, link, id, link_rev).unwrap();
    assert_eq!(content, read(&shared["content"]));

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
    for case in all["manifests"].as_array().unwrap() {
        let base = Some(&case["base"]).filter(|base| !base.is_null());
        let changed =
            |side: &str, page: &str| case[side].as_array().unwrap().contains(&page.into());
        let merged = merge::manifests(
            base,
            &case["local"],
            &case["remote"],
            |page| changed("changed_here", page),
            |page| changed("changed_there", page),
        );
        assert_eq!(merged.doc, case["result"], "{}", case["name"]);
        assert_eq!(merged.lost, case["lost"], "{}", case["name"]);
    }

    let page = &all["page"];
    assert_eq!(page["hash"], Hash(content_hash(&page["doc"])).to_string());

    let mut digest = Digest::default();
    let revs: Vec<Uuid> = read(&all["digest"]["revs"]);
    revs.into_iter().for_each(|rev| digest.flip(rev));
    assert_eq!(digest, read(&all["digest"]["digest"]));

    // A file of two objects.
    let long = &all["long_file"];
    let content: Vec<u8> = (0..read(&long["size"]))
        .map(|n: u32| (n % 251) as u8)
        .collect();
    let key = account.of_file(Hash::of(&content));
    let objects = content.chunks(PIECE).zip(0_u8..).map(|(piece, n)| {
        let place = [&b"file\0\0\0"[..], &[n], b"\0\0\0\x02"].concat();
        Hash::of(&key.seal(&place, piece)).to_string()
    });
    assert_eq!(long["key"], key.to_text());
    assert_eq!(long["objects"], json!(objects.collect::<Vec<_>>()));
}

/// Only stands in: the vector says what the program could read.
struct Nothing;

impl Reader for Nothing {
    fn page(&self, _: &Value) -> Option<Value> {
        unreachable!()
    }
    fn item(&self, _: &Value) -> Option<Value> {
        unreachable!()
    }
}

#[test]
fn what_a_program_does_not_know_stays() {
    let case = &vectors()["unknown"];
    let common = Common {
        doc: case["before"].clone(),
        read: Some(case["read"].clone()),
    };
    assert_eq!(
        common.with_unknown(&case["saved"], &Nothing),
        case["result"]
    );
}

/// The names of all fields are frozen, and fields that nobody knows do not matter.
#[test]
fn messages_keep_their_form() {
    fn check<T: Serialize + DeserializeOwned>(all: &Value, name: &str) {
        let message = &all["messages"][name];
        let mut newer = message.clone();
        newer["new"] = json!({"from": "a later version"});
        let known: T = read(&newer);
        assert_eq!(&serde_json::to_value(known).unwrap(), message, "{name}");
    }
    let all = vectors();
    check::<ServerInfo>(&all, "ServerInfo");
    check::<Register>(&all, "Register");
    check::<SignedIn>(&all, "SignedIn");
    check::<AskKdf>(&all, "AskKdf");
    check::<Kdf>(&all, "Kdf");
    check::<SignIn>(&all, "SignIn");
    check::<Account>(&all, "Account");
    check::<NewLocks>(&all, "NewLocks");
    check::<DeleteAccount>(&all, "DeleteAccount");
    check::<Forget>(&all, "Forget");
    check::<Changes>(&all, "Changes");
    check::<Push>(&all, "Push");
    check::<Pushed>(&all, "Pushed");
    check::<Failure>(&all, "Failure");
    check::<ServerInfo>(&all, "ServerInfo with links");
    check::<LinkRules>(&all, "LinkRules");
    check::<PutLink>(&all, "PutLink");
    check::<LinkUntil>(&all, "LinkUntil");
    check::<LinkInfo>(&all, "LinkInfo");
    check::<Shared>(&all, "Shared");
    let problems: Vec<Problem> = read(&all["problems"]);
    assert_eq!(json!(problems), all["problems"]);
}
