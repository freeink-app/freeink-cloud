//! What the server does by itself: old revisions, deleted notes and unused objects go.

use crate::accounts::{Caller, SESSION, demand};
use crate::objects::name;
use crate::sync::{BLOCK, ROW};
use crate::{Cloud, Fault, backup, now, repair};
use freeink_sync::wire::{Forget, Hash, MANIFEST, MAX_PARTS, Problem};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::BTreeSet;
use std::io;
use std::time::Instant;
use uuid::Uuid;

const DAY: i64 = 24 * 60 * 60;
/// So long every revision stays, and its objects. A device that is slow may still fetch them.
const ALL: i64 = 60 * 60;
/// Bytes that only this version of a manifest needs. They are of its Word file.
const LARGE: i64 = 1 << 20;
/// Objects that no revision needs. An upload may take days until its push comes.
const UNUSED: i64 = 7 * DAY;
/// How many revisions or objects go at once. More would hold up the requests.
const STEP: usize = 500;

impl Cloud {
    /// What is due of the daily jobs and backups.
    pub fn take_care(&self, now: i64) -> Result<(), Fault> {
        if self.is_clock_strange(now)? {
            return Ok(());
        }
        if self.is_due("upkeep", DAY, now)? {
            self.upkeep(now)?;
            // Every object once a week. S3 looks after its objects itself.
            if !self.config.objects.starts_with("s3://") {
                repair::check(&self.config, Some(now / DAY % 7))?;
            }
        } else if self.is_due("thin", 10 * 60, now)? {
            self.thin_recent(now)?;
        }
        let Some(place) = &self.config.backup_to else {
            return Ok(());
        };
        // One that fails is tried again soon, also if the server ended meanwhile.
        if self.db.was_done("backup", self.config.backup_every, now)?
            || !self.is_due("backup try", 60 * 60, now)?
        {
            return Ok(());
        }
        let done = backup::backup(&self.config, place)?;
        tracing::info!(name = done.name, new = done.new, "backup");
        if done.bad > 0 {
            let why = "objects are missing or damaged. `freeink-cloud check` names them";
            tracing::error!(bad = done.bad, why, "the backup is not complete");
        }
        Ok(())
    }

    /// With a clock that is years ahead, all of the history would be too old. If time makes a jump,
    /// nothing is removed for a day, so that somebody can set the clock right.
    fn is_clock_strange(&self, now: i64) -> Result<bool, Fault> {
        let sql = "SELECT max(at) FROM done WHERE name IN ('upkeep', 'thin')";
        let last: Option<i64> = self
            .db
            .read(|tx| Ok(tx.query_row(sql, [], |r| r.get(0))?))?;
        if last.is_some_and(|at| at < now - 30 * DAY) {
            tracing::warn!("the clock made a jump, or the server was off for a month");
            self.db.set_done("thin", now)?;
            self.db.set_done("strange clock", now)?;
        }
        self.db.was_done("strange clock", DAY, now)
    }

    /// Whether a job is due. If so, it counts as done from now on.
    fn is_due(&self, job: &str, every: i64, now: i64) -> Result<bool, Fault> {
        let is_due = !self.db.was_done(job, every, now)?;
        if is_due {
            self.db.set_done(job, now)?;
        }
        Ok(is_due)
    }

