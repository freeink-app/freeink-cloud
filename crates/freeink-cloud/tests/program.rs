//! The real program with a real connection: it is killed, backed up and restored.

mod common;

use common::Folder;
use common::library::{Note, Program, Shared};
use freeink_sync::Error;
use freeink_sync::api::{Api, Http, Request};
use freeink_sync::client::Client;
use freeink_sync::crypto::Key;
use freeink_sync::share::{Address, Piece, open};
use freeink_sync::wire::{MANIFEST, Problem};
use serde_json::json;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use uuid::Uuid;

/// The environment of one server.
struct Place {
    folder: Folder,
    port: u16,
}

struct Running {
    child: Child,
    log: Option<std::thread::JoinHandle<String>>,
}

impl Place {
    fn new() -> Self {
        // Not one that the system gives to clients: those take it while the server is down.
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let first = 10_000 + (std::process::id() % 20_000) as u16;
        let port = loop {
            let port = first
                .checked_add(NEXT.fetch_add(1, Ordering::SeqCst))
                .expect("no free port");
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(_) => break port,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                Err(e) => panic!("cannot bind the test server to localhost: {e}"),
            }
        };
        let place = Self {
            folder: Folder::new(),
            port,
        };
        std::fs::create_dir_all(&place.folder.0).unwrap();
        place
    }

    fn command(&self, data: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_freeink-cloud"));
        command.args(args).env_clear();
        command.env("FREEINK_DATA", self.folder.0.join(data));
        command.env("FREEINK_QUOTA_MB", "100"); // the disk of a test may be small
        command.env("FREEINK_BIND", format!("127.0.0.1:{}", self.port));
        command
    }

    fn run(&self, data: &str, args: &[&str]) -> Output {
        self.command(data, args).output().unwrap()
    }

    fn done(&self, data: &str, args: &[&str]) -> String {
        let output = self.run(data, args);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            text(&output.stderr)
        );
        text(&output.stdout)
    }

    fn start(&self, data: &str) -> Running {
        let mut command = self.command(data, &["serve"]);
        let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap());
        let mut log = String::new();
        while !log.contains("\"ready\"") {
            assert_ne!(
                lines.read_line(&mut log).unwrap(),
                0,
                "it did not start: {log}"
            );
        }
        let log = Some(std::thread::spawn(move || {
            lines.read_to_string(&mut log).unwrap();
            log
        }));
        Running { child, log }
    }

    /// Whether the page of the administrator opens with this password.
    fn is_admin(&self, password: &str) -> bool {
        let ask = Request {
            method: "GET",
            path: "/admin/state".into(),
            token: Some(password),
            body: Vec::new(),
        };
        let mut server = Connection(format!("http://127.0.0.1:{}", self.port));
        server.send(ask).unwrap().0 == 200
    }

    fn api(&self) -> Api<Connection> {
        Api::new(Connection(format!("http://127.0.0.1:{}", self.port)), None)
    }
}

impl Running {
    /// At once, as when the power fails. Returns what it has logged.
    fn kill(&mut self) -> String {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.log.take().unwrap().join().unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Connection(String);

impl Http for Connection {
    fn send(&mut self, r: Request) -> Result<(u16, Vec<u8>), String> {
        let mut request = ureq::http::Request::builder().method(r.method);
        if let Some(token) = r.token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let request = request.uri(self.0.clone() + &r.path).body(r.body).unwrap();
        let config = ureq::Agent::config_builder().http_status_as_error(false);
        let config = config.allow_non_standard_methods(true).build();
        let answer = ureq::Agent::new_with_config(config).run(request);
        let mut answer = answer.map_err(|e| e.to_string())?;
        let body = answer
            .body_mut()
            .with_config()
            .limit(100_000_000)
            .read_to_vec();
        Ok((answer.status().as_u16(), body.map_err(|e| e.to_string())?))
    }
}

/// Returns the problem with a note, if there is one.
fn sync(
    library: &mut Shared,
    api: &mut Api<Connection>,
    key: &Key,
) -> Result<Option<Error>, Error> {
    let program = Program::default();
    let mut client = Client {
        library,
        api,
        reader: &program,
        key,
        program: "1",
    };
    client.sync().map(|report| report.problem)
}

fn write_note(library: &Shared, title: &str, ink: &str) -> Uuid {
    let (note, page) = (Uuid::new_v4(), Uuid::new_v4());
    let mut state = library.0.borrow_mut();
    let new = Note {
        manifest: json!({"title": title, "created": 0, "word": null, "pages": [page]}),
        pages: [(page, json!({"items": [{"id": "1", "text": ink}]}))].into(),
        ..Note::default()
    };
    state.notes.insert(note, new);
    state.save(note, [page, MANIFEST]);
    note
}

fn titles(library: &Shared) -> Vec<String> {
    let state = library.0.borrow();
    let titles = state
        .notes
        .values()
        .map(|n| n.manifest["title"].as_str().unwrap().into());
    let mut titles: Vec<String> = titles.collect();
    titles.sort();
    titles
}

fn contains(folder: &Path, text: &str) -> bool {
    std::fs::read_dir(folder).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => contains(&path, text),
            false => {
                let bytes = std::fs::read(path).unwrap();
                bytes
                    .windows(text.len())
                    .any(|part| part == text.as_bytes())
            }
        }
    })
}

