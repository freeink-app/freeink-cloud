//! Copies of everything at a second place, and the way back.
//!
//! A backup is a folder or bucket with `objects/…` and `db/<time>.db`. The database is written last,
//! so one that is there is complete.

use crate::config::{Config, Retention};
use crate::db::{self, Db};
use crate::objects::{Store, name};
use crate::repair::{each, side_by_side};
use crate::upkeep::{ALL, count_bytes, forget_revisions, old_revisions};
use crate::{DAY, Fault, now};
use freeink_sync::wire::{Digest, Hash, MAX_OBJECT};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use uuid::Uuid;

/// Objects from so long before the last backup are copied again, if they are missing.
const OVERLAP: i64 = 60 * 60;
/// When the last backup was written that lacks nothing.
pub const COMPLETE: &str = "backup complete";
/// Whether a part of the objects has some that are bad, and not in the backup either.
pub const DAMAGED: &str = "damaged ";

/// The databases of a backup and their times, oldest first.
pub(crate) fn copies(place: &Store) -> Result<Vec<(i64, String)>, Fault> {
    let mut copies = Vec::new();
    place.list("db", &mut |name, _| {
        let time = name.strip_prefix("db/").and_then(|n| n.strip_suffix(".db"));
        copies.extend(time.and_then(|t| Some((t.parse().ok()?, name.to_string()))));
        Ok(())
    })?;
    copies.sort();
    Ok(copies)
}

pub(crate) fn in_backup(account: i64, hash: &Hash) -> String {
    format!("objects/{}", name(account, hash))
}

/// Writes a file completely, and to the disk.
pub(crate) fn save(mut from: impl io::Read, to: &Path) -> io::Result<()> {
    let mut file = File::create(to)?;
    io::copy(&mut from, &mut file)?;
    file.sync_all()
}

/// An object as it was sent. `None` if it is missing or damaged.
pub(crate) fn read(store: &Store, name: &str, hash: &Hash) -> io::Result<Option<Vec<u8>>> {
    let Some(object) = store.get(name)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    object.take(MAX_OBJECT as u64 + 1).read_to_end(&mut bytes)?;
    Ok((Hash::of(&bytes) == *hash).then_some(bytes))
}

/// The same for work that goes on with the other objects: a bad place on the disk is one that is
/// damaged. The network of S3 is bad for all of them, and not for long.
pub(crate) fn find(store: &Store, name: &str, hash: &Hash) -> io::Result<Option<Vec<u8>>> {
    match read(store, name, hash) {
        Err(_) if matches!(store, Store::Folder(_)) => Ok(None),
        found => found,
    }
}

/// What a backup has written.
pub struct Written {
    pub name: String,
    /// The number of objects that were not there before.
    pub new: u64,
    /// Objects that are missing or damaged on the server, so the backup does not have them.
    pub bad: u64,
}