    /// Everything that is to be done once a day. `now` is in seconds since 1970.
    /// It goes on in small steps, and leaves half of the time to the requests.
    pub fn upkeep(&self, now: i64) -> Result<(), Fault> {
        self.clear_deleted_accounts()?;
        let accounts: Vec<i64> = self.db.read(|tx| {
            let mut stmt = tx.prepare("SELECT id FROM accounts")?;
            let ids = stmt.query_map([], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })?;
        for account in accounts {
            let notes: Vec<Uuid> = self.db.read(|tx| {
                let mut stmt = tx.prepare("SELECT note FROM notes WHERE account = ?1")?;
                let ids = stmt.query_map([account], |r| r.get(0))?;
                Ok(ids.collect::<Result<_, _>>()?)
            })?;
            for note in notes {
                self.thin_out(account, note, now)?;
            }
            self.purge_deleted_notes(account, now)?;
            self.remove_unused(account, now)?;
            gently(|| self.db.write(|tx| count_bytes(tx, account)))?;
        }
        self.db.write(|tx| {
            tx.execute("DELETE FROM sessions WHERE used < ?1", [now - SESSION])?;
            let old = now - self.config.backup_keep - 90 * DAY;
            tx.execute("DELETE FROM removed WHERE at < ?1", [old])?;
            Ok(())
        })?;
        self.remove_strays(now)
    }

    /// The same for notes that were written in the last hours, some minutes later already. If the
    /// server ends, `upkeep` does it.
    pub fn thin_recent(&self, now: i64) -> Result<(), Fault> {
        let recent = || self.recent.lock().unwrap_or_else(|e| e.into_inner());
        let notes: Vec<_> = recent().keys().copied().collect();
        for (account, note) in notes {
            self.thin_out(account, note, now)?;
        }
        recent().retain(|_, at| *at > now - 2 * ALL);
        Ok(())
    }

    /// Keeps fewer revisions the longer ago they were replaced. What was the newest one until
    /// yesterday stays, however old it is. So does what was there when something was deleted or two
    /// devices were in conflict. Of versions that take much space for themselves, one of each day
    /// stays, and for a shorter time, but a deleted note keeps its last one until all of it goes.
    fn thin_out(&self, account: i64, note: Uuid, now: i64) -> Result<(), Fault> {
        let keep = self.config.retention;
        // What was replaced so long ago does not change any more, so a push may come between.
        let find = |tx: &Transaction| {
            let mut old = tx.prepare_cached(
                "WITH events AS MATERIALIZED (
                    SELECT seq, max(at) AS at FROM revisions AS e WHERE account = ?1 AND note = ?2
                        AND (copy OR NOT EXISTS (SELECT 1 FROM revision_objects AS o
                            WHERE o.account = e.account AND o.rev = e.rev))
                    GROUP BY seq),
                old AS (
                    SELECT *, part = ?8 AND ?9 < (
                            SELECT total(size) FROM revision_objects AS o
                            JOIN objects USING (account, hash)
                            WHERE o.account = r.account AND o.rev = r.rev AND NOT EXISTS (
                                SELECT 1 FROM revision_objects AS x WHERE x.account = o.account
                                    AND x.hash = o.hash AND x.rev <> o.rev)) AS is_large,
                        seq IN (SELECT seq FROM events) OR EXISTS (SELECT 1 FROM events
                            WHERE events.seq > r.seq AND events.at <= r.until) AS is_special
                    FROM revisions AS r WHERE account = ?1 AND note = ?2 AND until < ?3)
                SELECT rev FROM (
                    SELECT *, row_number() OVER (
                        PARTITION BY part, copy, CASE WHEN until >= ?4 THEN until / 300
                            WHEN until < ?5 OR is_large THEN -until / 86400 ELSE until / 3600 END
                        ORDER BY seq DESC) AS n
                    FROM old)
                WHERE n > 1 AND NOT is_special OR until < ?6 OR is_large AND until < ?7
                    AND NOT EXISTS (SELECT 1 FROM notes
                        WHERE account = ?1 AND note = ?2 AND deleted IS NOT NULL)",
            )?;
            let ask = params![
                account,
                note,
                now - ALL.min(keep.every),
                now - keep.every,
                now - keep.hourly,
                now - keep.daily,
                now - keep.large,
                MANIFEST,
                LARGE,
            ];
            let old = old.query_map(ask, |r| r.get(0))?;
            Ok(old.collect::<Result<Vec<Uuid>, _>>()?)
        };
        let old = gently(|| self.db.read(find))?;
        for some in old.chunks(STEP) {
            gently(|| self.remove_revisions(account, some, now))?;
        }
        Ok(())
    }

    fn remove_revisions(&self, account: i64, old: &[Uuid], now: i64) -> Result<(), Fault> {
        let unused = self.db.write(|tx| {
            let mut objects = BTreeSet::new();
            for rev in old {
                let rev = params![account, rev];
                let sql = "SELECT hash FROM revision_objects WHERE account = ?1 AND rev = ?2";
                let mut of_it = tx.prepare_cached(sql)?;
                for hash in of_it.query_map(rev, |r| r.get(0))? {
                    objects.insert(Hash(hash?));
                }
                tx.prepare_cached("DELETE FROM revisions WHERE account = ?1 AND rev = ?2")?
                    .execute(rev)?;
            }
            release(tx, account, objects, now)
        })?;
        self.remove_objects(account, &unused)
    }