#[test]
fn a_server_is_killed_backed_up_and_restored() {
    let place = Place::new();
    let mut server = place.start("data");
    assert!(
        !place.run("data", &["serve"]).status.success(),
        "two servers in one folder"
    );
    place.done("data", &["health"]);
    let invite = place.done("data", &["invite"]);
    place.done("data", &["admin"]);
    place.done("data", &["admin", "off"]);
    let script = format!("http://127.0.0.1:{}/admin/page.js", place.port);
    let config = ureq::Agent::config_builder().http_status_as_error(false);
    let off = ureq::Agent::new_with_config(config.build());
    let off = off.get(script).call().unwrap();
    assert_eq!(off.status(), 404);
    assert_eq!(
        off.headers()["cache-control"],
        "no-store",
        "a proxy keeps it"
    );
    let admin = place.done("data", &["admin"]);
    assert!(place.is_admin(&admin));

    let mut api = place.api();
    let (access, code) = api
        .register("ann", "geheim 1", Some(invite), "laptop of Ann")
        .unwrap();
    let mut library = Shared::default();
    let first = write_note(&library, "Physics notes", "E equals m c squared");
    assert_eq!(sync(&mut library, &mut api, &access.key), Ok(None));
    assert!(
        place
            .done("data", &["accounts"])
            .starts_with("ann\t0 of 100 MB")
    );

    // What the server said to have is there after it was killed.
    let log = server.kill();
    write_note(&library, "While away", "still works");
    assert!(matches!(
        sync(&mut library, &mut api, &access.key),
        Err(Error::Offline(_))
    ));
    let mut server = place.start("data");
    assert_eq!(sync(&mut library, &mut api, &access.key), Ok(None));
    let to = place.folder.0.join("backup").to_string_lossy().to_string();
    place.done("data", &["backup", &to]);
    write_note(&library, "After the backup", "new");
    assert_eq!(sync(&mut library, &mut api, &access.key), Ok(None));

    // Nothing that is secret or tells about a note is in the log, or on the disk of the server.
    let log = log + &server.kill();
    assert!(log.contains("POST /v1/push"));
    assert!(log.contains("FREEINK_BACKUP_TO is not set"));
    let object = std::fs::read_dir(place.folder.0.join("data/objects/1")).unwrap();
    let object = object
        .flat_map(|d| std::fs::read_dir(d.unwrap().path()).unwrap())
        .next();
    let object = object.unwrap().unwrap().file_name().into_string().unwrap();
    let key = access.key.to_text();
    let token = &access.token;
    for secret in ["geheim 1", token, &key, &code, &admin, "Physics", "squared"] {
        assert!(!log.contains(secret), "{secret} is in the log");
        assert!(
            !contains(&place.folder.0, secret),
            "{secret} is on the server"
        );
    }
    for name in ["ann", "Ann", &first.to_string(), &object, "127.0.0.1\""] {
        assert!(!log.contains(name), "{name} is in the log");
    }

    // The disk is gone. Another computer starts with the backup.
    assert!(
        place.run("data", &["restore", &to]).status.code() == Some(1),
        "it is not empty"
    );
    assert!(
        place
            .done("new", &["restore", &to])
            .contains(" 0 objects were missing")
    );
    assert_eq!(place.done("new", &["check"]), "Everything is there.");
    let _running = place.start("new");
    assert!(!place.is_admin(&admin), "it is in the backup");
    assert!(matches!(
        sync(&mut library, &mut api, &access.key),
        Err(Error::Refused(..))
    ));
    api.token = None;
    api.sign_in("ann", "geheim 1", "laptop").unwrap();
    assert_eq!(sync(&mut library, &mut api, &access.key), Ok(None));
    let (mut other, mut api) = (Shared::default(), place.api());
    let access = api.recover("ann", &code, "phone").unwrap();
    assert_eq!(sync(&mut other, &mut api, &access.key), Ok(None));
    assert_eq!(
        titles(&other),
        ["After the backup", "Physics notes", "While away"]
    );
    place.done("new", &["quota", "Ann", "0"]);
    write_note(&other, "Too much", "x");
    let full = sync(&mut other, &mut api, &access.key).unwrap();
    assert!(matches!(
        full,
        Some(Error::Refused(Problem::QuotaExceeded, ..))
    ));
    assert_eq!(titles(&other).len(), 4, "the note stays here");
    let warning = place.run("new", &["accounts"]).stderr;
    assert!(String::from_utf8_lossy(&warning).contains("no complete backup"));
    place.done("new", &["delete", "Ann"]);
    assert!(api.account().is_err());
    assert!(!place.folder.0.join("new/objects/1").exists());
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let from = entry.unwrap().path();
        let to = to.join(from.file_name().unwrap());
        match from.is_dir() {
            true => copy(&from, &to),
            false => drop(std::fs::copy(&from, &to).unwrap()),
        }
    }
}

