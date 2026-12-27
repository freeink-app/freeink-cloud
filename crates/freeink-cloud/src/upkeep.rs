//! What the server does by itself: old revisions, deleted notes and unused objects go.

use crate::accounts::{Caller, SESSION, demand};
use crate::objects::name;
use crate::{Cloud, Fault, now};
use freeink_sync::wire::{Forget, Hash, MANIFEST, MAX_PARTS, Problem};
use rusqlite::{OptionalExtension, Transaction, params};
use std::io;
use uuid::Uuid;

const DAY: i64 = 24 * 60 * 60;
/// Bytes that only this version of a manifest needs. They are of its Word file.
const LARGE: i64 = 1 << 20;
/// Objects that no revision needs. An upload may take days until its push comes.
const UNUSED: i64 = 7 * DAY;

impl Cloud {
    /// Whether a daily job is due. If so, it counts as done from now on.
    pub fn is_due(&self, job: &str, every: i64, now: i64) -> Result<bool, Fault> {
        self.db.write(|tx| {
            let sql = "SELECT at FROM done WHERE name = ?1";
            let last: Option<i64> = tx.query_row(sql, [job], |r| r.get(0)).optional()?;
            if last.is_some_and(|at| (now - every..=now).contains(&at)) {
                return Ok(false);
            }
            tx.execute(
                "INSERT OR REPLACE INTO done VALUES (?1, ?2)",
                params![job, now],
            )?;
            Ok(true)
        })
    }

    /// Everything that is to be done once a day. `now` is in seconds since 1970.
    pub fn upkeep(&self, now: i64) -> Result<(), Fault> {
        self.clear_deleted_accounts()?;
        let accounts: Vec<i64> = self.db.read(|tx| {
            let mut stmt = tx.prepare("SELECT id FROM accounts")?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })?;
        for account in accounts {
            self.thin_out(account, now)?;
            self.purge_deleted_notes(account, now)?;
            self.remove_unused(account, now)?;
        }
        self.db.write(|tx| {
            tx.execute("DELETE FROM sessions WHERE used < ?1", [now - SESSION])?;
            let old = now - self.config.backup_keep - 90 * DAY;
            tx.execute("DELETE FROM removed WHERE at < ?1", [old])?;
            Ok(())
        })?;
        self.remove_strays(now)
    }

