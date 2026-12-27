//! One step of the client, written at once or not at all.

use crate::{
    Notebook, Outcome, id_of, is_marked, mark, name, page_text, pages_of, position, read_page,
    text_of, version,
};
use freeink_sync::Error;
use freeink_sync::client::{Change, Position};
use freeink_sync::content::Common;
use freeink_sync::merge::same;
use freeink_sync::wire::{Digest, MANIFEST};
use rusqlite::{Connection, OptionalExtension, blob::ZeroBlob, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use uuid::Uuid;

pub(crate) fn set_position(conn: &Connection, position: Position) -> Outcome<()> {
    conn.execute("DELETE FROM cloud_state", [])?;
    let json = serde_json::to_string(&position)?;
    conn.execute("INSERT INTO cloud_state (position) VALUES (?1)", [json])?;
    Ok(())
}

impl Notebook {
    pub(crate) fn write(
        &self,
        id: Uuid,
        expected: Option<Option<u64>>,
        change: Change,
    ) -> Outcome<bool> {
        let writes = change.keep_copy || change.delete || !change.local.is_empty();
        let release = writes.then(|| (self.gate)(id, Some(&change))).transpose()?;
        let done = self.change(|conn| {
            let note = &id.to_string();
            let now = version(conn, note)?.map(|(version, _)| version);
            if expected.is_some_and(|expected| expected != now) {
                return Ok(false);
            }
            if change.keep_copy {
                copy(conn, note, &self.other_version)?;
            }
            // Before anything is written over it.
            let written = change.local.iter().map(|(part, _)| part);
            for page in written.chain(&change.mark).filter(|p| **p != MANIFEST) {
                keep_common(conn, note, *page)?;
            }
            if change.delete {
                for sql in [
                    "DELETE FROM pdfs WHERE note_id = ?1",
                    "DELETE FROM pages WHERE note_id = ?1",
                    "DELETE FROM notes WHERE id = ?1",
                    "DELETE FROM cloud_changed WHERE note = ?1",
                    "DELETE FROM cloud_synced WHERE note = ?1",
                ] {
                    conn.execute(sql, [note])?;
                }
            }
            for file in &change.files {
                unstage(conn, note, file)?;
            }
            let sql = "INSERT INTO cloud_notes (note) VALUES (?1) ON CONFLICT DO NOTHING";
            conn.execute(sql, [note])?;
            if !change.local.is_empty() {
                write_note(conn, note, &change.local, change.modified)?;
                let sql = "UPDATE cloud_notes SET version = max(version, 0) + 1 WHERE note = ?1";
                conn.execute(sql, [note])?;
            }
            for part in &change.mark {
                mark(conn, note, *part, true)?;
            }
            for part in &change.unmark {
                let sql = "DELETE FROM cloud_changed WHERE note = ?1 AND part = ?2";
                if conn.execute(sql, [note, &name(*part)])? > 0 {
                    // It is only on its way.
                    never_common(conn, note, *part)?;
                }
            }
            for (part, common) in &change.synced {
                set_common(conn, note, *part, common.as_ref())?;
            }
            let busy = change.record.as_ref().is_some_and(|r| r.has_work());
            let record = change.record.as_ref().map(serde_json::to_string);
            let sql = "UPDATE cloud_notes SET record = ?2, busy = ?3 WHERE note = ?1";
            conn.execute(sql, params![note, record.transpose()?, busy])?;
            if change.digest != Digest::default() {
                let mut position = position(conn)?;
                position.digest.flip(change.digest.0);
                set_position(conn, position)?;
            }
            Ok(true)
        });
        if let Some(release) = release {
            release(matches!(done, Ok(true)));
        }
        done
    }
}

/// A page that did not change is its own common version, until it is marked or written.
fn keep_common(conn: &Connection, note: &str, page: Uuid) -> Outcome<()> {
    let sql = format!(
        "INSERT INTO cloud_synced (note, part, json) SELECT note_id, ?2, json FROM pages
         WHERE note_id = ?1 AND {} = ?2
            AND NOT EXISTS (SELECT 1 FROM cloud_changed WHERE note = ?1 AND part IN (?2, '*'))
            AND NOT EXISTS (SELECT 1 FROM cloud_synced WHERE note = ?1 AND part = ?2)",
        id_of("json")
    );
    conn.prepare_cached(&sql)?
        .execute([note, &page.to_string()])?;
    Ok(())
}

/// Without this, a page that is not marked would be its own common version.
fn never_common(conn: &Connection, note: &str, page: Uuid) -> Outcome<()> {
    let sql = format!(
        "INSERT INTO cloud_synced (note, part) SELECT note_id, ?2 FROM pages
         WHERE note_id = ?1 AND {} = ?2
            AND NOT EXISTS (SELECT 1 FROM cloud_synced WHERE note = ?1 AND part = ?2)",
        id_of("json")
    );
    conn.prepare_cached(&sql)?
        .execute([note, &page.to_string()])?;
    Ok(())
}

fn set_common(
    conn: &Connection,
    note: &str,
    part: Uuid,
    common: Option<&Common<String>>,
) -> Outcome<()> {
    conn.prepare_cached("DELETE FROM cloud_synced WHERE note = ?1 AND part = ?2")?
        .execute([note, &name(part)])?;
    let Some(common) = common else {
        return never_common(conn, note, part);
    };
    if part != MANIFEST && common.read.is_none() && !is_marked(conn, note, &name(part))? {
        let here = page_text(conn, note, part)?;
        let here = here.map(|text| read_page(&text)).transpose()?;
        let there = serde_json::from_str(&common.doc)?;
        if here.is_some_and(|here| same(&here, &there)) {
            return Ok(()); // no need to have it twice
        }
    }
    let json = match part {
        MANIFEST => common.doc.clone(),
        page => text_of(page, &common.doc)?,
    };
    let sql = "INSERT INTO cloud_synced (note, part, json, read) VALUES (?1, ?2, ?3, ?4)";
    conn.prepare_cached(sql)?
        .execute(params![note, name(part), json, common.read])?;
    Ok(())
}

/// Makes a second note of this one, which is sent like a new one.
fn copy(conn: &Connection, note: &str, other_version: &str) -> Outcome<()> {
    let new = Uuid::new_v4().to_string();
    let title = "SELECT title FROM notes WHERE id = ?1";
    let title: String = conn.query_row(title, [note], |r| r.get(0))?;
    let title = format!("{title} ({other_version})");
    conn.execute(
        "INSERT INTO notes (id, title, created, modified, json)
         SELECT ?2, ?3, created, modified, json_set(json, '$.id', ?2, '$.title', ?3)
         FROM notes WHERE id = ?1",
        [note, &new, &title],
    )?;
    for sql in [
        "INSERT INTO pages (note_id, n, json) SELECT ?2, n, json FROM pages WHERE note_id = ?1",
        "INSERT INTO pdfs (note_id, id, data) SELECT ?2, id, data FROM pdfs WHERE note_id = ?1",
    ] {
        conn.execute(sql, [note, &new])?;
    }
    conn.execute(
        "INSERT INTO cloud_notes (note, version) VALUES (?1, 1)",
        [&new],
    )?;
    let pages = pages_of(conn, &new)?.into_iter().flatten();
    pages
        .chain([MANIFEST])
        .try_for_each(|part| mark(conn, &new, part, true))
}

/// Puts a downloaded file together, without having all of it in the memory.
fn unstage(conn: &Connection, note: &str, file: &str) -> Outcome<()> {
    let sql = "SELECT coalesce(sum(length(data)), 0) FROM cloud_staged WHERE file = ?1";
    let size: i64 = conn.query_row(sql, [file], |r| r.get(0))?;
    let sql = "INSERT OR REPLACE INTO pdfs (note_id, id, data) VALUES (?1, ?2, ?3)";
    conn.execute(sql, params![note, file, ZeroBlob(size as u64)])?;
    let mut to = conn.blob_open("main", "pdfs", "data", conn.last_insert_rowid(), false)?;
    let mut stmt = conn.prepare("SELECT data FROM cloud_staged WHERE file = ?1 ORDER BY start")?;
    let mut pieces = stmt.query([file])?;
    while let Some(piece) = pieces.next()? {
        to.write_all(&piece.get::<_, Vec<u8>>(0)?)?;
    }
    drop((to, pieces));
    conn.execute("DELETE FROM cloud_staged WHERE file = ?1", [file])?;
    Ok(())
}

/// The manifest, and the pages that are new or changed. Pages that it does not name go away.
fn write_note(
    conn: &Connection,
    note: &str,
    parts: &[(Uuid, String)],
    modified: i64,
) -> Outcome<()> {
    let find = parts.iter().find(|(part, _)| *part == MANIFEST);
    let (_, manifest) = find.ok_or(Error::Damaged("a change without a manifest"))?;
    let manifest: Value = serde_json::from_str(manifest)?;
    let mut new: HashMap<Uuid, &String> = parts.iter().map(|(part, doc)| (*part, doc)).collect();
    new.remove(&MANIFEST);

    let row = "SELECT json FROM notes WHERE id = ?1";
    let row: Option<String> = conn.query_row(row, [note], |r| r.get(0)).optional()?;
    let mut json: Value = match row {
        Some(json) => serde_json::from_str(&json)?,
        None => json!({"id": note, "pages": []}),
    };
    let title = manifest["title"].as_str().unwrap_or_default();
    let created = manifest["created"].as_f64().unwrap_or_default() as i64;
    let old_word = json["word"]["file"].as_str().map(String::from);
    let word = manifest["word"].as_str();
    json["title"] = title.into();
    json["created"] = created.into();
    json["modified"] = modified.into();
    json["folder"] = manifest.get("folder").cloned().unwrap_or_default();
    if word != old_word.as_deref() {
        // The files of pages that are gone stay until the app saves the note again.
        let sql = "DELETE FROM pdfs WHERE note_id = ?1 AND id = ?2";
        conn.execute(sql, params![note, old_word])?;
        match word {
            Some(file) => json["word"] = json!({"file": file}),
            None => _ = json.as_object_mut().map(|json| json.remove("word")),
        }
    }
    conn.execute(
        "INSERT INTO notes (id, title, created, modified, json) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (id) DO UPDATE SET title = excluded.title, created = excluded.created,
            modified = excluded.modified, json = excluded.json",
        params![note, title, created, modified, json.to_string()],
    )?;

    let here: Option<Vec<Uuid>> = pages_of(conn, note)?.into_iter().collect();
    let here = here.ok_or(Error::Damaged("a page without an id"))?;
    let mut rows: HashMap<Uuid, i64> = HashMap::new();
    let ids = manifest["pages"].as_array().into_iter().flatten();
    let order: Option<Vec<Uuid>> = ids.map(|id| id.as_str()?.parse().ok()).collect();
    let order = order.ok_or(Error::Damaged("the order of pages"))?;
    if order.iter().collect::<HashSet<_>>().len() != order.len() {
        return Err(Error::Damaged("the order of pages").into());
    }
    // Pages that move step aside first: no two rows may have one number, not even for a moment.
    let aside = "UPDATE pages SET n = -1 - n WHERE note_id = ?1 AND n = ?2";
    for (n, page) in here.iter().enumerate() {
        let n = n as i64;
        let stays = order.get(n as usize) == Some(page);
        if !stays {
            conn.prepare_cached(aside)?.execute(params![note, n])?;
        }
        rows.insert(*page, if stays { n } else { -1 - n });
    }
    for (n, page) in order.iter().enumerate() {
        let (n, row) = (n as i64, rows.get(page));
        match (new.remove(page), row) {
            (Some(doc), Some(row)) => {
                let sql = "UPDATE pages SET n = ?3, json = ?4 WHERE note_id = ?1 AND n = ?2";
                let mut stmt = conn.prepare_cached(sql)?;
                stmt.execute(params![note, row, n, text_of(*page, doc)?])?;
            }
            (Some(doc), None) => {
                let sql = "INSERT INTO pages (note_id, n, json) VALUES (?1, ?2, ?3)";
                let mut stmt = conn.prepare_cached(sql)?;
                stmt.execute(params![note, n, text_of(*page, doc)?])?;
            }
            (None, Some(row)) if *row != n => {
                let sql = "UPDATE pages SET n = ?3 WHERE note_id = ?1 AND n = ?2";
                conn.prepare_cached(sql)?.execute(params![note, row, n])?;
            }
            (None, Some(_)) => {}
            (None, None) => return Err(Error::Damaged("a page is missing").into()),
        }
    }
    conn.execute("DELETE FROM pages WHERE note_id = ?1 AND n < 0", [note])?;
    Ok(())
}
