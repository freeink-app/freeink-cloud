//! The notes of the FreeInk app, `freeink.db`, as a `Library` for `freeink-sync`.
//!
//! The app and this use connections of their own. SQLite keeps them apart, and what is still in the
//! memory of the app is the business of the `Gate`.

mod apply;
mod schema;

use freeink_sync::Error;
use freeink_sync::client::{Change, Library, LocalNote, Position, Record};
use freeink_sync::content::{Common, give_ids, page_ids};
use freeink_sync::crypto::Key;
use freeink_sync::files::FileRef;
use freeink_sync::merge::same;
use freeink_sync::wire::MANIFEST;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use schema::id_of;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::io::{Read, Seek, SeekFrom};
use uuid::Uuid;

/// Called before a note is written, with what will be written, or `None` if pages and items get ids.
/// If the note is open in the app, it waits until the app has saved it, and the app must not touch
/// it until the answer is called or dropped.
pub type Gate = Box<dyn Fn(Uuid, Option<&Change>) -> Result<Release, Error> + Send>;

/// `true` says that the note was written: what the app has in memory is old.
pub type Release = Box<dyn FnOnce(bool)>;

pub struct Notebook {
    conn: Connection,
    key: Key,
    gate: Gate,
    /// What to put behind the title of a second version, in the language of the user.
    pub other_version: String,
    /// Notes whose changes are not sent yet.
    pub later: HashSet<Uuid>,
}

/// `Error` is of another crate, so `?` needs a step between it and the errors of SQLite and JSON.
struct Fault(Error);

type Outcome<T> = Result<T, Fault>;

impl From<rusqlite::Error> for Fault {
    fn from(error: rusqlite::Error) -> Self {
        Self(Error::Library(error.to_string()))
    }
}

impl From<serde_json::Error> for Fault {
    fn from(_: serde_json::Error) -> Self {
        Self(Error::Damaged("a page or note in the library"))
    }
}

impl From<std::io::Error> for Fault {
    fn from(error: std::io::Error) -> Self {
        Self(Error::Library(error.to_string()))
    }
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        fault.0
    }
}

/// How a part is called in the tables.
fn name(part: Uuid) -> String {
    match part {
        MANIFEST => String::new(),
        page => page.to_string(),
    }
}

fn part(name: &str) -> Option<Uuid> {
    match name {
        "" => Some(MANIFEST),
        // Written in another way, it would be another id for SQLite.
        id => (id.parse().ok()).filter(|part: &Uuid| *part != MANIFEST && part.to_string() == id),
    }
}

pub fn is_on(conn: &Connection) -> rusqlite::Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'cloud_state')";
    conn.query_row(sql, [], |r| r.get(0))
}

/// Begins to note what changes. Everything has to be sent, but the notes to `leave_out` only after
/// somebody wrote in them.
pub fn turn_on(conn: &Connection, leave_out: &[Uuid]) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    tx.execute_batch(&schema::create())?;
    tx.execute_batch(
        "INSERT INTO cloud_notes (note) SELECT id FROM notes;
         INSERT INTO cloud_changed (note, part, sure) SELECT id, '', 1 FROM notes;
         INSERT INTO cloud_changed (note, part) SELECT id, '*' FROM notes;",
    )?;
    for note in leave_out {
        let sql = "UPDATE cloud_notes SET version = -1 WHERE note = ?1";
        tx.execute(sql, [note.to_string()])?;
    }
    tx.commit()
}

/// Gives notes the folders that came while a program without folders was in use, and marks those
/// that have one of which the cloud does not know. An app that knows folders calls this at every
/// start before it reads the notes, or its next save would take them out again.
pub fn catch_up(conn: &Connection) -> rusqlite::Result<()> {
    if !is_on(conn)? {
        return Ok(());
    }
    if conn.query_row(schema::IS_OLD, [], |r| r.get(0))? {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        tx.execute_batch(&schema::upgrade())?;
        tx.commit()?;
    }
    // A damaged note must not stop the others.
    let kind = "CASE WHEN json_valid(notes.json)
        THEN coalesce(json_type(notes.json, '$.folder'), 'missing') END";
    let sql = format!(
        "UPDATE notes SET json = json_set(notes.json, '$.folder', c.json ->> '$.folder')
         FROM cloud_synced c WHERE c.note = notes.id AND c.part = ''
            AND json_type(c.json, '$.folder') = 'text' AND {kind} = 'missing'"
    );
    conn.execute(&sql, [])?;
    // The trigger of a save marks them.
    let sql = format!(
        "UPDATE notes SET json = notes.json FROM cloud_synced c
         WHERE c.note = notes.id AND c.part = '' AND CASE {kind} WHEN 'text'
            THEN c.json ->> '$.folder' IS NOT notes.json ->> '$.folder' END"
    );
    conn.execute(&sql, []).map(drop)
}