    /// Keeps fewer revisions the longer ago they were replaced. What was the newest one until
    /// yesterday stays, however old it is. Of versions that take much space for themselves, one of
    /// each day stays, and for a shorter time, but a deleted note keeps its last one until all of it goes.
    fn thin_out(&self, account: i64, now: i64) -> Result<(), Fault> {
        let keep = self.config.retention;
        self.db.write(|tx| {
            tx.execute(
                "DELETE FROM revisions WHERE account = ?1 AND rev IN (
                    SELECT rev FROM (
                        SELECT rev, note, until, is_large, row_number() OVER (
                            PARTITION BY note, part, copy, CASE WHEN until < ?3 OR is_large
                                THEN -until / 86400 ELSE until / 3600 END
                            ORDER BY seq DESC) AS n
                        FROM (SELECT *, part = ?6 AND ?7 < (
                                SELECT total(size) FROM revision_objects AS o
                                JOIN objects USING (account, hash)
                                WHERE o.account = r.account AND o.rev = r.rev AND NOT EXISTS (
                                    SELECT 1 FROM revision_objects AS x WHERE x.account = o.account
                                        AND x.hash = o.hash AND x.rev <> o.rev)) AS is_large
                            FROM revisions AS r WHERE account = ?1 AND until < ?2)) AS old
                    WHERE n > 1 OR until < ?4 OR is_large AND until < ?5 AND NOT EXISTS (
                        SELECT 1 FROM notes WHERE account = ?1 AND notes.note = old.note
                            AND deleted IS NOT NULL))",
                params![
                    account,
                    now - keep.every,
                    now - keep.hourly,
                    now - keep.daily,
                    now - keep.large,
                    MANIFEST,
                    LARGE,
                ],
            )?;
            Ok(())
        })
    }

    fn purge_deleted_notes(&self, account: i64, now: i64) -> Result<(), Fault> {
        self.db.write(|tx| {
            let mut old = tx.prepare_cached(
                "SELECT note FROM notes WHERE account = ?1 AND deleted < ?2 AND purged = 0",
            )?;
            let old =
                old.query_map([account, now - self.config.retention.deleted], |r| r.get(0))?;
            for note in old.collect::<Result<Vec<Uuid>, _>>()? {
                keep_newest(tx, account, note)?;
            }
            Ok(())
        })
    }

    fn remove_unused(&self, account: i64, now: i64) -> Result<(), Fault> {
        let unused = self.db.write(|tx| take_unused(tx, account, now))?;
        self.remove_objects(account, &unused)
    }

    /// What `upkeep` would do some day, at once. Returns the objects for `remove_objects`.
    pub fn forget(&self, caller: &Caller, ask: &Forget) -> Result<Vec<Hash>, Fault> {
        if ask.notes.len() > MAX_PARTS {
            return Err(Fault::Say(Problem::TooLarge, "Ask for fewer at once"));
        }
        let account = caller.account;
        self.db.write(|tx| {
            demand(tx, caller, &ask.proof)?;
            for note in &ask.notes {
                let mut objects = tx.prepare_cached(
                    "SELECT DISTINCT hash FROM revision_objects WHERE account = ?1 AND rev IN
                        (SELECT rev FROM revisions WHERE account = ?1 AND note = ?2)",
                )?;
                let objects = objects.query_map(params![account, note], |r| r.get(0))?;
                let objects = objects.collect::<Result<Vec<[u8; 32]>, _>>()?;
                keep_newest(tx, account, *note)?;
                for hash in objects {
                    // They have been in use, so no upload is waiting for its push.
                    tx.prepare_cached(
                        "UPDATE objects SET added = 0 WHERE account = ?1 AND hash = ?2
                            AND NOT EXISTS (SELECT 1 FROM revision_objects AS r
                                WHERE r.account = ?1 AND r.hash = ?2)",
                    )?
                    .execute(params![account, hash])?;
                }
            }
            take_unused(tx, account, now())
        })
    }

    pub fn remove_objects(&self, account: i64, unused: &[Hash]) -> Result<(), Fault> {
        unused
            .iter()
            .try_for_each(|hash| self.remove_object(account, hash))
    }

    /// Unless it was added again meanwhile.
    fn remove_object(&self, account: i64, hash: &Hash) -> Result<(), Fault> {
        let _removing = self.removing.write().unwrap_or_else(|e| e.into_inner());
        let there = self.db.read(|tx| {
            let sql = "SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2";
            Ok(tx.prepare_cached(sql)?.exists(params![account, hash.0])?)
        })?;
        if !there {
            self.objects.remove(&name(account, hash))?;
        }
        Ok(())
    }

    /// The objects of accounts that were deleted. Safe to call at any time.
    pub fn clear_deleted_accounts(&self) -> Result<(), Fault> {
        let gone: Vec<i64> = self.db.read(|tx| {
            let mut stmt = tx.prepare("SELECT account FROM removed WHERE hash IS NULL")?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })?;
        for account in gone {
            let mut remove = |name: &str, _| self.objects.remove(name);
            self.objects.list(&account.to_string(), &mut remove)?;
        }
        Ok(())
    }

    /// Objects that the database does not know: the server stopped between two steps.
    fn remove_strays(&self, now: i64) -> Result<(), Fault> {
        let mut strays = Vec::new();
        let accounts: Vec<i64> = self.db.read(|tx| {
            let mut stmt = tx.prepare("SELECT id FROM accounts")?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })?;
        for account in accounts {
            self.objects.list(&account.to_string(), &mut |name, at| {
                let hash = name.rsplit('/').next().and_then(|n| n.parse::<Hash>().ok());
                let known = |hash: &Hash| {
                    let hash = params![account, hash.0];
                    let sql = "SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2";
                    self.db.read(|tx| Ok(tx.prepare_cached(sql)?.exists(hash)?))
                };
                if let Some(hash) = hash.filter(|_| at < now - DAY)
                    && !known(&hash).map_err(|e| io::Error::other(e.to_string()))?
                {
                    strays.push((account, hash));
                }
                Ok(())
            })?;
        }
        for (account, hash) in strays {
            self.remove_object(account, &hash)?;
        }
        Ok(())
    }
}

/// Only the newest revisions of a note stay. If it is deleted, they stay without their content, so
/// that a device that was away learns of it.
fn keep_newest(tx: &Transaction, account: i64, note: Uuid) -> Result<(), Fault> {
    let note = params![account, note];
    tx.prepare_cached(
        "DELETE FROM revisions WHERE account = ?1 AND note = ?2 AND until IS NOT NULL",
    )?
    .execute(note)?;
    let sql = "UPDATE notes SET purged = 1
         WHERE account = ?1 AND note = ?2 AND deleted IS NOT NULL";
    if tx.prepare_cached(sql)?.execute(note)? > 0 {
        tx.prepare_cached(
            "DELETE FROM revision_objects WHERE account = ?1 AND rev IN
                (SELECT rev FROM revisions WHERE account = ?1 AND note = ?2)",
        )?
        .execute(note)?;
    }
    Ok(())
}

/// Forgets objects that no revision needs, and returns them.
fn take_unused(tx: &Transaction, account: i64, now: i64) -> Result<Vec<Hash>, Fault> {
    let mut stmt = tx.prepare_cached(
        "DELETE FROM objects WHERE account = ?1 AND added < ?2 AND NOT EXISTS
            (SELECT 1 FROM revision_objects AS r
             WHERE r.account = objects.account AND r.hash = objects.hash)
         RETURNING hash, size",
    )?;
    let rows = stmt.query_map([account, now - UNUSED], |r| {
        Ok((Hash(r.get(0)?), r.get::<_, i64>(1)?))
    })?;
    let rows = rows.collect::<Result<Vec<_>, _>>()?;
    for (hash, size) in &rows {
        tx.prepare_cached("INSERT INTO removed (account, hash, at) VALUES (?1, ?2, ?3)")?
            .execute(params![account, hash.0, now])?;
        tx.prepare_cached("UPDATE accounts SET bytes = bytes - ?2 WHERE id = ?1")?
            .execute([account, *size])?;
    }
    Ok(rows.into_iter().map(|(hash, _)| hash).collect())
}
