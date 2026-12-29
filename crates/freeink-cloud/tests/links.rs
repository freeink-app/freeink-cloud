//! Links to a copy of a note: what they show, to whom, and when they end.

mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::library::{Note, Program, Shared as Library, page_ids};
use common::user::{DAY, User, deleted, json, proof, refused, space};
use common::{Folder, Server, config};
use freeink_cloud::limits::MOST_SENT;
use freeink_cloud::{Cloud, backup, now, repair};
use freeink_sync::Error;
use freeink_sync::api::Api;
use freeink_sync::client::Client;
use freeink_sync::crypto::Key;
use freeink_sync::share::{Address, Piece, open};
use freeink_sync::wire::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const NOTE: Uuid = Uuid::from_u128(1);
const PAGE: Uuid = Uuid::from_u128(2);
const LINK: Uuid = Uuid::from_u128(3);

fn hash(content: &str) -> Hash {
    Hash::of(content.as_bytes())
}

impl User<'_> {
    /// Uploads a manifest, a page and a file, and makes a link to them.
    fn share(&mut self, link: Uuid, [title, page, file]: [&str; 3]) -> Result<LinkUntil, Error> {
        let new = self.copy([title, page, file]);
        self.api.put_link(link, &new)
    }

    fn copy(&mut self, [title, page, file]: [&str; 3]) -> PutLink {
        for content in [title, page, file] {
            self.api.put(content.into()).unwrap();
        }
        let part = |part, content, files| LinkPart {
            part,
            rev: Uuid::new_v4(),
            body: vec![hash(content)],
            files,
        };
        PutLink {
            note: NOTE,
            days: 30,
            parts: vec![
                part(MANIFEST, title, vec![]),
                part(PAGE, page, vec![hash(file)]),
            ],
        }
    }

    fn bytes(&mut self) -> u64 {
        self.api.account().unwrap().bytes
    }
}

/// Whether somebody without an account gets this.
fn shows(server: &Server, link: Uuid, content: &str) -> bool {
    match server.api().shared_object(link, hash(content)) {
        Ok(bytes) => bytes == content.as_bytes(),
        Err(Error::Refused(Problem::NotFound, ..)) => false,
        Err(e) => panic!("{e:?}"),
    }
}

fn is_there(server: &Server, link: Uuid) -> bool {
    match server.api().shared(link) {
        Ok(_) => true,
        Err(Error::Refused(Problem::NotFound, ..)) => false,
        Err(e) => panic!("{e:?}"),
    }
}

/// Whether the object is on the disk.
fn has(server: &Server, content: &str) -> bool {
    let name = freeink_cloud::objects::name(1, &hash(content));
    server.cloud.objects.get(&name).unwrap().is_some()
}