/// Backs up a server that may be running.
pub fn backup(config: &Config, to: &str) -> Result<Written, Fault> {
    let place = Store::open_backup(to)?;
    let before = copies(&place)?;
    let mut time = now();
    while before.iter().any(|(written, _)| *written == time) {
        time += 1;
    }
    // The server uses the same database, and may write to it meanwhile.
    let db = Db::open(&config.data)?;
    // When this server wrote there last, and up to when everything is gone that had to go.
    let [here, tidy] = ["last", "tidy"].map(|what| format!("{what} {to}"));
    let since = match before.last() {
        None => 0,
        Some((written, newest)) => {
            let last = db.done_at(&here)?;
            if last != Some(*written) {
                demand_own(config, &db, &place, newest)?;
            }
            // The clock may have been wrong for one of them.
            last.unwrap_or(*written).min(*written).min(time) - OVERLAP
        }
    };

    let copy = config.new_file()?;
    let write = || -> Result<Written, Fault> {
        db::copy_to(&db::open_to_read(&config.data.join(db::FILE))?, &copy)?;
        let conn = Connection::open(&copy)?;
        leave_out(&conn, &config.retention, time)?;
        let (new, bad) = copy_objects(config, &conn, &db, to, &place, since)?;
        // No one needs a way into an account from a backup but its user.
        conn.execute("DELETE FROM sessions", [])?;
        conn.execute("DELETE FROM invites", [])?;
        conn.execute("DELETE FROM secrets WHERE name = 'admin'", [])?;
        conn.execute_batch("PRAGMA journal_mode = DELETE; VACUUM")?;
        drop(conn);
        let name = format!("db/{time}.db");
        File::options().write(true).open(&copy)?.sync_all()?;
        place.put(&name, &copy, true)?;
        Ok(Written { name, new, bad })
    };
    let done = write();
    let _ = fs::remove_file(&copy);
    let done = done?;
    db.set_done(&here, time)?;
    // One to another place, by hand, does not count.
    if config.backup_to.as_deref().is_none_or(|usual| usual == to) {
        db.set_done("backup", time)?;
        if done.bad == 0 {
            db.set_done(COMPLETE, time)?;
        }
    }
    // The key for the backup may not be allowed to delete, and that is good.
    let tidied = db.done_at(&tidy)?.unwrap_or(0);
    let tidied = match remove_old(config, &place, before, time, tidied) {
        Ok(until) => until,
        Err(e) => {
            tracing::warn!(why = %e, "old backups could not be removed");
            tidied
        }
    };
    db.set_done(&tidy, tidied)?;
    Ok(done)
}

/// A new server with the settings of one that is gone would put an empty copy on top of the good
/// ones, and remove those after some weeks.
fn demand_own(config: &Config, db: &Db, place: &Store, newest: &str) -> Result<(), Fault> {
    let copy = place
        .get(newest)?
        .ok_or_else(|| Fault::Broken("the backup is gone".into()))?;
    let file = config.new_file()?;
    // A server keeps this one for all of its life, also when it comes back from a backup.
    let name = |conn: &Connection| -> Result<Vec<u8>, Fault> {
        let sql = "SELECT value FROM secrets WHERE name = 'names'";
        Ok(conn.query_row(sql, [], |r| r.get(0))?)
    };
    let theirs = save(copy, &file)
        .map_err(Fault::from)
        .and_then(|()| db::open_to_read(&file))
        .and_then(|conn| name(&conn));
    let _ = fs::remove_file(&file);
    if theirs? != db.read(|tx| name(tx))? {
        return Err(Fault::Broken(
            "this place has the backup of another server. Bring that one back with `restore`, or \
             choose another place"
                .into(),
        ));
    }
    Ok(())
}

/// A page has a revision for every few seconds that somebody writes on it. The server keeps them
/// for an hour, but in a backup they would stay for weeks.
fn leave_out(conn: &Connection, keep: &Retention, now: i64) -> Result<(), Fault> {
    conn.pragma_update(None, "foreign_keys", true)?;
    let tx = conn.unchecked_transaction()?;
    let notes: Vec<(i64, Uuid)> = {
        let sql = "SELECT DISTINCT account, note FROM revisions WHERE until > ?1";
        let mut notes = tx.prepare(sql)?;
        let notes = notes.query_map([now - 2 * ALL], |r| Ok((r.get(0)?, r.get(1)?)))?;
        notes.collect::<Result<_, _>>()?
    };
    for (account, note) in notes {
        let old = old_revisions(&tx, account, note, keep, now, now)?;
        forget_revisions(&tx, account, &old, now)?;
    }
    Ok(tx.commit()?)
}

