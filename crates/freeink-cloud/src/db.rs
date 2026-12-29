//! The database: everything but the encrypted objects.

use crate::Fault;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

pub const FILE: &str = "freeink-cloud.db";

/// One step for each version of the database. Never change one that was released: add another.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE secrets (name TEXT PRIMARY KEY, value BLOB NOT NULL) WITHOUT ROWID;
    INSERT INTO secrets VALUES ('names', randomblob(32)), ('era', randomblob(16));
    CREATE TABLE done (name TEXT PRIMARY KEY, at INTEGER NOT NULL) WITHOUT ROWID;
    CREATE TABLE accounts (
        id INTEGER PRIMARY KEY AUTOINCREMENT, -- a number is never used twice: it names a folder
        user TEXT NOT NULL UNIQUE,
        created INTEGER NOT NULL,
        kdf TEXT NOT NULL,
        password_auth BLOB NOT NULL,
        password_key TEXT NOT NULL,
        recovery_auth BLOB NOT NULL,
        recovery_key TEXT NOT NULL,
        quota INTEGER,
        bytes INTEGER NOT NULL DEFAULT 0,
        seq INTEGER NOT NULL DEFAULT 0,
        digest BLOB NOT NULL
    );
    CREATE TABLE invites (code BLOB PRIMARY KEY, created INTEGER NOT NULL) WITHOUT ROWID;
    CREATE TABLE sessions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        token BLOB NOT NULL UNIQUE,
        device TEXT NOT NULL,
        created INTEGER NOT NULL,
        used INTEGER NOT NULL
    );
    CREATE INDEX sessions_of ON sessions (account);
    CREATE TABLE notes (
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        note BLOB NOT NULL,
        seq INTEGER NOT NULL,
        deleted INTEGER,                      -- when
        purged INTEGER NOT NULL DEFAULT 0,    -- its content is gone, too
        PRIMARY KEY (account, note)
    ) WITHOUT ROWID;
    CREATE TABLE revisions (
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        rev BLOB NOT NULL,
        note BLOB NOT NULL,
        part BLOB NOT NULL,
        seq INTEGER NOT NULL,
        at INTEGER NOT NULL,
        until INTEGER,                        -- when it was replaced; the newest one has none
        copy INTEGER NOT NULL,
        device TEXT NOT NULL,
        PRIMARY KEY (account, rev)
    ) WITHOUT ROWID;
    CREATE UNIQUE INDEX newest ON revisions (account, note, part) WHERE until IS NULL;
    CREATE INDEX feed ON revisions (account, seq) WHERE until IS NULL;
    CREATE INDEX history ON revisions (account, note, part, seq);
    CREATE TABLE objects (
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        hash BLOB NOT NULL,
        size INTEGER NOT NULL,
        added INTEGER NOT NULL,               -- or asked for
        PRIMARY KEY (account, hash)
    ) WITHOUT ROWID;
    CREATE INDEX objects_added ON objects (added);
    CREATE TABLE revision_objects (
        account INTEGER NOT NULL,
        rev BLOB NOT NULL,
        n INTEGER NOT NULL,
        hash BLOB NOT NULL,
        body INTEGER NOT NULL,
        PRIMARY KEY (account, rev, n),
        FOREIGN KEY (account, rev) REFERENCES revisions ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE INDEX object_uses ON revision_objects (account, hash);
    -- What backups still have to delete. No hash means all objects of the account.
    CREATE TABLE removed (account INTEGER NOT NULL, hash BLOB, at INTEGER NOT NULL);
    CREATE INDEX removed_at ON removed (at);
",
    "
    CREATE TABLE links (
        link BLOB PRIMARY KEY,
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        note BLOB NOT NULL,
        at INTEGER NOT NULL,
        until INTEGER NOT NULL                -- 0 if somebody ended it
    ) WITHOUT ROWID;
    CREATE INDEX links_of ON links (account);
    CREATE INDEX links_until ON links (until);
    CREATE TABLE link_objects (
        link BLOB NOT NULL REFERENCES links ON DELETE CASCADE,
        n INTEGER NOT NULL,
        account INTEGER NOT NULL,
        part BLOB NOT NULL,
        rev BLOB NOT NULL,
        hash BLOB NOT NULL,
        body INTEGER NOT NULL,
        PRIMARY KEY (link, n)
    ) WITHOUT ROWID;
    CREATE INDEX link_uses ON link_objects (account, hash);
",
];

