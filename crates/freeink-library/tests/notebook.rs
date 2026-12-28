//! What the simulator in `freeink-cloud/tests/devices` does not come across. It compares every
//! answer of this library with one in memory, while devices write and lose their connection.

use freeink_library::{Notebook, Release, catch_up, is_on, turn_off, turn_on};
use freeink_sync::Error;
use freeink_sync::client::{Change, Library, Record};
use freeink_sync::content::Common;
use freeink_sync::crypto::Key;
use freeink_sync::wire::MANIFEST;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

struct App {
    path: PathBuf,
    conn: Connection,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

const NOTE: Uuid = Uuid::from_u128(7);

fn page(id: u128, text: &str) -> String {
    let id = Uuid::from_u128(id);
    format!(r#"{{"id":"{id}","items":[{{"id":"a","text":"{text}"}}]}}"#)
}

impl App {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("freeink-library-{}.db", Uuid::new_v4()));
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT NOT NULL,
                 created INTEGER NOT NULL, modified INTEGER NOT NULL, json TEXT NOT NULL,
                 linked_path TEXT);
             CREATE TABLE pages (note_id TEXT NOT NULL, n INTEGER NOT NULL, json TEXT NOT NULL,
                 PRIMARY KEY (note_id, n));
             CREATE TABLE pdfs (note_id TEXT NOT NULL, id TEXT NOT NULL, data BLOB NOT NULL,
                 PRIMARY KEY (note_id, id));",
        )
        .unwrap();
        Self { path, conn }
    }

    fn save(&self, note: Uuid, pages: &[(i64, String)]) {
        for (n, json) in pages {
            let sql = "INSERT OR REPLACE INTO pages (note_id, n, json) VALUES (?1, ?2, ?3)";
            let values = params![note.to_string(), n, json];
            self.conn.execute(sql, values).unwrap();
        }
        self.save_row(note, json!({"id": note, "title": "t", "pages": []}));
    }

    fn save_row(&self, note: Uuid, json: Value) {
        let sql = "INSERT INTO notes VALUES (?1, 't', 1, 2, ?2, 'linked')
            ON CONFLICT (id) DO UPDATE SET json = excluded.json, modified = modified + 1";
        let values = params![note.to_string(), json.to_string()];
        self.conn.execute(sql, values).unwrap();
    }

    fn library(&self, key: &Key) -> Notebook {
        let conn = Connection::open(&self.path).unwrap();
        let gate = |_, _: Option<&_>| Ok(Box::new(|_| ()) as Release);
        Notebook::new(conn, key.clone(), Box::new(gate))
    }

    /// The pages as the app reads them.
    fn pages(&self, note: Uuid) -> Vec<Value> {
        let sql = "SELECT json FROM pages WHERE note_id = ?1 ORDER BY n";
        let mut stmt = self.conn.prepare(sql).unwrap();
        let pages = stmt.query_map([note.to_string()], |r| r.get::<_, String>(0));
        let pages = pages.unwrap().map(|page| page.unwrap());
        pages.map(|p| serde_json::from_str(&p).unwrap()).collect()
    }
}

fn ids(library: &Notebook, note: Uuid) -> Vec<Uuid> {
    let manifest = library.doc(note, MANIFEST).unwrap().unwrap();
    serde_json::from_value(manifest["pages"].clone()).unwrap()
}

#[test]
fn two_copies_of_a_library_get_the_same_ids() {
    let (key, bare) = (Key::random(), |text: &str| {
        json!({"items": [{"text": text}, {"text": text}]}).to_string()
    });
    let notes: Vec<_> = (0..2)
        .map(|n| {
            let app = App::new();
            app.save(NOTE, &[(0, bare("x")), (1, page(5, "y")), (2, bare("x"))]);
            // Up to FreeInk 1.2 the pages were in the note.
            let inside = [bare("p"), bare("q")].map(|p| serde_json::from_str::<Value>(&p).unwrap());
            let old = Uuid::from_u128(8);
            app.save_row(old, json!({"id": old, "title": "t", "pages": inside}));
            turn_on(&app.conn, &[]).unwrap();
            if n == 1 {
                // The user is faster than the first contact with the server.
                app.save(NOTE, &[(1, page(5, "z"))]);
            }
            let library = app.library(&key);
            assert_eq!(library.waiting().unwrap(), [NOTE, old]);
            let local = library.local(NOTE).unwrap().unwrap();
            assert_eq!(local.changed.len(), 4);
            // Nobody else has seen the version from before, so it is not a common one.
            assert_eq!(library.synced(NOTE, Uuid::from_u128(5)).unwrap(), None);
            let pages = [app.pages(NOTE), app.pages(old)];
            for page in pages.iter().flatten() {
                assert!(page["items"][0]["id"].is_string());
            }
            (pages, ids(&library, NOTE), ids(&library, old))
        })
        .collect();
    assert_eq!((&notes[0].1, &notes[0].2), (&notes[1].1, &notes[1].2));
    assert_eq!(notes[0].0[0][0], notes[1].0[0][0]);
    assert_eq!(notes[0].0[1], notes[1].0[1]);
    assert_ne!(notes[0].1[0], notes[0].1[2]);
}