    fn purge_deleted_notes(&self, account: i64, now: i64) -> Result<(), Fault> {
        let sql =
            "SELECT note FROM notes WHERE account = ?1 AND deleted < ?2 AND purged = 0 LIMIT 1";
        let ask = [account, now - self.config.retention.deleted];
        let purge = |tx: &Transaction| {
            let note = tx.prepare_cached(sql)?.query_row(ask, |r| r.get(0));
            let note = note.optional()?;
            note.map(|note| keep_newest(tx, account, note)).transpose()
        };
        while gently(|| self.db.write(purge))?.is_some() {}
        Ok(())
    }

    fn remove_unused(&self, account: i64, now: i64) -> Result<(), Fault> {
        let find = |tx: &Transaction| {
            let mut old = tx.prepare_cached(
                "SELECT hash FROM objects WHERE account = ?1 AND added < ?2 AND NOT EXISTS
                    (SELECT 1 FROM revision_objects AS r
                     WHERE r.account = objects.account AND r.hash = objects.hash)",
            )?;
            let old = old.query_map([account, now - UNUSED], |r| Ok(Hash(r.get(0)?)))?;
            Ok(old.collect::<Result<Vec<_>, _>>()?)
        };
        for some in gently(|| self.db.read(find))?.chunks(STEP) {
            gently(|| {
                let some = some.iter().copied();
                let unused = self.db.write(|tx| release(tx, account, some, now))?;
                self.remove_objects(account, &unused)
            })?;
        }
        Ok(())
    }

    /// What `upkeep` would do some day, at once. Returns the objects for `remove_objects`.
    pub fn forget(&self, caller: &Caller, ask: &Forget) -> Result<Vec<Hash>, Fault> {
        if ask.notes.len() > MAX_PARTS {
            return Err(Fault::Say(Problem::TooLarge, "Ask for fewer at once"));
        }
        let account = caller.account;
        self.db.write(|tx| {
            demand(tx, caller, &ask.proof)?;
            let mut all = BTreeSet::new();
            for note in &ask.notes {
                let mut objects = tx.prepare_cached(
                    "SELECT DISTINCT hash FROM revision_objects WHERE account = ?1 AND rev IN
                        (SELECT rev FROM revisions WHERE account = ?1 AND note = ?2)",
                )?;
                for hash in objects.query_map(params![account, note], |r| r.get(0))? {
                    all.insert(Hash(hash?));
                }
                keep_newest(tx, account, *note)?;
            }
            let unused = release(tx, account, all, now())?;
            count_bytes(tx, account)?;
            Ok(unused)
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

/// Does one step, and then lets others use the database for as long.
fn gently<T>(step: impl FnOnce() -> T) -> T {
    let begin = Instant::now();
    let done = step();
    std::thread::sleep(begin.elapsed());
    done
}

/// What an account takes. A push adds to it, but the revisions that go are only counted here.
pub fn count_bytes(tx: &Transaction, account: i64) -> Result<(), Fault> {
    let sql = "UPDATE accounts SET bytes =
            (SELECT coalesce(sum(max(size, ?2)), 0) FROM objects WHERE account = ?1)
            + ?3 * (SELECT count(*) FROM revisions WHERE account = ?1)
            + ?3 * (SELECT count(*) FROM revision_objects WHERE account = ?1)
         WHERE id = ?1";
    tx.execute(sql, params![account, BLOCK, ROW])?;
    Ok(())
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

/// Forgets those of these objects that no revision needs, and returns them. If a push that is on its
/// way needs one, its client is asked to send it again.
fn release(
    tx: &Transaction,
    account: i64,
    objects: impl IntoIterator<Item = Hash>,
    now: i64,
) -> Result<Vec<Hash>, Fault> {
    let mut unused = Vec::new();
    for hash in objects {
        let mut delete = tx.prepare_cached(
            "DELETE FROM objects WHERE account = ?1 AND hash = ?2 AND NOT EXISTS
                (SELECT 1 FROM revision_objects WHERE account = ?1 AND hash = ?2)
             RETURNING size",
        )?;
        let size = delete.query_row(params![account, hash.0], |r| r.get::<_, i64>(0));
        let Some(size) = size.optional()? else {
            continue;
        };
        tx.prepare_cached("INSERT INTO removed (account, hash, at) VALUES (?1, ?2, ?3)")?
            .execute(params![account, hash.0, now])?;
        tx.prepare_cached("UPDATE accounts SET bytes = max(0, bytes - ?2) WHERE id = ?1")?
            .execute([account, size.max(BLOCK as i64)])?;
        unused.push(hash);
    }
    Ok(unused)
}
