//! Sharing a note with the client, and opening it without an account.

mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::library::{Note, Program, Shared as Library, large_word_file, page_ids};
use common::user::refused;
use common::{Folder, Server};
use freeink_sync::Error;
use freeink_sync::api::Api;
use freeink_sync::client::Client;
use freeink_sync::content::Part;
use freeink_sync::crypto::Key;
use freeink_sync::share::{Address, Piece, open};
use freeink_sync::wire::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const NOTE: Uuid = Uuid::from_u128(1);
const PAGE: Uuid = Uuid::from_u128(2);
const LINK: Uuid = Uuid::from_u128(3);

struct Ann<'a> {
    library: Library,
    program: Program,
    api: Api<&'a Server>,
    key: Key,
}

impl<'a> Ann<'a> {
    fn new(server: &'a Server) -> Self {
        let mut api = server.api();
        let (access, _) = api.register("ann", "horse", None, "laptop").unwrap();
        Self {
            library: Library::default(),
            program: Program::default(),
            api,
            key: access.key,
        }
    }

    fn client(&mut self) -> Client<'_, Library, &'a Server> {
        Client {
            library: &mut self.library,
            api: &mut self.api,
            reader: &self.program,
            key: &self.key,
            program: "1",
        }
    }

    fn share(&mut self) -> Result<Address, Error> {
        self.client().share(NOTE, LINK, 30, |_, _| ())?;
        Address::new("https://notes.example.org", LINK, &self.key)
    }
}

/// A note as somebody gets it, and its files.
type Got = (Note, BTreeMap<String, Vec<u8>>);

fn open_it(server: &Server, address: &Address) -> Result<Got, Error> {
    let mut got = Got::default();
    open(server, address, |piece| {
        match piece {
            Piece::Begin { manifest } => {
                got = Got::default();
                got.0.manifest = manifest;
            }
            Piece::Page { page, doc } => _ = got.0.pages.insert(page, doc),
            Piece::File {
                file, from, bytes, ..
            } => {
                let all = got.1.entry(file).or_default();
                assert_eq!(all.len() as u64, from);
                all.extend(bytes);
            }
        }
        Ok(())
    })?;
    Ok(got)
}