/// Forgets everything about the cloud. The notes stay as they are.
pub fn turn_off(conn: &Connection) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    tx.execute_batch(schema::DROP)?;
    tx.commit()
}

/// The ids of the pages in their order. `None` for a page without a good one.
fn pages_of(conn: &Connection, note: &str) -> Outcome<Vec<Option<Uuid>>> {
    // Without the index SQLite would read every page as a whole.
    let sql = format!(
        "SELECT {} FROM pages INDEXED BY cloud_page WHERE note_id = ?1 ORDER BY n",
        id_of("json")
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let ids = stmt.query_map([note], |r| r.get::<_, Option<String>>(0))?;
    let ids = ids.map(|id| Ok(id?.as_deref().and_then(part)));
    ids.collect()
}

fn page_text(conn: &Connection, note: &str, page: Uuid) -> Outcome<Option<String>> {
    let sql = format!(
        "SELECT json FROM pages WHERE note_id = ?1 AND {} = ?2",
        id_of("json")
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    Ok(stmt
        .query_row([note, &page.to_string()], |r| r.get(0))
        .optional()?)
}

/// The text of a page as the app writes it: `id_of` needs the id in front.
fn text_of(page: Uuid, text: &str) -> Outcome<String> {
    Ok(match text.strip_prefix('{') {
        Some("}") => format!(r#"{{"id":"{page}"}}"#),
        Some(fields) => format!(r#"{{"id":"{page}",{fields}"#),
        None => return Err(Error::Damaged("a page").into()),
    })
}

/// A page without its id.
fn read_page(text: &str) -> Outcome<Value> {
    let mut page: Value = serde_json::from_str(text)?;
    page.as_object_mut().map(|page| page.remove("id"));
    Ok(page)
}

fn position(conn: &Connection) -> Outcome<Position> {
    let sql = "SELECT position FROM cloud_state";
    let position: Option<String> = conn.query_row(sql, [], |r| r.get(0)).optional()?;
    let position = position
        .map(|json| serde_json::from_str(&json))
        .transpose()?;
    Ok(position.unwrap_or_default())
}

fn is_marked(conn: &Connection, note: &str, part: &str) -> Outcome<bool> {
    let sql = "SELECT 1 FROM cloud_changed WHERE note = ?1 AND part = ?2";
    Ok(conn.prepare_cached(sql)?.exists([note, part])?)
}

fn mark(conn: &Connection, note: &str, part: Uuid, sure: bool) -> Outcome<()> {
    let sql = "INSERT INTO cloud_changed (note, part, sure) VALUES (?1, ?2, ?3)
        ON CONFLICT DO UPDATE SET sure = max(sure, excluded.sure)";
    conn.prepare_cached(sql)?
        .execute(params![note, name(part), sure])?;
    Ok(())
}

fn record(conn: &Connection, note: &str) -> Outcome<Option<Record>> {
    let sql = "SELECT record FROM cloud_notes WHERE note = ?1";
    let mut stmt = conn.prepare_cached(sql)?;
    let record: Option<Option<String>> = stmt.query_row([note], |r| r.get(0)).optional()?;
    Ok(record
        .flatten()
        .map(|json| serde_json::from_str(&json))
        .transpose()?)
}

/// The number of the last save and its time, if the note is there.
fn version(conn: &Connection, note: &str) -> Outcome<Option<(u64, i64)>> {
    let sql = "SELECT c.version, n.modified FROM notes n JOIN cloud_notes c ON c.note = n.id
        WHERE n.id = ?1";
    let mut stmt = conn.prepare_cached(sql)?;
    let row = stmt.query_row([note], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)));
    Ok(row
        .optional()?
        .map(|(version, modified)| (version as u64, modified)))
}

impl Notebook {
    /// After `turn_on`. `key` is that of the account.
    pub fn new(conn: Connection, key: Key, gate: Gate) -> Self {
        Self {
            conn,
            key,
            gate,
            other_version: "other version".into(),
            later: HashSet::new(),
        }
    }

    /// One transaction, which the triggers do not notice.
    fn change<T>(&self, work: impl FnOnce(&Connection) -> Outcome<T>) -> Outcome<T> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO cloud_quiet VALUES (1)", [])?;
        let done = work(&tx)?;
        tx.execute("DELETE FROM cloud_quiet", [])?;
        tx.commit()?;
        Ok(done)
    }

    fn mend(&self, note: &str, first: bool) -> Outcome<()> {
        let id = note.parse();
        let release = (self.gate)(id.map_err(|_| Error::Damaged("the id of a note"))?, None)?;
        let done = self.complete_ids(note, first);
        // An error may have come after the first pages.
        release(*done.as_ref().unwrap_or(&true));
        done.map(drop)
    }

    /// Gives an id to every page that has none, or that of a page before it. The first time, items
    /// get ids, too, and all pages count as changed. Returns whether it wrote into the note.
    fn complete_ids(&self, note: &str, first: bool) -> Outcome<bool> {
        let mut written = first && self.change(|conn| move_pages_out(conn, note))?;
        // One after the other: all pages of a full note would take gigabytes as JSON.
        let page = |n: usize| -> Outcome<(String, Value)> {
            let sql = "SELECT json FROM pages WHERE note_id = ?1 AND n = ?2";
            let mut stmt = self.conn.prepare_cached(sql)?;
            let text: String = stmt.query_row(params![note, n as i64], |r| r.get(0))?;
            let page = read_page(&text)?;
            Ok((text, page))
        };
        let mut taken = HashSet::new();
        let pages = pages_of(&self.conn, note)?.into_iter();
        let pages: Vec<_> = pages.map(|id| id.filter(|id| taken.insert(*id))).collect();
        let mut new = Vec::new();
        if first && pages.contains(&None) {
            let mut damaged = Ok(());
            let read = |n| page(n).map_err(|e| damaged = Err(e)).ok();
            let pages = (0..pages.len()).map_while(read).map(|(_, page)| page);
            new = page_ids(pages, &self.key);
            damaged?;
        }
        for (n, old) in pages.into_iter().enumerate() {
            if !first && old.is_some() {
                continue;
            }
            let (text, mut doc) = page(n)?;
            let before = doc.clone();
            give_ids(&mut doc);
            if old.is_some() && doc == before {
                continue;
            }
            let id = old
                .or_else(|| new.get(n).copied().filter(|id| taken.insert(*id)))
                .unwrap_or_else(Uuid::new_v4);
            // One transaction for each, or a save of the app would have to wait for all of them.
            self.change(|conn| {
                let sql = "UPDATE pages SET json = ?3
                    WHERE note_id = ?1 AND n = ?2 AND json = ?4";
                let mut stmt = conn.prepare_cached(sql)?;
                if stmt.execute(params![
                    note,
                    n as i64,
                    text_of(id, &doc.to_string())?,
                    text
                ])? == 0
                {
                    return Err(Error::Library("The note was saved".into()).into());
                }
                mark(conn, note, id, false)
            })?;
            written = true;
        }
        if first {
            // Until here `*` is there, so this would begin again.
            self.change(|conn| {
                for page in pages_of(conn, note)?.into_iter().flatten() {
                    mark(conn, note, page, false)?;
                }
                let sql = "DELETE FROM cloud_changed WHERE note = ?1 AND part = '*'";
                conn.execute(sql, [note])?;
                Ok(())
            })?;
        }
        Ok(written)
    }

    fn manifest(&self, note: &str) -> Outcome<Option<Value>> {
        let sql = "SELECT title, created, json FROM notes WHERE id = ?1";
        let mut stmt = self.conn.prepare_cached(sql)?;
        let row = stmt.query_row([note], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        });
        let Some((title, created, json)) = row.optional()? else {
            return Ok(None);
        };
        let pages: Option<Vec<Uuid>> = pages_of(&self.conn, note)?.into_iter().collect();
        let pages = pages.filter(|pages| !pages.is_empty());
        let pages = pages.ok_or(Error::Damaged("a note without readable pages"))?;
        let row: Value = serde_json::from_str(&json)?;
        let mut manifest = json!({
            "title": title, "created": created, "word": row["word"]["file"], "pages": pages,
        });
        let sent = self.common(note, MANIFEST)?;
        let sent = sent.and_then(|both| both.doc.get("folder").cloned());
        // Without the field, a program saved the note that knows no folders: see `catch_up`. The
        // others write `null`, which counts only against something that was sent.
        let folder = match row.get("folder") {
            Some(folder) if folder.is_string() => Some(folder.clone()),
            Some(_) => sent.map(|_| Value::Null),
            None => sent,
        };
        if let Some(folder) = folder {
            manifest["folder"] = folder;
        }
        Ok(Some(manifest))
    }

    fn common(&self, note: &str, part: Uuid) -> Outcome<Option<Common>> {
        let sql = "SELECT json, read FROM cloud_synced WHERE note = ?1 AND part = ?2";
        let mut stmt = self.conn.prepare_cached(sql)?;
        let row = stmt.query_row([note, &name(part)], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
            ))
        });
        if let Some((json, read)) = row.optional()? {
            let Some(json) = json else { return Ok(None) };
            let read = read.map(|read| serde_json::from_str(&read)).transpose()?;
            let doc = read_page(&json)?;
            return Ok(Some(Common { doc, read }));
        }
        if part == MANIFEST || is_marked(&self.conn, note, &name(part))? {
            return Ok(None);
        }
        let text = page_text(&self.conn, note, part)?;
        let doc = text.map(|text| read_page(&text)).transpose()?;
        Ok(doc.map(|doc| Common { doc, read: None }))
    }

    /// Parts that were saved as they were before did not change.
    fn drop_marks(&self, note: &str) -> Outcome<()> {
        let id = id_of("p.json");
        let sql = format!(
            "DELETE FROM cloud_changed WHERE note = ?1 AND NOT sure AND (
                (part NOT IN ('', '*') AND NOT EXISTS (
                    SELECT 1 FROM pages p WHERE p.note_id = cloud_changed.note
                        AND {id} = cloud_changed.part))
                OR EXISTS (
                    SELECT 1 FROM cloud_synced s JOIN pages p ON p.note_id = s.note AND {id} = s.part
                    WHERE s.note = cloud_changed.note AND s.part = cloud_changed.part
                        AND s.read IS NULL AND s.json = p.json))"
        );
        self.conn.prepare_cached(&sql)?.execute([note])?;
        // Every save marks the manifest.
        let version = version(&self.conn, note)?.map(|(version, _)| version as i64);
        if let (Ok(Some(now)), Some(before)) = (self.manifest(note), self.common(note, MANIFEST)?) {
            let mut fields = now.as_object().into_iter().flatten();
            let is_same = |old: Option<&Value>, new| old.is_some_and(|old| same(old, new));
            if fields.all(|(key, new)| is_same(before.doc.get(key), new)) {
                let sql = "DELETE FROM cloud_changed WHERE note = ?1 AND part = '' AND NOT sure
                    AND ?2 = (SELECT version FROM cloud_notes WHERE note = ?1)";
                let mut stmt = self.conn.prepare_cached(sql)?;
                stmt.execute(params![note, version])?;
            }
        }
        Ok(())
    }

    fn read_local(&self, note: &str) -> Outcome<Option<LocalNote>> {
        if version(&self.conn, note)?.is_none() {
            return Ok(None);
        }
        let first = is_marked(&self.conn, note, "*")?;
        let mut seen = HashSet::new();
        let mut pages = pages_of(&self.conn, note)?.into_iter();
        if first || !pages.all(|page| page.is_some_and(|page| seen.insert(page))) {
            match self.mend(note, first) {
                // Its manifest cannot be read then, which tells the client.
                Err(Fault(Error::Damaged(_))) => {}
                done => done?,
            }
        }
        let busy = "SELECT busy FROM cloud_notes WHERE note = ?1";
        // While a page is on its way, one that is as before it is changed again.
        if self.query(busy, [note])? != Some(true) {
            self.drop_marks(note)?;
        }
        let Some((version, modified)) = version(&self.conn, note)? else {
            return Ok(None);
        };
        let here: HashSet<_> = pages_of(&self.conn, note)?.into_iter().flatten().collect();
        let sql = "SELECT part, sure FROM cloud_changed WHERE note = ?1";
        let mut stmt = self.conn.prepare_cached(sql)?;
        let marked = stmt.query_map([note], |r| {
            Ok((part(&r.get::<_, String>(0)?), r.get::<_, bool>(1)?))
        })?;
        let mut changed = BTreeSet::new();
        for row in marked {
            let (id, sure) = row?;
            if let Some(id) = id.filter(|id| sure || *id == MANIFEST || here.contains(id)) {
                changed.insert(id);
            }
        }
        Ok(Some(LocalNote {
            version,
            modified,
            changed,
        }))
    }

    fn all_waiting(&self) -> Outcome<Vec<Uuid>> {
        let sql =
            "SELECT DISTINCT c.note, n.busy OR NOT EXISTS (SELECT 1 FROM notes WHERE id = c.note)
            FROM cloud_changed c JOIN cloud_notes n ON n.note = c.note WHERE n.version >= 0
            UNION SELECT note, 1 FROM cloud_notes WHERE busy";
        let mut stmt = self.conn.prepare(sql)?;
        let notes = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))?;
        let mut waiting = BTreeSet::new();
        for (note, sure) in notes.collect::<Result<Vec<_>, _>>()? {
            // shortcut: a note with an id of another kind is not sent, when somebody has one
            let Some(id) = part(&note) else { continue };
            if !sure && self.later.contains(&id) {
                continue;
            }
            let local = if sure { None } else { self.read_local(&note)? };
            if sure || local.is_some_and(|local| !local.changed.is_empty()) {
                waiting.insert(id);
            }
        }
        Ok(waiting.into_iter().collect())
    }

    fn piece(&self, note: &str, file: &str, from: u64, len: usize) -> Outcome<Vec<u8>> {
        let sql = "SELECT rowid FROM pdfs WHERE note_id = ?1 AND id = ?2";
        let row = self.conn.query_row(sql, [note, file], |r| r.get(0));
        let row: i64 = row.optional()?.ok_or(Error::Damaged("a file is missing"))?;
        // Only this piece comes into the memory.
        let mut blob = self.conn.blob_open("main", "pdfs", "data", row, true)?;
        blob.seek(SeekFrom::Start(from))?;
        let mut piece = Vec::new();
        blob.take(len as u64).read_to_end(&mut piece)?;
        Ok(piece)
    }

    fn query<T: rusqlite::types::FromSql>(
        &self,
        sql: &str,
        values: impl rusqlite::Params,
    ) -> Outcome<Option<T>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        Ok(stmt.query_row(values, |r| r.get(0)).optional()?)
    }
}

