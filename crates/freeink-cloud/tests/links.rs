//! Links to a copy of a note: what they show, to whom, and when they end.

mod common;

use common::user::{DAY, User, deleted, json, proof, refused, space};
use common::{Folder, Server, config};
use freeink_cloud::limits::MOST_SENT;
use freeink_cloud::{Cloud, backup, now, repair};
use freeink_sync::Error;
use freeink_sync::wire::*;
use serde_json::{Value, json};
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
    let leads_to_web = |page: &[u8]| String::from_utf8_lossy(page).contains("data-web=\"on\"");
    assert!(!leads_to_web(&page.1));
    let policy = server.header("/s", "content-security-policy").unwrap();
    assert!(policy.starts_with("default-src 'none'"), "{policy}");
    let referrer = server.header("/s", "referrer-policy");
    assert_eq!(referrer.as_deref(), Some("no-referrer"));
    let token = ann.api.token.clone();
    drop(server);

    let mut web = config.clone();
    web.web = true;
    let server = Server::with(web);
    assert!(leads_to_web(&server.send("GET", "/s", None, "").1));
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