#[test]
fn pages_without_a_good_id_get_one() {
    let app = App::new();
    app.save(NOTE, &[(0, page(1, "x")), (1, page(2, "y"))]);
    turn_on(&app.conn, &[]).unwrap();
    let mut library = app.library(&Key::random());
    let seen = library.local(NOTE).unwrap().unwrap();
    let sent = Change {
        record: Some(Record::default()),
        unmark: seen.changed.iter().copied().collect(),
        synced: [MANIFEST, Uuid::from_u128(1), Uuid::from_u128(2)]
            .map(|part| {
                let doc = library.doc(NOTE, part).unwrap().unwrap();
                (
                    part,
                    Some(freeink_sync::content::Common { doc, read: None }.to_text()),
                )
            })
            .into(),
        ..Change::default()
    };
    assert!(library.apply(NOTE, Some(Some(seen.version)), sent).unwrap());
    assert!(library.waiting().unwrap().is_empty());
    // A new page has no common version. Its neighbor still does.
    app.save(NOTE, &[(2, page(3, "new"))]);
    assert!(library.synced(NOTE, Uuid::from_u128(3)).unwrap().is_none());
    assert!(library.synced(NOTE, Uuid::from_u128(2)).unwrap().is_some());

    // An older FreeInk forgets ids when something is undone. Another one doubles a page.
    let bare = json!({"items": []}).to_string();
    app.save(NOTE, &[(0, bare), (2, page(2, "y"))]);
    let local = library.local(NOTE).unwrap().unwrap();
    let ids = ids(&library, NOTE);
    assert_eq!(ids[1], Uuid::from_u128(2));
    assert!(ids[0] != ids[2] && !ids[..1].contains(&Uuid::from_u128(1)));
    assert_eq!(local.changed, [MANIFEST, ids[0], ids[2]].into());
    assert_eq!(app.pages(NOTE)[2]["items"][0]["text"], "y");

    // A page that nobody can read. Its note is not sent, and stays as it is.
    app.save(NOTE, &[(1, "{\"id\":".into())]);
    assert_eq!(library.waiting().unwrap(), [NOTE]);
    let damaged = library.doc(NOTE, MANIFEST).unwrap_err();
    assert!(matches!(damaged, Error::Damaged(_)));
}

#[test]
fn deleting_a_page_and_changing_another_keeps_its_common_version() {
    let app = App::new();
    let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
    app.save(
        NOTE,
        &[(0, page(1, "a")), (1, page(2, "b")), (2, page(3, "c"))],
    );
    turn_on(&app.conn, &[]).unwrap();
    // As if an older version had turned the cloud on.
    let old = "DROP INDEX cloud_unread; DROP INDEX cloud_busy; DROP TRIGGER cloud_writes;
        CREATE TRIGGER cloud_writes AFTER INSERT ON pages BEGIN SELECT 1; END";
    app.conn.execute_batch(old).unwrap();
    catch_up(&app.conn).unwrap();
    catch_up(&app.conn).unwrap();
    let mut library = app.library(&Key::random());
    let seen = library.local(NOTE).unwrap().unwrap();
    let sent = Change {
        record: Some(Record::default()),
        unmark: seen.changed.into_iter().collect(),
        synced: [MANIFEST, a, b, c]
            .map(|part| {
                let doc = library.doc(NOTE, part).unwrap().unwrap();
                (part, Some(Common { doc, read: None }.to_text()))
            })
            .into(),
        ..Change::default()
    };
    assert!(library.apply(NOTE, Some(Some(seen.version)), sent).unwrap());
    let before_b = library.doc(NOTE, b).unwrap().unwrap();

    // As `NotebookStore::write_note` saves `[A, B, C] -> [B', C]`: row 1 (`B`) is deleted before
    // `C` moves forward and `B'` is written over row 0.
    app.conn
        .execute_batch(&format!(
            "DELETE FROM pages WHERE note_id = '{NOTE}' AND n >= 1 AND n < 2;
             UPDATE pages SET n = -1 - n WHERE note_id = '{NOTE}' AND n >= 2;
             UPDATE pages SET n = -1 - 1 - n WHERE note_id = '{NOTE}' AND n < 0;
             INSERT OR REPLACE INTO pages (note_id, n, json) VALUES ('{NOTE}', 0, '{}');",
            page(2, "b changed")
        ))
        .unwrap();
    app.save_row(NOTE, json!({"id": NOTE, "title": "t", "pages": []}));
    assert_eq!(
        library.synced(NOTE, b).unwrap(),
        Some(Common {
            doc: before_b,
            read: None
        })
    );
}