/// Up to FreeInk 1.2 the pages were inside the note. The next save of the app would do the same.
fn move_pages_out(conn: &Connection, note: &str) -> Outcome<bool> {
    if !pages_of(conn, note)?.is_empty() {
        return Ok(false);
    }
    let sql = "SELECT json FROM notes WHERE id = ?1";
    let text: String = conn.query_row(sql, [note], |r| r.get(0))?;
    let mut all: Value = serde_json::from_str(&text)?;
    let Some(pages) = all.get_mut("pages").map(Value::take) else {
        return Ok(false);
    };
    all["pages"] = json!([]);
    let sql = "INSERT INTO pages (note_id, n, json) VALUES (?1, ?2, ?3)";
    for (n, page) in pages.as_array().into_iter().flatten().enumerate() {
        conn.execute(sql, params![note, n as i64, page.to_string()])?;
    }
    let sql = "UPDATE notes SET json = ?2 WHERE id = ?1";
    conn.execute(sql, params![note, all.to_string()])?;
    Ok(true)
}

impl Library for Notebook {
    fn position(&self) -> Result<Position, Error> {
        Ok(position(&self.conn)?)
    }

    fn set_position(&mut self, position: Position) -> Result<(), Error> {
        Ok(self.change(|conn| apply::set_position(conn, position))?)
    }