#[test]
fn somebody_without_an_account_gets_the_whole_note() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = Ann::new(&server);
    let picture = format!(
        "data:image/png;base64,{}",
        STANDARD.encode(b"PNG".repeat(1_000_000))
    );
    let ids = [2, 3, 4].map(Uuid::from_u128);
    let pages = [
        json!({"new": "field", "items": [{"id": "1", "type": "stroke", "to": 7},
            {"id": "2", "type": "image", "src": picture}]}),
        json!({"items": [], "pdf": {"file": "p", "page": 0}}),
        json!({"items": [], "pdf": {"file": "p", "page": 1}}),
    ];
    let manifest = json!({"title": "Physics", "created": 5, "word": "w", "folder": "Secret folder",
        "diary": "of a newer program",
        "pages": ids});
    let new = Note {
        manifest,
        pages: ids.into_iter().zip(pages.clone()).collect(),
        ..Note::default()
    };
    let pdf = b"%PDF-1.7 ".repeat(500_000);
    let word = large_word_file("text ".repeat(300_000), "abca");
    {
        let mut state = ann.library.0.borrow_mut();
        state.files.insert((NOTE, "p".into()), pdf.clone());
        state.files.insert((NOTE, "w".into()), word.clone());
        state.notes.insert(NOTE, new);
        state.save(NOTE, ids.into_iter().chain([MANIFEST]));
    }

    // It works before the note was ever synced, and after that no file is sent twice.
    let address = ann.share().unwrap();
    let pieces = server.api().shared(LINK).unwrap().parts;
    let manifest = server.api().shared_object(LINK, pieces[0].body[0]).unwrap();
    let manifest = Part::open(
        &[manifest],
        &ann.key.of_link(LINK),
        LINK,
        MANIFEST,
        pieces[0].rev,
    );
    assert!(
        manifest.unwrap().files["w"].parts.len() > 3,
        "not in pieces"
    );
    let text = address.to_string();
    let (note, files) = open_it(&server, &Address::read(&text).unwrap()).unwrap();
    assert_eq!(note.manifest["title"], "Physics");
    assert_eq!(note.manifest["created"], 5);
    let names: Vec<_> = note.manifest.as_object().unwrap().keys().collect();
    assert_eq!(names, ["created", "pages", "title", "word"]);
    let got = page_ids(&note.manifest);
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|id| !ids.contains(id)), "ids of its own");
    assert_eq!(note.pages[&got[0]], pages[0]);
    let of_page = |n: usize| note.pages[&got[n]]["pdf"].clone();
    let file = of_page(1)["file"].as_str().unwrap().to_string();
    assert_ne!(file, "p");
    assert_eq!(
        (&of_page(1)["page"], &of_page(2)["page"]),
        (&json!(0), &json!(1))
    );
    assert_eq!(of_page(2)["file"], file);
    assert!(files[&file] == pdf);
    let opened_word = note.manifest["word"].as_str().unwrap();
    assert!(opened_word != "w" && files[opened_word] == word);
    assert_eq!(files.len(), 2);
    let bytes = ann.api.account().unwrap().bytes;
    assert_eq!(ann.client().sync().unwrap().problem, None);
    let more = ann.api.account().unwrap().bytes - bytes;
    assert!(more < 100_000, "the files are sent again: {more} bytes");

    // Another page is another copy, of which only that page is sent.
    let before = server.api().shared(LINK).unwrap().parts;
    let change = |text: &str| {
        let mut state = ann.library.0.borrow_mut();
        let page = state.notes.get_mut(&NOTE).unwrap().pages.get_mut(&ids[1]);
        page.unwrap()["items"] = json!([{"id": "9", "text": text}]);
        state.save(NOTE, [ids[1]]);
    };
    change("more");
    assert_eq!(open_it(&server, &address).unwrap().0.pages.len(), 3);
    ann.share().unwrap();
    let after = server.api().shared(LINK).unwrap().parts;
    let same = before.iter().filter(|part| after.contains(part)).count();
    assert_eq!((before.len(), same), (4, 3));
    let (note, _) = open_it(&server, &address).unwrap();
    let got = page_ids(&note.manifest);
    assert_eq!(note.pages[&got[1]]["items"][0]["text"], "more");

    // The key of another link opens nothing, and that of the note is not in it.
    let other = Address::new(&address.server, Uuid::new_v4(), &ann.key).unwrap();
    let key = other.to_string();
    let key = key.split('.').next_back().unwrap();
    let wrong = format!("https://notes.example.org/s#{}.{key}", LINK.simple());
    let wrong = open_it(&server, &Address::read(&wrong).unwrap());
    assert!(matches!(wrong, Err(Error::Damaged(_))), "{wrong:?}");
    assert!(!text.contains(&ann.key.of_note(NOTE).to_text()));
    assert!(!text.contains(&ann.key.to_text()));
    ann.api.end_link(LINK).unwrap();
    refused(open_it(&server, &address), Problem::NotFound);
    refused(ann.share(), Problem::NotFound);
}

/// The owner sends another copy while somebody downloads the first one.
#[test]
fn a_copy_that_changes_on_the_way_begins_anew() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = Ann::new(&server);
    let ids = [2, 3].map(Uuid::from_u128);
    let write = |ann: &Ann, text: &str| {
        let page = |id| (id, json!({"items": [{"id": "1", "text": text}]}));
        let note = Note {
            manifest: json!({"title": text, "created": 1, "word": null, "pages": ids}),
            pages: ids.map(page).into(),
            ..Note::default()
        };
        let mut state = ann.library.0.borrow_mut();
        state.notes.insert(NOTE, note);
        state.save(NOTE, ids.into_iter().chain([MANIFEST]));
    };
    write(&ann, "first");
    let address = ann.share().unwrap();
    let mut download = |times: usize| {
        let (mut seen, mut left) = (Vec::new(), times);
        let done = open(&server, &address, |piece| {
            if let Piece::Begin { manifest } = &piece {
                seen.push(manifest["title"].as_str().unwrap().to_string());
            }
            if matches!(piece, Piece::Page { .. }) && left > 0 {
                left -= 1;
                let text = format!("{times} {left}");
                write(&ann, &text);
                ann.share().unwrap();
                let objects = server.cloud.shared(LINK).unwrap().1.parts;
                assert_eq!(objects.len(), 3);
            }
            Ok(())
        });
        (done, seen)
    };
    assert_eq!(download(1), (Ok(()), vec!["first".into(), "1 0".into()]));
    let (done, seen) = download(2);
    refused(done, Problem::NotFound);
    assert_eq!(seen.len(), 2, "it tries only once more");
}