#[test]
fn some_notes_wait_until_somebody_writes_in_them() {
    let app = App::new();
    let other = Uuid::from_u128(8);
    app.save(NOTE, &[(0, page(1, "Welcome"))]);
    app.save(other, &[(0, page(2, "x"))]);
    let before = app.pages(NOTE);
    turn_on(&app.conn, &[NOTE]).unwrap();
    let library = app.library(&Key::random());
    assert_eq!(library.waiting().unwrap(), [other]);
    assert_eq!(app.pages(NOTE), before);
    // The app saves the open note when it ends, also if nobody wrote in it.
    app.conn
        .execute("UPDATE notes SET json = json", [])
        .unwrap();
    assert_eq!(library.waiting().unwrap(), [other]);
    app.save(NOTE, &[(0, page(1, "Welcome!"))]);
    assert_eq!(library.waiting().unwrap(), [NOTE, other]);

    assert!(is_on(&app.conn).unwrap());
    // An older FreeInk turns the cloud off, too, and knows only these.
    let sql = "SELECT group_concat(name, ' ' ORDER BY name) FROM sqlite_schema
        WHERE type = 'trigger'";
    let triggers: String = app.conn.query_row(sql, [], |r| r.get(0)).unwrap();
    let old = "cloud_adds cloud_deletes cloud_replaces cloud_saves cloud_writes";
    assert_eq!(triggers, old);
    turn_off(&app.conn).unwrap();
    assert!(!is_on(&app.conn).unwrap());
    app.save(NOTE, &[(0, page(1, "Bye"))]);
    turn_on(&app.conn, &[]).unwrap();
    assert_eq!(library.waiting().unwrap(), [NOTE, other]);
}

