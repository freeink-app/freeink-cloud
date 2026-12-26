//! What is added to `freeink.db` while the cloud is on. All names begin with `cloud_`.
//!
//! The app writes its notes as if nothing of this was there, and so does an older one. Triggers
//! note what changed, in the transaction of the save.
//!
//! A save uses `INSERT OR REPLACE`. SQLite then also replaces in the statements of a trigger,
//! whatever they say themselves, so `INSERT OR IGNORE` there would overwrite. Hence `NOT EXISTS`.

/// The id of a page, from its text. FreeInk writes it first. Reading it with `json_extract` would
/// take long for a full page, and would keep a damaged one from being written at all.
pub fn id_of(json: &str) -> String {
    format!(r#"CASE WHEN substr({json}, 1, 7) = '{{"id":"' THEN substr({json}, 8, 36) END"#)
}

pub fn create() -> String {
    let (id, old, new) = (id_of("json"), id_of("o.json"), id_of("NEW.json"));
    let loud = "NOT EXISTS (SELECT 1 FROM cloud_quiet)";
    let unchanged = |note: &str, part: &str| {
        format!(
            "NOT EXISTS (SELECT 1 FROM cloud_changed c
                 WHERE c.note = {note} AND c.part IN ({part}, '*'))
             AND NOT EXISTS (SELECT 1 FROM cloud_synced c WHERE c.note = {note} AND c.part = {part})"
        )
    };
    let saved = |row: &str, really: &str| {
        format!(
            "INSERT INTO cloud_notes (note) SELECT {row}.id
                WHERE NOT EXISTS (SELECT 1 FROM cloud_notes WHERE note = {row}.id);
             UPDATE cloud_notes SET version = version + 1 WHERE note = {row}.id AND {really};"
        )
    };
    let touched = "INSERT INTO cloud_changed (note, part) SELECT NEW.id, ''
        WHERE NOT EXISTS (SELECT 1 FROM cloud_changed WHERE note = NEW.id AND part = '');";
    format!(
        "CREATE TABLE cloud_state (position TEXT NOT NULL);
         CREATE TABLE cloud_notes (
             note TEXT PRIMARY KEY,
             -- Another one after every save. Below 0, the note waits until somebody writes in it.
             version INTEGER NOT NULL DEFAULT 0,
             record TEXT,
             busy INTEGER NOT NULL DEFAULT 0
         );
         -- The parts that may have changed. The manifest is '', and '*' stands for all pages of a
         -- note that was never sent. `sure` ones count even if they look as before.
         CREATE TABLE cloud_changed (
             note TEXT NOT NULL,
             part TEXT NOT NULL,
             sure INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (note, part)
         ) WITHOUT ROWID;
         -- Parts as both sides last had them, or NULL if they never had the same. A page that is
         -- not here is as in `pages`. Or it was changed: then, too, they never had the same.
         CREATE TABLE cloud_synced (
             note TEXT NOT NULL,
             part TEXT NOT NULL,
             json TEXT,
             read TEXT,
             PRIMARY KEY (note, part)
         );
         CREATE TABLE cloud_files (file TEXT PRIMARY KEY, place TEXT NOT NULL);
         CREATE TABLE cloud_staged (
             file TEXT NOT NULL,
             start INTEGER NOT NULL,
             data BLOB NOT NULL,
             PRIMARY KEY (file, start)
         );
         -- Has a row while the cloud itself writes, which no other connection ever sees.
         CREATE TABLE cloud_quiet (x INTEGER);
         CREATE INDEX cloud_page ON pages (note_id, {id}, n);

         CREATE TRIGGER cloud_replaces BEFORE INSERT ON pages WHEN {loud} BEGIN
             INSERT INTO cloud_synced (note, part, json) SELECT o.note_id, {old}, o.json
                 FROM pages o WHERE o.note_id = NEW.note_id AND o.n = NEW.n
                 AND {old} IS NOT NULL AND {unchanged_old};
         END;
         -- An older FreeInk writes all pages behind a new or deleted one again. When one comes to
         -- a place in front of its old one, that still has the text from before.
         CREATE TRIGGER cloud_writes AFTER INSERT ON pages WHEN {loud} BEGIN
             INSERT INTO cloud_synced (note, part, json) SELECT o.note_id, {old}, o.json
                 FROM pages o WHERE o.note_id = NEW.note_id AND {old} = {new} AND o.n != NEW.n
                 AND {unchanged_old} LIMIT 1;
             INSERT INTO cloud_changed (note, part) SELECT NEW.note_id, {new}
                 WHERE {new} IS NOT NULL AND NOT EXISTS (SELECT 1 FROM cloud_changed
                     WHERE note = NEW.note_id AND part = {new});
         END;
         CREATE TRIGGER cloud_adds AFTER INSERT ON notes WHEN {loud} BEGIN
             {added} {touched}
         END;
         CREATE TRIGGER cloud_saves AFTER UPDATE ON notes WHEN {loud} BEGIN
             {saved} {touched}
         END;
         CREATE TRIGGER cloud_deletes AFTER DELETE ON notes WHEN {loud} BEGIN
             {deleted}
             DELETE FROM cloud_synced WHERE note = OLD.id;
             DELETE FROM cloud_changed WHERE note = OLD.id;
             INSERT INTO cloud_changed (note, part, sure) VALUES (OLD.id, '', 1);
         END;",
        unchanged_old = unchanged("o.note_id", &old),
        added = saved("NEW", "1"),
        // The app also saves notes in which nobody wrote.
        saved = saved("NEW", "(version >= 0 OR NEW.modified != OLD.modified)"),
        deleted = saved("OLD", "1"),
    )
}

pub const DROP: &str = "
    DROP TRIGGER cloud_replaces; DROP TRIGGER cloud_writes; DROP TRIGGER cloud_adds;
    DROP TRIGGER cloud_saves; DROP TRIGGER cloud_deletes; DROP INDEX cloud_page;
    DROP TABLE cloud_state; DROP TABLE cloud_notes; DROP TABLE cloud_changed;
    DROP TABLE cloud_synced; DROP TABLE cloud_files; DROP TABLE cloud_staged;
    DROP TABLE cloud_quiet;";