/// Returns how many were new, and how many are missing or damaged. Those are tried again the next
/// time: perhaps somebody has brought them back.
fn copy_objects(
    config: &Config,
    conn: &Connection,
    db: &Db,
    to: &str,
    place: &Store,
    since: i64,
) -> Result<(u64, u64), Fault> {
    let objects = Store::open(&config.objects)?;
    let (mut new, mut bad) = (0, 0);
    let skipped = skipped(to);
    db.write(|tx| {
        let sql = "DELETE FROM done WHERE substr(name, 1, length(?1)) = ?1
            AND substr(name, length(?1) + 1) NOT IN
                (SELECT account || ' ' || lower(hex(hash)) FROM objects
                 WHERE account = CAST(substr(name, length(?1) + 1) AS INTEGER))";
        Ok(tx.execute(sql, [&skipped])?)
    })?;
    let mut stmt = conn.prepare(
        "SELECT account, hash, name FROM objects
         LEFT JOIN done ON name = ?2 || account || ' ' || lower(hex(hash))
         WHERE added >= ?1 OR name IS NOT NULL OR (account, hash) IN
            (SELECT account, hash FROM revisions JOIN revision_objects USING (account, rev)
             WHERE at >= ?1)",
    )?;
    let all = stmt.query_map(params![since, skipped], |r| {
        Ok((r.get(0)?, Hash(r.get(1)?), r.get(2)?))
    })?;
    let file = config.new_file()?;
    for row in all {
        let (account, hash, before): (i64, Hash, Option<String>) = row?;
        let to = in_backup(account, &hash);
        if !place.has(&to)? {
            let Some(object) = find(&objects, &name(account, &hash), &hash)? else {
                // Or `upkeep` was faster, and nobody needs it any more.
                bad += db.write(|tx| {
                    let sql = "INSERT OR REPLACE INTO done
                        SELECT ?1 || account || ' ' || lower(hex(hash)), ?2 FROM objects
                        WHERE account = ?3 AND hash = ?4";
                    Ok(tx.execute(sql, params![skipped, now(), account, hash.0])?)
                })? as u64;
                continue;
            };
            let copied = save(&object[..], &file).and_then(|()| place.put(&to, &file, true));
            let _ = fs::remove_file(&file);
            copied?;
            new += 1;
        }
        if let Some(before) = before {
            db.write(|tx| Ok(tx.execute("DELETE FROM done WHERE name = ?1", [before])?))?;
        }
    }
    Ok((new, bad))
}

/// Looks whether the place still has what was copied there. What somebody deleted, or a disk lost,
/// goes there again with the next backup. Returns how much that is. It asks for names only: `check`
/// with a place reads the content.
pub fn find_gone(db: &Db, to: &str) -> Result<usize, Fault> {
    let place = Store::open_backup(to)?;
    // Without copies the next backup writes everything anyway.
    let Some((newest, _)) = copies(&place)?.pop() else {
        return Ok(0);
    };
    let accounts: Vec<i64> = db.read(|tx| {
        let mut stmt = tx.prepare("SELECT id FROM accounts")?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        Ok(ids.collect::<Result<_, _>>()?)
    })?;
    let mut gone = 0;
    for account in accounts {
        let mut there = HashSet::new();
        place.list(&format!("objects/{account}"), &mut |name, _| {
            there.extend(name.rsplit('/').next().and_then(|n| n.parse::<Hash>().ok()));
            Ok(())
        })?;
        gone += db.write(|tx| {
            // A backup has no links, and not what only a link needs.
            let mut stmt = tx.prepare(
                "SELECT hash FROM objects WHERE account = ?1 AND added < ?2
                    AND (hash NOT IN (SELECT hash FROM link_objects WHERE account = ?1)
                        OR hash IN (SELECT hash FROM revision_objects WHERE account = ?1))",
            )?;
            // What is newer may not have been copied yet.
            let all = stmt.query_map([account, newest - OVERLAP], |r| Ok(Hash(r.get(0)?)))?;
            let mut again = tx.prepare(
                "INSERT INTO done VALUES (?1 || ?2 || ' ' || lower(hex(?3)), 0)
                 ON CONFLICT DO NOTHING",
            )?;
            let mut gone = 0;
            for hash in all {
                let hash = hash?;
                if !there.contains(&hash) {
                    gone += again.execute(params![skipped(to), account, hash.0])?;
                }
            }
            Ok(gone)
        })?;
    }
    Ok(gone)
}