#[test]
fn a_note_takes_its_folder_along_and_out_again() {
    let app = App::new();
    app.save(NOTE, &[(0, page(1, "x"))]);
    catch_up(&app.conn).unwrap(); // nothing to do without the cloud
    turn_on(&app.conn, &[]).unwrap();
    let mut library = app.library(&Key::random());
    let row = |folder: Value| json!({"id": NOTE, "title": "t", "pages": [], "folder": folder});
    let folder = || -> Value {
        let sql = "SELECT json FROM notes";
        let json: String = app.conn.query_row(sql, [], |r| r.get(0)).unwrap();
        serde_json::from_str::<Value>(&json).unwrap()["folder"].take()
    };
    let sent = |library: &mut Notebook| {
        assert_eq!(library.waiting().unwrap(), [NOTE]);
        let doc = library.doc(NOTE, MANIFEST).unwrap().unwrap();
        let common = Common {
            doc: doc.clone(),
            read: None,
        };
        let change = Change {
            synced: vec![(MANIFEST, Some(common.to_text()))],
            unmark: vec![MANIFEST, Uuid::from_u128(1)],
            ..Change::default()
        };
        assert!(library.apply(NOTE, None, change).unwrap());
        doc.get("folder").cloned()
    };
    // A note that never had one is not sent again because of this field.
    assert_eq!(sent(&mut library), None);
    app.save_row(NOTE, row(Value::Null));
    assert!(library.waiting().unwrap().is_empty());
    app.save_row(NOTE, row("Math".into()));
    // FreeInk 1.26 has folders, but its library did not know them and took the mark away.
    app.conn.execute("DELETE FROM cloud_changed", []).unwrap();
    assert!(library.waiting().unwrap().is_empty());
    catch_up(&app.conn).unwrap();
    assert_eq!(sent(&mut library), Some("Math".into()));
    app.save_row(NOTE, row("Math".into()));
    assert!(library.waiting().unwrap().is_empty());
    // A program without folders saves the note, and then a newer one is there again.
    app.save_row(NOTE, json!({"id": NOTE, "title": "t", "pages": []}));
    assert!(library.waiting().unwrap().is_empty());
    catch_up(&app.conn).unwrap();
    assert!(library.waiting().unwrap().is_empty());
    assert_eq!(folder(), "Math");
    app.save_row(NOTE, row(Value::Null));
    catch_up(&app.conn).unwrap();
    assert_eq!(sent(&mut library), Some(Value::Null));

    // From another device.
    let mut manifest = library.doc(NOTE, MANIFEST).unwrap().unwrap();
    for (theirs, here) in [
        (Some(json!("Physics")), json!("Physics")),
        (Some(Value::Null), Value::Null),
        (Some(json!("Math")), json!("Math")),
        (Some(json!({"name": "Math"})), Value::Null), // the app could not read the note
        (None, Value::Null),
    ] {
        let fields = manifest.as_object_mut().unwrap();
        fields.remove("folder");
        fields.extend(theirs.map(|folder| ("folder".to_string(), folder)));
        let change = Change {
            local: vec![(MANIFEST, manifest.to_string())],
            ..Change::default()
        };
        assert!(library.apply(NOTE, None, change).unwrap());
        assert_eq!(folder(), here);
    }

    // A damaged note does not keep the others from catching up.
    app.save_row(NOTE, json!({"id": NOTE, "title": "t", "pages": []}));
    let sql = "INSERT INTO notes VALUES ('damaged', '', 0, 0, '{', NULL)";
    app.conn.execute(sql, []).unwrap();
    let sql = "INSERT INTO cloud_synced (note, part, json) SELECT 'damaged', '', json
        FROM cloud_synced WHERE part = ''";
    app.conn.execute(sql, []).unwrap();
    let sql = "UPDATE cloud_synced SET json = '{\"folder\":\"Math\"}' WHERE part = ''";
    app.conn.execute(sql, []).unwrap();
    catch_up(&app.conn).unwrap();
    app.conn
        .execute("DELETE FROM notes WHERE id = 'damaged'", [])
        .unwrap();
    assert_eq!(folder(), "Math");
}

#[test]
fn the_app_is_asked_before_a_note_is_written() {
    let app = App::new();
    app.save(NOTE, &[(0, page(1, "x"))]);
    turn_on(&app.conn, &[]).unwrap();
    // What will be written, and whether it was. The first answer is no: the app is about to end.
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let gate = move |note, change: Option<&Change>| {
        let mut asked = log.lock().unwrap();
        asked.push((note, change.map(|c| c.delete), None));
        if asked.len() == 1 {
            return Err(Error::Library("closed".into()));
        }
        let log = log.clone();
        Ok(Box::new(move |written| {
            log.lock().unwrap().last_mut().unwrap().2 = Some(written);
        }) as Release)
    };
    let conn = Connection::open(&app.path).unwrap();
    let mut library = Notebook::new(conn, Key::random(), Box::new(gate));
    let last = || *asked.lock().unwrap().last().unwrap();
    let delete = Change {
        delete: true,
        ..Change::default()
    };
    library.apply(NOTE, None, delete.clone()).unwrap_err();
    assert_eq!(last(), (NOTE, Some(true), None));
    assert_eq!(app.pages(NOTE).len(), 1);
    // The item has an id already, and so has the page.
    assert_eq!(library.waiting().unwrap(), [NOTE]);
    assert_eq!(last(), (NOTE, None, Some(false)));
    app.save(NOTE, &[(1, json!({"items": []}).to_string())]);
    assert_eq!(library.waiting().unwrap(), [NOTE]);
    assert_eq!(last(), (NOTE, None, Some(true)));
    let old = library.apply(NOTE, Some(Some(0)), delete.clone());
    assert!(!old.unwrap());
    assert_eq!(last(), (NOTE, Some(true), Some(false)));
    // What only the cloud remembers needs no permission.
    let before = asked.lock().unwrap().len();
    assert!(library.apply(NOTE, None, Change::default()).unwrap());
    assert_eq!(asked.lock().unwrap().len(), before);
    // Its changes wait, but the others hear at once that it is gone.
    library.later.insert(NOTE);
    assert!(library.waiting().unwrap().is_empty());
    app.conn.execute("DELETE FROM notes", []).unwrap();
    assert_eq!(library.waiting().unwrap(), [NOTE]);
}