/// What somebody else has made is not to be trusted.
#[test]
fn a_bad_link_does_no_harm() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = Ann::new(&server);
    let account = ann.key.clone();
    let key = account.of_link(LINK);
    let mut send = |parts: &[(Uuid, Value)]| {
        let rev = Uuid::from_u128(7);
        let parts = parts.iter().map(|(part, content)| {
            let content = serde_json::from_value::<Part>(content.clone());
            let objects = content.unwrap().seal(&key, LINK, *part, rev);
            let body = objects.into_iter().map(|object| {
                let hash = Hash::of(&object);
                ann.api.put(object).unwrap();
                hash
            });
            LinkPart {
                part: *part,
                rev,
                body: body.collect(),
                files: Vec::new(),
            }
        });
        let new = PutLink {
            note: NOTE,
            days: 7,
            parts: parts.collect(),
        };
        ann.api.put_link(LINK, &new).unwrap();
        let address = Address::new("https://notes.example.org", LINK, &account).unwrap();
        open_it(&server, &address)
    };
    let part = |doc: Value| json!({"format": 1, "modified": 0, "files": {}, "doc": doc});
    let manifest = |pages: &[Uuid]| (MANIFEST, part(json!({"title": "", "pages": pages})));
    let page = |doc| (PAGE, part(doc));
    let empty = page(json!({"items": []}));

    assert!(send(&[manifest(&[PAGE]), empty.clone()]).is_ok());
    for bad in [
        vec![manifest(&[])],
        vec![manifest(&[PAGE])],
        vec![manifest(&[PAGE, PAGE]), empty],
        vec![
            manifest(&[PAGE]),
            page(json!({"pdf": {"file": "not there"}})),
        ],
        vec![
            (MANIFEST, part(json!({"pages": [PAGE, "no id"]}))),
            page(json!({})),
        ],
        vec![(MANIFEST, part(json!([])))],
    ] {
        let opened = send(&bad);
        assert!(
            matches!(opened, Err(Error::Damaged(_))),
            "{bad:?}: {opened:?}"
        );
    }
    // 20 MB of nothing are only 20 KB on the way.
    let bomb = page(json!({"items": [], "text": " ".repeat(20_000_000)}));
    let opened = send(&[manifest(&[PAGE]), bomb]);
    assert!(opened.is_err());
    // One picture of 3 MB, a hundred times.
    let picture =
        json!({"size": 3_000_000, "key": key.to_text(), "objects": [Hash::of(b"picture")]});
    let items: Vec<_> = (0..100)
        .map(|n| json!({"id": n.to_string(), "type": "image", "src": "data:image/png;base64,@a"}))
        .collect();
    let mut many = page(json!({"items": items}));
    many.1["files"] = json!({"a": picture});
    refused(send(&[manifest(&[PAGE]), many]), Problem::TooLarge);
}

#[test]
fn a_link_is_written_in_one_way() {
    let account = Key::from_text("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap();
    let write = |server: &str| Address::new(server, LINK, &account);
    for good in [
        "https://notes.example.org",
        "https://notes.example.org:8443/ink",
        "http://localhost:8080",
        "http://127.0.0.1",
        "http://[::1]:8080",
        "https://[2001:db8::1]",
    ] {
        let text = write(good).unwrap().to_string();
        let read = Address::read(&format!("  {text}\n")).unwrap();
        assert_eq!((read.server.as_str(), read.link), (good, LINK));
        assert_eq!(read, write(&format!("{good}/")).unwrap());
    }
    for bad in [
        "http://notes.example.org",
        "http://localhost.example.org",
        "http://127.0.0.1@evil.example",
        "https://ann:pass@notes.example.org",
        "https://",
        "https://a b",
        "https://a/../b",
        "https://a//b",
        "https://a?b",
        "https://a:99999",
        "https://[::1",
        "file:///etc",
        "notes.example.org",
    ] {
        assert!(write(bad).is_err(), "{bad}");
        let text = write("https://good.example").unwrap().to_string();
        let text = text.replace("https://good.example", bad);
        assert!(Address::read(&text).is_err(), "{text}");
    }
    let text = write("https://a.example").unwrap().to_string();
    for bad in [
        text[..text.len() - 1].to_string(),
        text.clone() + "A",
        text.replace("/s#", "/s/#"),
        text.replace('#', "%23"),
        text.replace("00000003", "0000-0003"),
        text.replace("/s#0", "/s#{0"),
        format!("{text}#{text}"),
    ] {
        assert!(Address::read(&bad).is_err(), "{bad}");
    }
}