    fn recorded(&self) -> Result<Vec<Uuid>, Error> {
        let read = || -> Outcome<Vec<Uuid>> {
            let sql = "SELECT note FROM cloud_notes WHERE record IS NOT NULL ORDER BY note";
            let mut stmt = self.conn.prepare_cached(sql)?;
            let notes = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let notes = notes.map(|note| Ok(part(&note?)));
            Ok(notes
                .collect::<Outcome<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect())
        };
        Ok(read()?)
    }

    fn revisit(&self, program: &str) -> Result<Vec<Uuid>, Error> {
        let read = || -> Outcome<Vec<Uuid>> {
            let sql = "SELECT note FROM cloud_notes
                WHERE (record ->> '$.stuck' IS NOT NULL
                    OR record ->> '$.partly_read_by' IS NOT NULL)
                AND (record ->> '$.partly_read_by' != ?1 OR record ->> '$.stuck' != ?1)
                ORDER BY note";
            let mut stmt = self.conn.prepare_cached(sql)?;
            let notes = stmt.query_map([program], |r| r.get::<_, String>(0))?;
            let notes = notes.map(|note| Ok(part(&note?)));
            Ok(notes
                .collect::<Outcome<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect())
        };
        Ok(read()?)
    }

    fn waiting(&self) -> Result<Vec<Uuid>, Error> {
        Ok(self.all_waiting()?)
    }