/// shortcut: one connection for everything. A push takes it for about 5 ms, most of that for the
/// disk. Add connections for reading when `changes` gets slower than 20 ms under load.
pub struct Db(Mutex<Connection>);

impl Db {
    pub fn open(data: &Path) -> Result<Self, Fault> {
        std::fs::create_dir_all(data)?;
        let path = data.join(FILE);
        let mut conn = Connection::open(&path)?;
        prepare(&conn)?;
        migrate(&mut conn, &path, MIGRATIONS)?;
        Ok(Self(Mutex::new(conn)))
    }

    /// All of `work` or nothing.
    pub fn write<T>(
        &self,
        work: impl FnOnce(&Transaction) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        // A panic took its transaction back, so the connection is as good as before.
        let mut conn = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let done = work(&tx)?;
        tx.commit()?;
        Ok(done)
    }

    pub fn accounts(&self) -> Result<Vec<i64>, Fault> {
        self.read(|tx| {
            let mut stmt = tx.prepare("SELECT id FROM accounts")?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })
    }

    /// Whether a job was done in the last seconds. If the clock was wrong and it was in the future,
    /// it was not.
    pub fn was_done(&self, job: &str, seconds: i64, now: i64) -> Result<bool, Fault> {
        let sql = "SELECT 1 FROM done WHERE name = ?1 AND at BETWEEN ?2 AND ?3";
        let ask = params![job, now - seconds, now];
        self.read(|tx| Ok(tx.prepare_cached(sql)?.exists(ask)?))
    }

    /// When it was done last.
    pub fn done_at(&self, job: &str) -> Result<Option<i64>, Fault> {
        let sql = "SELECT at FROM done WHERE name = ?1";
        self.read(|tx| Ok(tx.query_row(sql, [job], |r| r.get(0)).optional()?))
    }

    pub fn set_done(&self, job: &str, at: i64) -> Result<(), Fault> {
        let sql = "INSERT OR REPLACE INTO done VALUES (?1, ?2)";
        self.write(|tx| Ok(tx.execute(sql, params![job, at]).map(drop)?))
    }

    /// Sees one state of the database, whatever other programs write.
    pub fn read<T>(&self, work: impl FnOnce(&Transaction) -> Result<T, Fault>) -> Result<T, Fault> {
        let mut conn = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        work(&conn.transaction()?)
    }
}

fn prepare(conn: &Connection) -> Result<(), Fault> {
    // The commands of the administrator open the database, too.
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // What a client was told to be saved must survive a power cut. macOS needs the second one.
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "fullfsync", true)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// For a copy that stays where it is: there the older version can still read it.
pub fn upgrade(conn: &mut Connection) -> Result<(), Fault> {
    let version = version(conn, MIGRATIONS)?;
    go_on(conn, version, MIGRATIONS)
}

fn version(conn: &Connection, steps: &[&str]) -> Result<usize, Fault> {
    let version = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > steps.len() {
        let why = "the database is from a newer version of this program";
        return Err(Fault::Broken(why.into()));
    }
    Ok(version)
}

fn migrate(conn: &mut Connection, path: &Path, steps: &[&str]) -> Result<(), Fault> {
    let version = version(conn, steps)?;
    if version > 0 && version < steps.len() {
        let copy = before_migration(path, version);
        if !copy.exists() {
            copy_to(conn, &copy)?;
        }
    }
    go_on(conn, version, steps)
}