/// How objects are remembered that the next backup has to copy, whenever they were added.
fn skipped(to: &str) -> String {
    format!("skipped for {to}: ")
}

/// Says so if notes are in danger: there was no complete backup for too long, or something is lost.
pub fn is_late(config: &Config, db: &Db) -> Result<Option<String>, Fault> {
    let late = (2 * DAY).max(2 * config.backup_every);
    let sql = "SELECT 1 FROM done WHERE name LIKE ?1 || '%' AND at > 0";
    if db.read(|tx| Ok(tx.prepare(sql)?.exists([DAMAGED])?))? {
        return Ok(Some("objects are missing or damaged".into()));
    }
    let is_there = db.was_done(COMPLETE, late, now())?;
    let why = format!(
        "there was no complete backup in the last {} days",
        late / DAY
    );
    Ok((!is_there).then_some(why))
}

/// Every copy of the last two days stays, and one of each day before. An object goes when the
/// server has not had it for as long as copies are kept. Those from before `tidied` are gone.
fn remove_old(
    config: &Config,
    place: &Store,
    copies: Vec<(i64, String)>,
    now: i64,
    tidied: i64,
) -> Result<i64, Fault> {
    let until = now - config.backup_keep.max(2 * DAY);
    let mut days = BTreeSet::new();
    for (time, copy) in copies.iter().rev() {
        let is_new = *time > now - 2 * DAY;
        if !is_new && (*time < until || !days.insert(time / DAY)) {
            place.remove(copy)?;
        }
    }
    let conn = db::open_to_read(&config.data.join(db::FILE))?;
    // A file can come back and go again. A newer backup may still need it.
    let mut stmt = conn.prepare(
        "SELECT account, hash FROM removed WHERE at >= ?1 AND at < ?2 AND NOT EXISTS
            (SELECT 1 FROM objects AS o WHERE o.account = removed.account AND o.hash = removed.hash)
         AND account NOT IN (SELECT account FROM removed WHERE at >= ?2 AND hash IS NULL)
         AND (hash IS NULL OR (account, hash) NOT IN
            (SELECT account, hash FROM removed WHERE at >= ?2 AND hash IS NOT NULL))",
    )?;
    let gone = stmt.query_map([tidied, until], |r| {
        Ok((r.get(0)?, r.get::<_, Option<[u8; 32]>>(1)?))
    })?;
    for row in gone {
        let (account, hash): (i64, _) = row?;
        match hash {
            Some(hash) => place.remove(&in_backup(account, &Hash(hash)))?,
            None => place.remove_all(&format!("objects/{account}"))?,
        }
    }
    Ok(until)
}

/// Brings a server back into an empty data folder. Returns how many objects were missing.
/// The devices have to sign in again, and send what the backup does not have.
pub fn restore(config: &Config, from: &str, copy: Option<&str>) -> Result<u64, Fault> {
    let path = config.data.join(db::FILE);
    if path.exists() {
        let why = format!("{} is there already. Move it away first", path.display());
        return Err(Fault::Broken(why));
    }
    let place = Store::open_backup(from)?;
    let objects = Store::open(&config.objects)?;
    let copies = copies(&place)?;
    let wanted = |(_, name): &&(i64, String)| copy.is_none_or(|copy| name == copy);
    let copy = copies.iter().rev().find(wanted);
    let (_, copy) = copy.ok_or(Fault::Broken("there is no such backup".into()))?;
    fs::create_dir_all(&config.data)?;
    let unfinished = config.data.join("restoring.tmp");
    let database = place
        .get(copy)?
        .ok_or(Fault::Broken("the backup is gone".into()))?;
    save(database, &unfinished)?;

    let mut conn = Connection::open(&unfinished)?;
    let damaged = |_| Fault::Broken("this copy is damaged. Try an older one".into());
    db::demand_whole(&conn).map_err(damaged)?;
    db::upgrade(&mut conn)?;
    let bring = |(account, hash): &(i64, Hash)| -> Result<bool, Fault> {
        let to = name(*account, hash);
        if find(&objects, &to, hash)?.is_some() {
            return Ok(true);
        }
        let Some(object) = find(&place, &in_backup(*account, hash), hash)? else {
            return Ok(false);
        };
        let file = config.new_file()?;
        save(&object[..], &file)?;
        objects.put(&to, &file, true)?;
        let _ = fs::remove_file(file); // it was moved if that was possible
        Ok(true)
    };
    let mut missing = Vec::new();
    each(&conn, |some| {
        missing.extend(side_by_side(some, bring)?);
        Ok(())
    })?;
    forget(&conn, &missing)?;
    drop(conn);
    File::options().write(true).open(&unfinished)?.sync_all()?;
    fs::rename(&unfinished, &path)?;
    Ok(missing.len() as u64)
}