    fn record(&self, note: Uuid) -> Result<Record, Error> {
        Ok(record(&self.conn, &note.to_string())?.unwrap_or_default())
    }

    fn local(&self, note: Uuid) -> Result<Option<LocalNote>, Error> {
        Ok(self.read_local(&note.to_string())?)
    }

    fn doc(&self, note: Uuid, part: Uuid) -> Result<Option<Value>, Error> {
        let note = note.to_string();
        if part == MANIFEST {
            return Ok(self.manifest(&note)?);
        }
        let text = page_text(&self.conn, &note, part)?;
        Ok(text.map(|text| read_page(&text)).transpose()?)
    }

    fn synced(&self, note: Uuid, part: Uuid) -> Result<Option<Common>, Error> {
        Ok(self.common(&note.to_string(), part)?)
    }

    fn file_size(&self, note: Uuid, file: &str) -> Result<Option<u64>, Error> {
        let sql = "SELECT length(data) FROM pdfs WHERE note_id = ?1 AND id = ?2";
        let size: Option<i64> = self.query(sql, [&note.to_string(), file])?;
        Ok(size.map(|size| size as u64))
    }

    fn read_file(&self, note: Uuid, file: &str, from: u64, len: usize) -> Result<Vec<u8>, Error> {
        Ok(self.piece(&note.to_string(), file, from, len)?)
    }