fn go_on(conn: &mut Connection, version: usize, steps: &[&str]) -> Result<(), Fault> {
    for (n, step) in steps.iter().enumerate().skip(version) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(step)?;
        tx.pragma_update(None, "user_version", n + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// To go back to the version of the program before.
fn before_migration(path: &Path, version: usize) -> PathBuf {
    path.with_file_name(format!("before-migration-{version}.db"))
}

/// Writes a complete copy while the database is in use.
pub fn copy_to(conn: &Connection, to: &Path) -> Result<(), Fault> {
    let unfinished = to.with_extension("tmp");
    let _ = std::fs::remove_file(&unfinished);
    conn.execute("VACUUM INTO ?1", [unfinished.to_string_lossy()])?;
    let copy = Connection::open(&unfinished)?;
    begin_era(&copy)?;
    drop(copy);
    let file = std::fs::File::options().write(true).open(&unfinished)?;
    file.sync_all()?;
    std::fs::rename(&unfinished, to)?;
    Ok(())
}

/// A copy lacks what comes after it, and clients must notice that. They may also have seen higher
/// numbers. If those were used twice, a client could take an unknown revision for one that it has.
/// So a copy goes on far above, by the time.
pub fn begin_era(conn: &Connection) -> Result<(), Fault> {
    let sql = "INSERT OR REPLACE INTO secrets VALUES ('era', randomblob(16))";
    conn.execute(sql, [])?;
    // A link that somebody ended since must not come back. The copy from before the first links has
    // no such tables.
    let sql = "SELECT 1 FROM sqlite_schema WHERE name = 'links'";
    if conn.prepare(sql)?.exists([])? {
        conn.execute_batch(
            "CREATE TEMP TABLE gone AS SELECT account, hash FROM link_objects
                EXCEPT SELECT account, hash FROM revision_objects;
             DELETE FROM objects WHERE (account, hash) IN gone;
             INSERT INTO removed SELECT account, hash, unixepoch() FROM gone;
             DROP TABLE gone;
             DELETE FROM link_objects;
             DELETE FROM links;",
        )?;
    }
    // Stays below 2^53, the limit of numbers in JavaScript, until the year 2242.
    let least = crate::now() << 20;
    conn.execute("UPDATE accounts SET seq = max(seq + 1, ?1)", [least])?;
    Ok(())
}

/// For a second look at the database, which leaves the server alone.
pub fn open_to_read(path: &Path) -> Result<Connection, Fault> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(conn)
}

/// Reads all of it. The objects are not in it, and are looked at one by one.
pub fn demand_whole(conn: &Connection) -> Result<(), Fault> {
    let answer: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if answer != "ok" {
        return Err(Fault::Broken(format!("the database is damaged: {answer}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migration_keeps_a_copy_and_a_newer_database_is_refused() {
        let dir = std::env::temp_dir().join(format!("freeink-db-{}", uuid::Uuid::new_v4()));
        drop(Db::open(&dir).unwrap());
        let path = dir.join(FILE);
        let mut conn = Connection::open(&path).unwrap();
        conn.execute("INSERT INTO done VALUES ('old', 1)", [])
            .unwrap();

        let mut steps = MIGRATIONS.to_vec();
        steps.push("DELETE FROM done; CREATE TABLE new (id INTEGER)");
        migrate(&mut conn, &path, &steps).unwrap();
        let count = |conn: &Connection| {
            let sql = "SELECT count(*) FROM done";
            conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!(count(&conn), 0);
        let copy = open_to_read(&before_migration(&path, MIGRATIONS.len())).unwrap();
        assert_eq!(count(&copy), 1);

        // A step that fails changes nothing, and the next start tries again.
        steps.push("CREATE TABLE half (id INTEGER); SELECT nonsense");
        assert!(migrate(&mut conn, &path, &steps).is_err());
        let half = conn.prepare("SELECT * FROM half");
        assert!(half.is_err());
        drop(half);
        drop(conn);
        let refused = Db::open(&dir).err().unwrap().to_string();
        assert!(refused.contains("newer"), "{refused}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