/// Removes revisions whose objects are lost. An older one takes the place of the newest, and the
/// digest shows the clients that they have something that the server needs.
pub(crate) fn forget(conn: &Connection, objects: &[(i64, Hash)]) -> Result<(), Fault> {
    conn.pragma_update(None, "foreign_keys", true)?;
    let tx = conn.unchecked_transaction()?;
    for (account, hash) in objects {
        let lost = params![account, hash.0];
        tx.execute(
            "DELETE FROM revisions WHERE account = ?1 AND rev IN
                (SELECT rev FROM revision_objects WHERE account = ?1 AND hash = ?2)",
            lost,
        )?;
        tx.execute("DELETE FROM objects WHERE account = ?1 AND hash = ?2", lost)?;
    }
    db::begin_era(&tx)?; // before the space is counted: it takes the links away
    tx.execute(
        "UPDATE revisions SET until = NULL WHERE copy = 0 AND seq =
            (SELECT max(seq) FROM revisions AS r WHERE r.copy = 0 AND r.account = revisions.account
                AND r.note = revisions.note AND r.part = revisions.part)",
        [],
    )?;
    tx.execute(
        "DELETE FROM notes WHERE NOT EXISTS (
            SELECT 1 FROM revisions AS r
            WHERE r.account = notes.account AND r.note = notes.note)",
        [],
    )?;
    tx.execute(
        "UPDATE notes SET
            -- Of some notes only copies are left, which stay in the history.
            seq = coalesce((SELECT max(seq) FROM revisions AS r
                WHERE r.account = notes.account AND r.note = notes.note AND NOT r.copy), seq),
            deleted = (SELECT at FROM revisions AS r
                WHERE r.account = notes.account AND r.note = notes.note
                    AND r.part = ?1 AND r.until IS NULL
                    AND NOT EXISTS (SELECT 1 FROM revision_objects AS o
                        WHERE o.account = r.account AND o.rev = r.rev))",
        [freeink_sync::wire::MANIFEST],
    )?;
    tx.execute(
        "UPDATE notes SET purged = CASE WHEN deleted IS NULL THEN 0 ELSE NOT EXISTS (
            SELECT 1 FROM revisions AS r
            JOIN revision_objects AS o ON o.account = r.account AND o.rev = r.rev
            WHERE r.account = notes.account AND r.note = notes.note) END",
        [],
    )?;
    let mut stmt = tx.prepare("SELECT id FROM accounts")?;
    let accounts = stmt.query_map([], |r| Ok((r.get(0)?, Digest::default())))?;
    let mut digests = accounts.collect::<Result<BTreeMap<i64, _>, _>>()?;
    drop(stmt);
    let mut stmt = tx.prepare("SELECT account, rev FROM revisions WHERE until IS NULL")?;
    let newest = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    for row in newest {
        let (account, rev) = row?;
        digests.entry(account).or_default().flip(rev);
    }
    drop(stmt);
    for (account, digest) in digests {
        count_bytes(&tx, account)?;
        let sql = "UPDATE accounts SET digest = ?2 WHERE id = ?1";
        tx.execute(sql, params![account, digest.0])?;
    }
    tx.commit()?;
    Ok(())
}