/// Objects that nobody needs are removed after the answer.
fn wait_until_gone(server: &Server, content: &str) {
    let begin = std::time::Instant::now();
    while has(server, content) {
        assert!(begin.elapsed().as_secs() < 10, "{content} is still there");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_link_shows_its_copy_and_nothing_else() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    ann.write(NOTE, PAGE, "earlier");
    ann.write(NOTE, PAGE, "page");
    ann.write(Uuid::from_u128(9), PAGE, "another note");
    let before = ann.bytes();
    let until = ann.share(LINK, ["title", "page", "file"]).unwrap().until;
    assert!((now() + 30 * DAY - until).abs() < 5);
    ann.write(NOTE, PAGE, "later");

    let shared = server.api().shared(LINK).unwrap();
    assert_eq!(shared.until, until);
    let parts: Vec<_> = shared.parts.iter().map(|p| (p.part, p.body[0])).collect();
    assert_eq!(parts, [(MANIFEST, hash("title")), (PAGE, hash("page"))]);
    let (_, text) = server.send("GET", &format!("/v1/shared/{LINK}"), None, "");
    let text = String::from_utf8(text).unwrap();
    // The files are named only inside of what is encrypted, and nothing tells whose it is.
    assert!(!text.contains(&hash("file").to_string()) && !text.contains("ann"));
    assert!(!text.contains(&NOTE.to_string()), "{text}");
    for (content, expected) in [
        ("title", true),
        ("page", true),
        ("file", true),
        ("earlier", false),
        ("later", false),
        ("another note", false),
    ] {
        assert_eq!(shows(&server, LINK, content), expected, "{content}");
    }
    let of = |path: String| server.send("GET", &path, None, "");
    let nothing = of(format!("/v1/shared/{}", Uuid::new_v4()));
    assert_eq!(nothing.0, 404);
    assert_eq!(of(format!("/v1/shared/{LINK}/{}", hash("later"))), nothing);
    for path in [
        format!("/v1/shared/{LINK}"),
        format!("/v1/shared/{LINK}/{}", hash("page")),
        format!("/v1/shared/{}", Uuid::new_v4()),
    ] {
        let kept = server.header(&path, "cache-control");
        assert_eq!(kept.as_deref(), Some("no-store"), "{path}");
    }

    // The same link shows another copy.
    let mut new = ann.copy(["title", "page 2", "file"]);
    new.days = 7;
    let until = ann.api.put_link(LINK, &new).unwrap().until;
    let links = ann.api.links().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!((links[0].link, links[0].note), (LINK, NOTE));
    assert_eq!(links[0].until, until);
    assert!((now() + 7 * DAY - until).abs() < 5);
    assert!(shows(&server, LINK, "page 2") && !shows(&server, LINK, "page"));
    assert!(has(&server, "page"), "the history needs it");

    ann.api.end_link(LINK).unwrap();
    assert_eq!(of(format!("/v1/shared/{LINK}")), nothing);
    assert_eq!(of(format!("/v1/shared/{LINK}/{}", hash("page 2"))), nothing);
    ann.api.end_link(LINK).unwrap(); // the answer may have been lost
    assert_eq!(ann.api.links().unwrap(), []);
    for gone in ["title", "page 2", "file"] {
        wait_until_gone(&server, gone);
    }
    assert_eq!(ann.bytes(), before + space(1, 2), "only `later` came");
    // A request that comes late does not begin it again, nor one for a link that ended first.
    refused(ann.api.put_link(LINK, &new), Problem::NotFound);
    ann.api.end_link(Uuid::from_u128(4)).unwrap();
    let new = ann.copy(["title", "page 2", "file"]);
    let late = ann.api.put_link(Uuid::from_u128(4), &new);
    refused(late, Problem::NotFound);
    assert_eq!(repair::check(&server.cloud.config, None).unwrap(), []);
}

#[test]
fn a_link_ends_with_its_time_its_note_and_its_account() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let share = |ann: &mut User, name: &str| {
        ann.seen = ann.api.changes(0).unwrap().seq;
        ann.write(NOTE, MANIFEST, "manifest");
        let link = Uuid::new_v4();
        ann.share(link, ["title", name, "file"]).unwrap();
        assert!(shows(&server, link, name));
        link
    };

    // Also before anything clears it.
    let link = share(&mut ann, "time");
    let end =
        |tx: &rusqlite::Transaction| Ok(tx.execute("UPDATE links SET until = ?1", [now() - 1])?);
    server.cloud.db.write(end).unwrap();
    assert!(!is_there(&server, link) && !shows(&server, link, "time"));
    assert_eq!(ann.api.links().unwrap(), []);
    server.cloud.take_care(now()).unwrap();
    assert!(!has(&server, "time"));

    let link = share(&mut ann, "deleted");
    let new = ann.copy(["title", "deleted", "file"]);
    ann.push(NOTE, vec![deleted(MANIFEST)]).unwrap();
    assert!(!is_there(&server, link));
    wait_until_gone(&server, "deleted");
    // One that was on its way when the note was deleted.
    refused(ann.api.put_link(Uuid::new_v4(), &new), Problem::NotFound);

    // The app of another device brings the note back, but not the link.
    let link = share(&mut ann, "forgotten");
    assert_eq!(ann.api.links().unwrap().len(), 1);
    ann.push(NOTE, vec![deleted(PAGE)]).unwrap();
    assert!(is_there(&server, link), "only a page was deleted");
    // `forget` is for deleted notes. An earlier server left the link of one there.
    let delete = |tx: &rusqlite::Transaction| Ok(tx.execute("UPDATE notes SET deleted = 1", [])?);
    server.cloud.db.write(delete).unwrap();
    let forget = json(&Forget {
        proof: proof("ann"),
        notes: vec![NOTE],
    });
    let token = ann.api.token.clone();
    let forget = server.send("POST", "/v1/notes/forget", token.as_deref(), forget);
    assert_eq!(forget.0, 200);
    assert!(!is_there(&server, link));
    wait_until_gone(&server, "forgotten");

    let link = share(&mut ann, "account");
    let delete = json(&DeleteAccount {
        proof: proof("ann"),
    });
    let done = server.send("DELETE", "/v1/account", token.as_deref(), delete);
    assert_eq!(done.0, 200);
    assert!(!is_there(&server, link) && !shows(&server, link, "account"));
}

