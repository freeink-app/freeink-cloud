//! `freeink.db` beside the library in memory, written as FreeInk does it. Both must always give the
//! same answers.

use super::library::{Note, page_ids};
use freeink_library::{Notebook, Release, catch_up, turn_off, turn_on};
use freeink_sync::crypto::Key;
use freeink_sync::merge::same;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use uuid::Uuid;

/// The tables of FreeInk 1.16.
pub const TABLES: &str = "
    CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT NOT NULL, created INTEGER NOT NULL,
        modified INTEGER NOT NULL, json TEXT NOT NULL, linked_path TEXT);
    CREATE TABLE pages (note_id TEXT NOT NULL, n INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (note_id, n));
    CREATE TABLE pdfs (note_id TEXT NOT NULL, id TEXT NOT NULL, data BLOB NOT NULL,
        PRIMARY KEY (note_id, id));
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);";

pub struct Disk {
    /// The connection of the app.
    pub app: Connection,
    pub library: Notebook,
    /// Up to 1.16, FreeInk wrote all pages again behind one that is new or deleted.
    pub old: bool,
}

type Files = BTreeMap<(Uuid, String), Vec<u8>>;

fn open(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("PRAGMA synchronous = OFF").unwrap();
    conn
}

fn notebook(path: &Path, key: &Key) -> Notebook {
    let gate = |_, _: Option<&_>| Ok(Box::new(|_| ()) as Release);
    Notebook::new(open(path), key.clone(), Box::new(gate))
}