    fn file_ref(&self, file: &str) -> Result<Option<FileRef>, Error> {
        let sql = "SELECT place FROM cloud_files WHERE file = ?1";
        let place: Option<String> = self.query(sql, [file])?;
        let place = place.map(|place| serde_json::from_str(&place));
        Ok(place.transpose().map_err(Fault::from)?)
    }

    fn set_file_ref(&mut self, file: &str, to: Option<&FileRef>) -> Result<(), Error> {
        Ok(self.change(|conn| {
            conn.execute("DELETE FROM cloud_files WHERE file = ?1", [file])?;
            if let Some(to) = to {
                let sql = "INSERT INTO cloud_files (file, place) VALUES (?1, ?2)";
                conn.execute(sql, [file, &serde_json::to_string(to)?])?;
            }
            Ok(())
        })?)
    }

    fn staged(&self, file: &str) -> Result<u64, Error> {
        let sql = "SELECT coalesce(sum(length(data)), 0) FROM cloud_staged WHERE file = ?1";
        let size: Option<i64> = self.query(sql, [file])?;
        Ok(size.unwrap_or(0) as u64)
    }

    fn stage(&mut self, file: &str, from: u64, bytes: &[u8]) -> Result<(), Error> {
        let sql = "INSERT OR REPLACE INTO cloud_staged (file, start, data) VALUES (?1, ?2, ?3)";
        let done = self.conn.execute(sql, params![file, from as i64, bytes]);
        done.map_err(Fault::from)?;
        Ok(())
    }

    fn apply(
        &mut self,
        note: Uuid,
        version: Option<Option<u64>>,
        change: Change,
    ) -> Result<bool, Error> {
        Ok(self.write(note, version, change)?)
    }
}