/// Somebody put back a snapshot of the disk, and it even lacks some files.
#[test]
fn a_data_folder_that_is_an_old_copy_is_repaired() {
    let place = Place::new();
    let mut server = place.start("data");
    let invite = place.done("data", &["invite"]);
    let mut api = place.api();
    let new = api.register("ann", "geheim 1", Some(invite), "laptop");
    let key = new.unwrap().0.key;
    let mut library = Shared::default();
    write_note(&library, "Before", "1");
    assert_eq!(sync(&mut library, &mut api, &key), Ok(None));
    server.kill();
    copy(&place.folder.0.join("data"), &place.folder.0.join("old"));
    let mut server = place.start("data");
    write_note(&library, "After", "2");
    assert_eq!(sync(&mut library, &mut api, &key), Ok(None));
    server.kill();
    std::fs::remove_dir_all(place.folder.0.join("old/objects/1")).unwrap();

    let failed = place.run("old", &["check"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(place.done("old", &["repair"]).contains(" objects are lost"));
    assert_eq!(place.done("old", &["check"]), "Everything is there.");
    let _running = place.start("old");
    assert_eq!(sync(&mut library, &mut api, &key), Ok(None));
    let (mut other, mut api) = (Shared::default(), place.api());
    let access = api.sign_in("ann", "geheim 1", "phone").unwrap();
    assert_eq!(sync(&mut other, &mut api, &access.key), Ok(None));
    assert_eq!(titles(&other), ["After", "Before"]);
}

/// `data-0.6.2` was made by the program that was released with this number.
#[test]
fn data_and_backups_of_an_earlier_version_are_taken_over() {
    let place = Place::new();
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data-0.6.2");
    let at = |name: &str| place.folder.0.join(name);
    copy(&old.join("objects"), &at("data/objects"));
    copy(&old.join("objects"), &at("backup/objects"));
    std::fs::create_dir_all(at("backup/db")).unwrap();
    let database = |path: &Path| rusqlite::Connection::open(path).unwrap();
    for file in ["data/freeink-cloud.db", "backup/db/1798520978.db"] {
        let sql = std::fs::read_to_string(old.join("freeink-cloud.sql")).unwrap();
        database(&at(file)).execute_batch(&sql).unwrap();
    }
    let backup = at("backup").to_string_lossy().to_string();
    place.done("restored", &["restore", &backup]);

    for data in ["data", "restored"] {
        let mut running = place.start(data);
        let (mut library, mut api) = (Shared::default(), place.api());
        let access = api.sign_in("ann", "geheim 1", "phone").unwrap();
        assert_eq!(sync(&mut library, &mut api, &access.key), Ok(None));
        assert_eq!(titles(&library), ["After", "Before"]);
        assert_eq!(place.done(data, &["check"]), "Everything is there.");
        let note = *library.0.borrow().notes.keys().next().unwrap();
        let mut client = Client {
            library: &mut library,
            api: &mut api,
            reader: &Program::default(),
            key: &access.key,
            program: "1",
        };
        let link = Uuid::new_v4();
        client.share(note, link, 30, |_, _| ()).unwrap();
        let address = Address::new(&place.api().http.0, link, &access.key).unwrap();
        let mut pages = 0;
        let count = |piece| {
            pages += usize::from(matches!(piece, Piece::Page { .. }));
            Ok(())
        };
        open(Connection(address.server.clone()), &address, count).unwrap();
        assert_eq!(pages, 1);
        assert_eq!(api.links().unwrap().len(), 1);
        let id = link.simple().to_string();
        assert_eq!(place.done(data, &["unlink", &id]), "Done.");
        assert_eq!(place.run(data, &["unlink", &id]).status.code(), Some(1));
        assert_eq!(api.links().unwrap(), []);
        let log = running.kill();
        assert!(log.contains("GET /v1/shared/{link}"), "{log}");
        for secret in [&id, &link.to_string(), &access.key.of_link(link).to_text()] {
            assert!(!log.contains(secret), "{secret} is in the log");
        }
    }
    // The way back is the database as it was.
    let before = database(&at("data/before-migration-1.db"));
    let version = "PRAGMA user_version";
    let version: i64 = before.query_row(version, [], |r| r.get(0)).unwrap();
    assert_eq!(version, 1);
}
