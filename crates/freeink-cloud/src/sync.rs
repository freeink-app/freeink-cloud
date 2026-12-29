//! The revisions of notes. The server gives them numbers and never looks inside.

use crate::accounts::Caller;
use crate::upkeep::release;
use crate::{Cloud, DAY, Fault, links, now};
use freeink_sync::wire::*;
use rusqlite::{OptionalExtension, Params, Transaction, params};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Enough for a whole push, so that none is cut in two.
const ANSWER: usize = 2 * MAX_PARTS;
/// The least that a file takes on a disk.
pub const BLOCK: u64 = 4096;
/// What a revision takes in the database, and each of its objects. Measured: 169 and 128.
pub const ROW: u64 = 160;
const RESTORED: &str = "The server was restored from a backup";
const COLUMNS: &str = "note, part, rev, seq, at, device, copy";

fn revisions(
    tx: &Transaction,
    account: i64,
    filter: &str,
    params: impl Params,
) -> Result<Vec<Revision>, Fault> {
    let sql = format!("SELECT {COLUMNS} FROM revisions WHERE {filter}");
    let mut stmt = tx.prepare_cached(&sql)?;
    let rows = stmt.query_map(params, |r| {
        Ok(Revision {
            note: r.get(0)?,
            part: r.get(1)?,
            rev: r.get(2)?,
            seq: r.get(3)?,
            at: r.get(4)?,
            device: r.get(5)?,
            body: Vec::new(),
            copy: r.get(6)?,
        })
    })?;
    let mut all = rows.collect::<Result<Vec<_>, _>>()?;
    let mut body = tx.prepare_cached(
        "SELECT hash FROM revision_objects WHERE account = ?1 AND rev = ?2 AND body ORDER BY n",
    )?;
    for revision in &mut all {
        let hashes = body.query_map(params![account, revision.rev], |r| Ok(Hash(r.get(0)?)))?;
        revision.body = hashes.collect::<Result<_, _>>()?;
    }
    Ok(all)
}

fn position(tx: &Transaction, account: i64) -> Result<(u64, Digest), Fault> {
    let mut stmt = tx.prepare_cached("SELECT seq, digest FROM accounts WHERE id = ?1")?;
    Ok(stmt.query_row([account], |r| Ok((r.get(0)?, Digest(r.get(1)?))))?)
}

fn era(tx: &Transaction) -> Result<Uuid, Fault> {
    let sql = "SELECT value FROM secrets WHERE name = 'era'";
    Ok(tx.prepare_cached(sql)?.query_row([], |r| r.get(0))?)
}

fn check(push: &Push) -> Result<(), Fault> {
    let invalid = |message| Err(Fault::Say(Problem::Invalid, message));
    if push.parts.is_empty() || push.parts.len() > MAX_PARTS {
        return invalid("A push has 1 to 1000 parts");
    }
    let objects = push.parts.iter().map(|p| p.body.len() + p.files.len());
    if objects.sum::<usize>() > MAX_OBJECTS {
        return invalid("A push has at most 20000 objects");
    }
    let revs: BTreeSet<Uuid> = push.parts.iter().map(|p| p.rev).collect();
    let newest = push.parts.iter().filter(|p| !p.copy);
    let parts: BTreeSet<Uuid> = newest.clone().map(|p| p.part).collect();
    if revs.len() != push.parts.len() || parts.len() != newest.count() {
        return invalid("A part or revision is there twice");
    }
    if push
        .parts
        .iter()
        .any(|p| p.body.is_empty() && (p.copy || !p.files.is_empty()))
    {
        return invalid("A deleted part has no objects");
    }
    Ok(())
}