#[test]
fn an_object_stays_as_long_as_a_link_needs_it() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    ann.write(NOTE, PAGE, "shared");
    let other = Uuid::from_u128(4);
    ann.share(LINK, ["title", "shared", "file"]).unwrap();
    ann.share(other, ["title 2", "shared", "file"]).unwrap();
    ann.write(NOTE, PAGE, "new");
    // The version goes, and what was uploaded for nothing, too.
    ann.api.put(b"never used".to_vec()).unwrap();
    let old = |tx: &rusqlite::Transaction| {
        let sql = "UPDATE revisions SET until = 1 WHERE until IS NOT NULL";
        Ok(tx.execute(sql, [])?)
    };
    server.cloud.db.write(old).unwrap();
    server.cloud.upkeep(now() + 20 * DAY).unwrap();
    assert_eq!(ann.history(NOTE, PAGE), ["new"]);
    assert!(!has(&server, "never used"));
    let are_kept = |all: [&str; 3]| assert!(all.iter().all(|c| has(&server, c)), "{all:?}");
    are_kept(["title", "shared", "file"]);
    ann.api.end_link(LINK).unwrap();
    wait_until_gone(&server, "title");
    are_kept(["title 2", "shared", "file"]);
    assert!(shows(&server, other, "shared"));
    server.cloud.upkeep(now() + 31 * DAY).unwrap();
    for gone in ["title 2", "shared", "file"] {
        assert!(!has(&server, gone), "{gone}");
    }
    assert_eq!(ann.bytes(), space(1, 2));
}

#[test]
fn a_link_has_limits() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    let rules = server.api().server().unwrap().links.unwrap();
    assert_eq!((rules.days, rules.max_links), (vec![7, 30, 90], 50));
    let good = ann.copy(["title", "page", "file"]);
    let mut try_it = |change: &dyn Fn(&mut PutLink), problem| {
        let mut new = good.clone();
        change(&mut new);
        refused(ann.api.put_link(LINK, &new), problem);
    };
    try_it(&|new| new.days = 365, Problem::Invalid);
    try_it(&|new| drop(new.parts.remove(0)), Problem::Invalid);
    try_it(&|new| new.parts[1].body.clear(), Problem::Invalid);
    try_it(&|new| new.parts[1].part = MANIFEST, Problem::Invalid);
    try_it(
        &|new| new.parts[1].files.push(hash("never sent")),
        Problem::MissingObjects,
    );
    let many = |new: &mut PutLink| {
        let page = new.parts[1].clone();
        let page = |_| LinkPart {
            part: Uuid::new_v4(),
            ..page.clone()
        };
        new.parts.extend((0..MAX_LINK_PAGES).map(page));
    };
    try_it(&many, Problem::TooLarge);
    let set = |sql: &str| {
        server
            .cloud
            .db
            .write(|tx| Ok(tx.execute(sql, [])?))
            .unwrap()
    };
    set("UPDATE objects SET size = 105000000");
    try_it(&|_| {}, Problem::TooLarge);
    set("UPDATE objects SET size = 5");
    set("UPDATE accounts SET quota = bytes");
    try_it(&|_| {}, Problem::QuotaExceeded);
    set("UPDATE accounts SET quota = NULL");
    assert!(!is_there(&server, LINK));

    for _ in 0..50 {
        ann.api.put_link(Uuid::new_v4(), &good).unwrap();
    }
    refused(ann.api.put_link(LINK, &good), Problem::QuotaExceeded);
    let first = ann.api.links().unwrap()[0].link;
    ann.api.put_link(first, &good).unwrap(); // one that is there may still change
    ann.api.end_link(first).unwrap();
    ann.api.put_link(LINK, &good).unwrap();
}

#[test]
fn strangers_cannot_guess_a_link_or_stop_its_owner() {
    let folder = Folder::new();
    let mut config = config(&folder.0);
    config.behind_proxy = true;
    let server = Server::of(Cloud::open(config).unwrap());
    let mut ann = User::new(&server, "ann");
    ann.share(LINK, ["title", "page", "file"]).unwrap();
    let ask = |address: &str, link: Uuid| {
        let headers = [("x-forwarded-for", address)];
        server
            .ask("GET", &format!("/v1/shared/{link}"), &headers, "")
            .0
    };
    assert!((0..31).any(|_| ask("192.0.2.1", Uuid::new_v4()) == 429));
    // Whoever has a good link still gets the note, and a note has many pages.
    assert!((0..500).all(|_| ask("192.0.2.1", LINK) == 200));
    assert!((0..3000).any(|_| ask("192.0.2.1", LINK) == 429));
    assert_eq!(ask("192.0.2.2", LINK), 200);
    ann.api.account().unwrap();

    // No place for free downloads.
    server.cloud.limits.send(1, MOST_SENT, now()).unwrap();
    assert_eq!(ask("192.0.2.2", LINK), 429);
    let bytes = ann.api.get(hash("page")).unwrap();
    assert_eq!(bytes, b"page", "the owner has limits of their own");
}