/// FreeInk writes the id first.
pub fn text_of(id: &str, page: &Value) -> String {
    format!(r#"{{"id":"{id}",{}"#, &page.to_string()[1..])
}

impl Disk {
    /// `notes` are there from before the cloud was turned on, without ids.
    pub fn new(path: &Path, key: &Key, notes: &[(Uuid, Note, Vec<Value>)], old: bool) -> Self {
        let app = open(path);
        app.execute_batch(TABLES).unwrap();
        for (id, note, pages) in notes {
            for (n, page) in pages.iter().enumerate() {
                let sql = "INSERT INTO pages VALUES (?1, ?2, ?3)";
                let values = params![id.to_string(), n as i64, page.to_string()];
                app.execute(sql, values).unwrap();
            }
            save_row(&app, *id, note);
        }
        turn_on(&app, &[]).unwrap();
        let library = notebook(path, key);
        Self { app, library, old }
    }

    /// The user turns the cloud off, and on again with another account.
    pub fn change_account(&mut self, key: &Key) {
        self.turn_off();
        turn_on(&self.app, &[]).unwrap();
        self.library = notebook(Path::new(self.app.path().unwrap()), key);
    }

    /// A newer app starts.
    pub fn update(&self) {
        catch_up(&self.app).unwrap();
    }

    /// The app saves a note.
    pub fn save(&self, id: Uuid, note: &Note, files: &Files) {
        let before = self.pages(id);
        let after: Vec<_> = page_ids(&note.manifest)
            .into_iter()
            .map(|page| (page, &note.pages[&page]))
            .collect();
        let is_same =
            |(old, new): &(&(Uuid, Value), &(Uuid, &Value))| old.0 == new.0 && old.1 == *new.1;
        let tx = self.app.unchecked_transaction().unwrap();
        let id_text = &id.to_string();
        let run = |sql: &str, values: &[&dyn rusqlite::ToSql]| tx.execute(sql, values).unwrap();
        for file in self.files(id) {
            if !files.contains_key(&(id, file.clone())) {
                let sql = "DELETE FROM pdfs WHERE note_id = ?1 AND id = ?2";
                run(sql, &[id_text, &file]);
            }
        }
        for ((_, file), data) in files.iter().filter(|((note, _), _)| *note == id) {
            let sql = "INSERT INTO pdfs SELECT ?1, ?2, ?3
                WHERE NOT EXISTS (SELECT 1 FROM pdfs WHERE note_id = ?1 AND id = ?2)";
            run(sql, &[id_text, file, data]);
        }
        let start = before.iter().zip(&after).take_while(is_same).count();
        let most = before.len().min(after.len()) - start;
        let ends = before.iter().rev().zip(after.iter().rev()).take(most);
        let moved = match self.old {
            true => 0,
            false => ends.take_while(is_same).count(),
        };
        let (old_end, new_end) = (before.len() - moved, after.len() - moved);
        if moved > 0 && old_end != new_end {
            let (from, to) = (new_end as i64, old_end as i64);
            let sql = "DELETE FROM pages WHERE note_id = ?1 AND n >= ?2 AND n < ?3";
            run(sql, &[id_text, &from, &to]);
            let sql = "UPDATE pages SET n = -1 - n WHERE note_id = ?1 AND n >= ?2";
            run(sql, &[id_text, &to]);
            let sql = "UPDATE pages SET n = ?2 - 1 - n WHERE note_id = ?1 AND n < 0";
            run(sql, &[id_text, &(from - to)]);
        }
        for (n, page) in after[..new_end].iter().enumerate() {
            let old = before[..old_end].get(n);
            if !old.is_some_and(|old| is_same(&(old, page))) {
                let text = text_of(&page.0.to_string(), page.1);
                let sql = "INSERT OR REPLACE INTO pages (note_id, n, json) VALUES (?1, ?2, ?3)";
                run(sql, &[id_text, &(n as i64), &text]);
            }
        }
        let sql = "DELETE FROM pages WHERE note_id = ?1 AND n >= ?2";
        run(sql, &[id_text, &(after.len() as i64)]);
        save_row(&tx, id, note);
        tx.commit().unwrap();
    }

    /// The app deletes a note.
    pub fn delete(&self, note: Uuid) {
        let tx = self.app.unchecked_transaction().unwrap();
        for sql in [
            "DELETE FROM pdfs WHERE note_id = ?1",
            "DELETE FROM pages WHERE note_id = ?1",
            "DELETE FROM notes WHERE id = ?1",
        ] {
            tx.execute(sql, [note.to_string()]).unwrap();
        }
        tx.commit().unwrap();
    }

    fn pages(&self, note: Uuid) -> Vec<(Uuid, Value)> {
        let sql = "SELECT n, json FROM pages WHERE note_id = ?1 ORDER BY n";
        let mut stmt = self.app.prepare_cached(sql).unwrap();
        let rows = stmt.query_map([note.to_string()], |r| Ok((r.get(0)?, r.get(1)?)));
        let rows = rows.unwrap().enumerate().map(|(n, row)| {
            let (at, json): (i64, String) = row.unwrap();
            assert_eq!(at, n as i64, "a gap between the pages");
            let mut page: Value = serde_json::from_str(&json).unwrap();
            // Before the first contact with the server some have none.
            let id = page.as_object_mut().unwrap().remove("id");
            let Some(id) = id.as_ref().and_then(Value::as_str) else {
                return (Uuid::nil(), page);
            };
            assert!(json.starts_with(&format!(r#"{{"id":"{id}""#)));
            (id.parse().unwrap(), page)
        });
        rows.collect()
    }

    fn files(&self, note: Uuid) -> Vec<String> {
        let sql = "SELECT id FROM pdfs WHERE note_id = ?1 ORDER BY id";
        let mut stmt = self.app.prepare_cached(sql).unwrap();
        let files = stmt.query_map([note.to_string()], |r| r.get(0)).unwrap();
        files.collect::<Result<_, _>>().unwrap()
    }

    pub fn ids(&self) -> Vec<Uuid> {
        let mut stmt = self
            .app
            .prepare("SELECT id FROM notes ORDER BY id")
            .unwrap();
        let ids = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        ids.map(|id| id.unwrap().parse().unwrap()).collect()
    }

    /// What FreeInk would show is what the library in memory has.
    pub fn check(&self, id: Uuid, note: Option<&Note>, files: &Files) {
        let sql = "SELECT title, created, modified, json FROM notes WHERE id = ?1";
        let row = self.app.query_row(sql, [id.to_string()], |r| {
            let fields = json!({
                "id": id, "title": r.get::<_, String>(0)?, "created": r.get::<_, i64>(1)?,
                "modified": r.get::<_, i64>(2)?, "pages": [],
            });
            Ok((fields, r.get::<_, String>(3)?))
        });
        let row = row.optional().unwrap();
        assert_eq!(row.is_some(), note.is_some(), "{id}");
        let pages = self.pages(id);
        let ours = files.iter().filter(|((note, _), _)| *note == id);
        let ours: Vec<_> = ours.map(|((_, file), _)| file.clone()).collect();
        assert_eq!(self.files(id), ours);
        let (Some((mut fields, json)), Some(note)) = (row, note) else {
            assert!(pages.is_empty());
            return;
        };
        if let Some(word) = note.manifest["word"].as_str() {
            fields["word"] = json!({"file": word});
        }
        let mut json: Value = serde_json::from_str(&json).unwrap();
        fields["folder"] = note.manifest["folder"].clone();
        let folder = json["folder"].take(); // no field is as good as `null`
        json["folder"] = folder;
        assert_eq!(json, fields);
        assert_eq!(fields["modified"], note.modified);
        assert_eq!(fields["title"], note.manifest["title"]);
        assert!(same(&fields["created"], &note.manifest["created"]));
        let ids: Vec<Uuid> = pages.iter().map(|(page, _)| *page).collect();
        assert_eq!(ids, page_ids(&note.manifest));
        for (page, doc) in pages {
            assert!(same(&doc, &note.pages[&page]));
        }
    }

    /// Without the cloud the library is as it was before.
    pub fn turn_off(&self) {
        turn_off(&self.app).unwrap();
        let sql = "SELECT count(*) FROM sqlite_schema WHERE sql LIKE '%cloud%'";
        let left: i64 = self.app.query_row(sql, [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }
}

fn save_row(conn: &Connection, id: Uuid, note: &Note) {
    let manifest = &note.manifest;
    let (id, title) = (id.to_string(), manifest["title"].as_str().unwrap());
    let created = manifest["created"].as_f64().unwrap() as i64;
    let mut json = json!({"id": id, "title": title, "created": created,
        "modified": note.modified, "pages": []});
    if let Some(word) = manifest["word"].as_str() {
        json["word"] = json!({"file": word});
    }
    if let Some(folder) = manifest.get("folder") {
        json["folder"] = folder.clone();
    }
    let sql = "INSERT INTO notes (id, title, created, modified, json) VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(id) DO UPDATE SET title = excluded.title, modified = excluded.modified,
            json = excluded.json";
    let values = params![id, title, created, note.modified, json.to_string()];
    conn.execute(sql, values).unwrap();
}