impl Cloud {
    /// The newest revision of every part that changed after `after`.
    pub fn changes(&self, caller: &Caller, after: u64) -> Result<Changes, Fault> {
        self.db.read(|tx| {
            let (seq, digest) = position(tx, caller.account)?;
            if after > seq {
                return Err(Fault::Say(Problem::Ahead, RESTORED));
            }
            let filter = "account = ?1 AND until IS NULL AND seq > ?2 ORDER BY seq LIMIT ?3";
            let ask = params![caller.account, after, ANSWER];
            let mut parts = revisions(tx, caller.account, filter, ask)?;
            let more = parts.len() == ANSWER;
            if let Some(last) = parts.last().filter(|_| more).map(|p| p.seq) {
                parts.retain(|p| p.seq != last); // the rest of this push may be missing
            }
            Ok(Changes {
                era: era(tx)?,
                seq: parts.last().filter(|_| more).map_or(seq, |p| p.seq),
                digest,
                more,
                parts,
            })
        })
    }

    pub fn note(&self, caller: &Caller, note: Uuid) -> Result<Vec<Revision>, Fault> {
        let filter = "account = ?1 AND note = ?2 AND until IS NULL";
        let ask = params![caller.account, note];
        self.some(caller, filter, ask)
    }

    pub fn history(&self, caller: &Caller, note: Uuid, part: Uuid) -> Result<Vec<Revision>, Fault> {
        let filter = "account = ?1 AND note = ?2 AND part = ?3 ORDER BY seq DESC LIMIT 1000";
        self.some(caller, filter, params![caller.account, note, part])
    }

    fn some(
        &self,
        caller: &Caller,
        filter: &str,
        ask: impl Params,
    ) -> Result<Vec<Revision>, Fault> {
        let found = self
            .db
            .read(|tx| revisions(tx, caller.account, filter, ask))?;
        if found.is_empty() {
            return Err(Fault::Say(Problem::NotFound, "There is no such note"));
        }
        Ok(found)
    }

    pub fn unknown_revisions(&self, caller: &Caller, revs: &[Uuid]) -> Result<Vec<Uuid>, Fault> {
        self.db.read(|tx| {
            let sql = "SELECT 1 FROM revisions WHERE account = ?1 AND rev = ?2";
            let mut stmt = tx.prepare_cached(sql)?;
            let mut unknown = Vec::new();
            for rev in revs {
                if !stmt.exists(params![caller.account, rev])? {
                    unknown.push(*rev);
                }
            }
            Ok(unknown)
        })
    }