#[test]
fn a_server_can_do_without_links() {
    let folder = Folder::new();
    let config = config(&folder.0);
    let server = Server::with(config.clone());
    let mut ann = User::new(&server, "ann");
    ann.share(LINK, ["title", "page", "file"]).unwrap();
    let page = server.send("GET", "/s", None, "");
    assert_eq!(page.0, 200);
    let policy = server.header("/s", "content-security-policy").unwrap();
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
    let referrer = server.header("/s", "referrer-policy");
    assert_eq!(referrer.as_deref(), Some("no-referrer"));
    let token = ann.api.token.clone();
    drop(server);

    let mut off = config.clone();
    off.links = false;
    let server = Server::with(off);
    assert_eq!(server.api().server().unwrap().links, None);
    let nothing = server.send("GET", "/nothing", None, "");
    for path in [
        "/s",
        "/s/page.js",
        "/v1/links",
        &format!("/v1/shared/{LINK}"),
    ] {
        assert_eq!(server.send("GET", path, token.as_deref(), ""), nothing);
    }
    drop(server);
    assert!(shows(&Server::with(config), LINK, "page"));
}

#[test]
fn the_administrator_can_end_a_link() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut ann = User::new(&server, "ann");
    ann.share(LINK, ["title", "page", "file"]).unwrap();
    let password = server.cloud.new_admin_password().unwrap();
    let state = server.send("GET", "/admin/state", Some(&password), "").1;
    let state: Value = serde_json::from_slice(&state).unwrap();
    assert_eq!(state["accounts"][0]["links"], 1);
    assert!(!state.to_string().contains(&LINK.to_string()));
    let end = || {
        let ask = json!({"link": LINK.simple().to_string()}).to_string();
        server.send("POST", "/admin/unlink", Some(&password), ask).1
    };
    assert_eq!(end(), br#"{"Ok":true}"#);
    assert_eq!(end(), br#"{"Ok":false}"#);
    assert!(!is_there(&server, LINK) && !has(&server, "page"));
}

/// Somebody may have ended them since.
#[test]
fn no_link_comes_back_with_an_old_copy() {
    let folder = Folder::new();
    let at = |name: &str| config(&folder.0.join(name));
    let to = folder.0.join("backup").to_string_lossy().to_string();
    let server = Server::with(at("first"));
    let mut ann = User::new(&server, "ann");
    ann.write(NOTE, PAGE, "page");
    ann.share(LINK, ["title", "page", "file"]).unwrap();
    let made = backup::backup(&at("first"), &to).unwrap();
    assert_eq!(made.bad, 0);
    let token = ann.api.token.clone();
    drop(server);

    assert_eq!(backup::restore(&at("second"), &to, None).unwrap(), 0);
    let restored = Server::with(at("second"));
    assert!(!is_there(&restored, LINK));
    assert!(has(&restored, "page") && !has(&restored, "file"));
    assert_eq!(repair::check(&at("second"), None).unwrap(), []);

    // `repair` is also for a data folder that somebody put back.
    std::fs::remove_file(
        (at("first").data.join("objects")).join(freeink_cloud::objects::name(1, &hash("title"))),
    )
    .unwrap();
    repair::repair(&at("first")).unwrap();
    assert_eq!(repair::check(&at("first"), None).unwrap(), []);
    let server = Server::with(at("first"));
    let mut api = server.api();
    api.token = token;
    let mut ann = User { api, seen: 0 };
    assert_eq!(ann.api.links().unwrap(), []);
    assert_eq!(ann.bytes(), space(1, 2));
    ann.share(LINK, ["title", "page", "file"]).unwrap();
    assert!(shows(&server, LINK, "title"));
}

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
        "pages": ids});
    let new = Note {
        manifest,
        pages: ids.into_iter().zip(pages.clone()).collect(),
        ..Note::default()
    };
    let pdf = b"%PDF-1.7 ".repeat(500_000);
    // Two entries of a ZIP, so it is sent in pieces that begin with them.
    let word: Vec<u8> = (0..3_000_000u32)
        .map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    {
        let mut state = ann.library.0.borrow_mut();
        state.files.insert((NOTE, "p".into()), pdf.clone());
        state.files.insert((NOTE, "w".into()), word.clone());
        state.notes.insert(NOTE, new);
        state.save(NOTE, ids.into_iter().chain([MANIFEST]));
    }

    // It works before the note was ever synced, and after that no file is sent twice.
    let address = ann.share().unwrap();
    let text = address.to_string();
    let (note, files) = open_it(&server, &Address::read(&text).unwrap()).unwrap();
    assert_eq!(note.manifest["title"], "Physics");
    assert_eq!(note.manifest["created"], 5);
    assert!(note.manifest.get("folder").is_none());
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
            let content = serde_json::from_value::<freeink_sync::content::Part>(content.clone());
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
    let picture = json!({"size": 3_000_000, "key": key.to_text(), "objects": [hash("picture")]});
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