    /// Returns the objects for `remove_objects`, too: those of the links that ended with the note.
    pub fn push(&self, caller: &Caller, push: &Push) -> Result<(Pushed, Vec<Hash>), Fault> {
        check(push)?;
        let account = caller.account;
        let done = self.db.write(|tx| {
            // The client did not hear the answer and asks again. Some of the revisions may have
            // left the history since, but all of them were here.
            let sql = "SELECT seq, note, part, copy FROM revisions WHERE account = ?1 AND rev = ?2";
            let mut stmt = tx.prepare_cached(sql)?;
            let mut before = Vec::new();
            for part in &push.parts {
                let row = stmt.query_row(params![account, part.rev], |r| {
                    let same = r.get::<_, Uuid>(1)? == push.note
                        && r.get::<_, Uuid>(2)? == part.part
                        && r.get::<_, bool>(3)? == part.copy;
                    Ok((r.get::<_, u64>(0)?, same))
                });
                before.extend(row.optional()?);
            }
            if let Some(&(seq, _)) = before.first() {
                // Whoever has seen that push already sends another one if some parts are new.
                let same = before.len() == push.parts.len() || push.seen < seq;
                if same && before.iter().all(|b| *b == (seq, true)) {
                    return Ok((Pushed { seq }, Vec::new()));
                }
                let message = "A revision was used for something else";
                return Err(Fault::Say(Problem::Invalid, message));
            }

            if push.era != era(tx)? {
                return Err(Fault::Say(Problem::Ahead, RESTORED));
            }
            let (last, mut digest) = position(tx, account)?;
            let sql = "SELECT seq, deleted FROM notes WHERE account = ?1 AND note = ?2";
            let note = tx
                .prepare_cached(sql)?
                .query_row(params![account, push.note], |r| {
                    Ok((r.get::<_, u64>(0)?, r.get::<_, Option<i64>>(1)?))
                });
            let note = note.optional()?;
            if push.seen > last || note.is_some_and(|(seq, _)| seq > push.seen) {
                return Err(Fault::Say(
                    Problem::Conflict,
                    "The note was changed elsewhere",
                ));
            }
            let mut has =
                tx.prepare_cached("SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2")?;
            let mut missing = BTreeSet::new();
            for hash in push
                .parts
                .iter()
                .flat_map(|p| p.body.iter().chain(&p.files))
            {
                if !has.exists(params![account, hash.0])? {
                    missing.insert(*hash);
                }
            }
            if !missing.is_empty() {
                return Err(Fault::Missing(missing.into_iter().collect()));
            }

            // Without this, a client with a fault could fill the disk although it is within its
            // space. But whoever has no space left must be able to delete.
            let rows: usize = push
                .parts
                .iter()
                .map(|p| 1 + p.body.len() + p.files.len())
                .sum();
            let is_there = "SELECT 1 FROM revisions AS r WHERE account = ?1 AND note = ?2
                 AND part = ?3 AND until IS NULL AND EXISTS
                    (SELECT 1 FROM revision_objects WHERE account = ?1 AND rev = r.rev)";
            let mut is_there = tx.prepare_cached(is_there)?;
            let mut makes_room = true;
            for part in &push.parts {
                makes_room &= part.body.is_empty()
                    && is_there.exists(params![account, push.note, part.part])?;
            }
            let bytes = rows as u64 * ROW;
            if !makes_room {
                quota(tx, account, bytes, self.config.quota)?;
            }
            let sql = "UPDATE accounts SET bytes = bytes + ?2 WHERE id = ?1";
            tx.prepare_cached(sql)?.execute(params![account, bytes])?;

            let (seq, at) = (last + 1, now());
            for part in &push.parts {
                let old = "UPDATE revisions SET until = ?4
                     WHERE account = ?1 AND note = ?2 AND part = ?3 AND until IS NULL
                     RETURNING rev";
                if !part.copy {
                    let mut old = tx.prepare_cached(old)?;
                    let old =
                        old.query_row(params![account, push.note, part.part, at], |r| r.get(0));
                    if let Some(old) = old.optional()? {
                        digest.flip(old);
                    }
                    digest.flip(part.rev);
                }
                let until = part.copy.then_some(at);
                tx.prepare_cached(
                    "INSERT INTO revisions (account, rev, note, part, seq, at, until, copy, device)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )?
                .execute(params![
                    account,
                    part.rev,
                    push.note,
                    part.part,
                    seq,
                    at,
                    until,
                    part.copy,
                    caller.device
                ])?;
                let bodies = part.body.iter().map(|h| (h, true));
                let objects = bodies.chain(part.files.iter().map(|h| (h, false)));
                let mut insert =
                    tx.prepare_cached("INSERT INTO revision_objects VALUES (?1, ?2, ?3, ?4, ?5)")?;
                for (n, (hash, body)) in objects.enumerate() {
                    insert.execute(params![account, part.rev, n, hash.0, body])?;
                }
            }
            let sql = "UPDATE accounts SET seq = ?2, digest = ?3 WHERE id = ?1";
            tx.prepare_cached(sql)?
                .execute(params![account, seq, digest.0])?;
            let mut unused = Vec::new();
            let mut newest = push.parts.iter().filter(|p| !p.copy).peekable();
            if newest.peek().is_some() {
                let deleted = match newest.find(|p| p.part == MANIFEST) {
                    Some(manifest) => manifest.body.is_empty().then_some(at),
                    // Pages for a deleted note: its manifest comes next.
                    None => note.and_then(|(_, deleted)| deleted).map(|_| at),
                };
                tx.prepare_cached(
                    "INSERT INTO notes (account, note, seq, deleted) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT DO UPDATE SET seq = ?3, deleted = ?4, purged = 0",
                )?
                .execute(params![account, push.note, seq, deleted])?;
                if deleted.is_some() {
                    let of_links = links::end(tx, account, links::Which::Note(push.note), at)?;
                    unused = release(tx, account, of_links, at)?;
                }
            }
            Ok((Pushed { seq }, unused))
        })?;
        self.news.tell(account);
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        recent.insert((account, push.note), now());
        Ok(done)
    }

    /// Which objects a client still has to upload. Those that nothing needs yet stay for some days.
    /// If one goes with an old revision before the push, that asks for it again.
    pub fn missing_objects(&self, caller: &Caller, hashes: &[Hash]) -> Result<Vec<Hash>, Fault> {
        let now = now();
        let (missing, stale) = self.db.read(|tx| {
            let mut find = tx.prepare_cached(
                "SELECT added < ?3 AND NOT EXISTS
                    (SELECT 1 FROM revision_objects WHERE account = ?1 AND hash = ?2)
                 FROM objects WHERE account = ?1 AND hash = ?2",
            )?;
            let (mut missing, mut stale) = (Vec::new(), Vec::new());
            for hash in hashes {
                let row = find.query_row(params![caller.account, hash.0, now - DAY], |r| {
                    r.get::<_, bool>(0)
                });
                match row.optional()? {
                    None => missing.push(*hash),
                    Some(true) => stale.push(*hash),
                    Some(false) => {}
                }
            }
            Ok((missing, stale))
        })?;
        if !stale.is_empty() {
            self.db.write(|tx| {
                let sql = "UPDATE objects SET added = ?3 WHERE account = ?1 AND hash = ?2";
                let mut touch = tx.prepare_cached(sql)?;
                for hash in stale {
                    touch.execute(params![caller.account, hash.0, now])?;
                }
                Ok(())
            })?;
        }
        Ok(missing)
    }

    /// Whether an account may add an object of this size. One that is there already takes no space.
    pub fn check_quota(&self, caller: &Caller, hash: Hash, size: u64) -> Result<(), Fault> {
        if self.has_object(caller, hash)? {
            return Ok(());
        }
        self.db
            .read(|tx| quota(tx, caller.account, size.max(BLOCK), self.config.quota))
    }

    /// Adds a complete file from `incoming`, whose content was checked.
    pub fn add_object(
        &self,
        caller: &Caller,
        hash: Hash,
        size: u64,
        file: &std::path::Path,
    ) -> Result<(), Fault> {
        let _removing = self.removing.read().unwrap_or_else(|e| e.into_inner());
        self.objects
            .put(&crate::objects::name(caller.account, &hash), file, true)?;
        self.db.write(|tx| {
            let there = "SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2";
            if tx
                .prepare_cached(there)?
                .exists(params![caller.account, hash.0])?
            {
                return Ok(());
            }
            let bytes = size.max(BLOCK);
            quota(tx, caller.account, bytes, self.config.quota)?;
            let sql = "INSERT INTO objects (account, hash, size, added) VALUES (?1, ?2, ?3, ?4)";
            tx.prepare_cached(sql)?
                .execute(params![caller.account, hash.0, size, now()])?;
            let sql = "UPDATE accounts SET bytes = bytes + ?2 WHERE id = ?1";
            tx.prepare_cached(sql)?
                .execute(params![caller.account, bytes])?;
            Ok(())
        })
    }

    pub fn has_object(&self, caller: &Caller, hash: Hash) -> Result<bool, Fault> {
        self.db.read(|tx| {
            let sql = "SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2";
            Ok(tx
                .prepare_cached(sql)?
                .exists(params![caller.account, hash.0])?)
        })
    }
}

pub fn quota(tx: &Transaction, account: i64, more: u64, usual: u64) -> Result<(), Fault> {
    let sql = "SELECT bytes + ?2 > coalesce(quota, ?3) FROM accounts WHERE id = ?1";
    let full = tx
        .prepare_cached(sql)?
        .query_row(params![account, more, usual], |r| r.get(0));
    // The account may have been deleted while the upload went on.
    match full.optional()? {
        Some(false) => Ok(()),
        Some(true) => Err(Fault::Say(
            Problem::QuotaExceeded,
            "The space for your notes is full",
        )),
        None => Err(Fault::Say(Problem::SignIn, "Sign in again")),
    }
}
