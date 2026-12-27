//! Copies of everything at a second place, and the way back.
//!
//! A backup is a folder or bucket with `objects/…` and `db/<time>.db`. The database is written last,
//! so one that is there is complete.

use crate::config::Config;
use crate::db::{self, Db};
use crate::objects::{Store, name};
use crate::upkeep::count_bytes;
use crate::{Fault, now};
use freeink_sync::wire::{Digest, Hash, MAX_OBJECT};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

/// Objects from so long before the last backup are copied again, if they are missing.
const OVERLAP: i64 = 60 * 60;
const DAY: i64 = 24 * 60 * 60;
/// When the last backup was written that lacks nothing.
pub const COMPLETE: &str = "backup complete";

/// The databases of a backup and their times, oldest first.
fn copies(place: &Store) -> Result<Vec<(i64, String)>, Fault> {
    let mut copies = Vec::new();
    place.list("db", &mut |name, _| {
        let time = name.strip_prefix("db/").and_then(|n| n.strip_suffix(".db"));
        copies.extend(time.and_then(|t| Some((t.parse().ok()?, name.to_string()))));
        Ok(())
    })?;
    copies.sort();
    Ok(copies)
}

fn in_backup(account: i64, hash: &Hash) -> String {
    format!("objects/{}", name(account, hash))
}

/// Writes a file completely, and to the disk.
fn save(mut from: impl io::Read, to: &Path) -> io::Result<()> {
    let mut file = File::create(to)?;
    io::copy(&mut from, &mut file)?;
    file.sync_all()
}

/// An object as it was sent. `None` if it is missing or damaged.
fn read(store: &Store, name: &str, hash: &Hash) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let read = store.get(name).and_then(|object| match object {
        Some(object) => object.take(MAX_OBJECT as u64 + 1).read_to_end(&mut bytes),
        None => Ok(0),
    });
    match read {
        Ok(_) => Ok((Hash::of(&bytes) == *hash).then_some(bytes)),
        // A bad place on the disk. The network of S3 is bad for all objects, and not for long.
        Err(_) if matches!(store, Store::Folder(_)) => Ok(None),
        Err(e) => Err(e),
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
    let last = before.last().map_or(0, |(time, _)| time - OVERLAP);
    let time = now();
    // The server uses the same database, and may write to it meanwhile.
    let db = Db::open(&config.data)?;

    let copy = config
        .data
        .join(format!("backup-{}.tmp", uuid::Uuid::new_v4()));
    let write = || -> Result<Written, Fault> {
        db::copy_to(&db::open_to_read(&config.data.join(db::FILE))?, &copy)?;
        let conn = Connection::open(&copy)?;
        let (new, bad) = copy_objects(config, &conn, &db, to, &place, last)?;
        // No one needs a way into an account from a backup but its user.
        conn.execute("DELETE FROM sessions", [])?;
        conn.execute("DELETE FROM invites", [])?;
        conn.execute_batch("PRAGMA journal_mode = DELETE; VACUUM")?;
        drop(conn);
        let name = format!("db/{time}.db");
        File::options().write(true).open(&copy)?.sync_all()?;
        place.put(&name, &copy, false)?;
        Ok(Written { name, new, bad })
    };
    let done = write();
    let _ = fs::remove_file(&copy);
    let done = done?;
    // One to another place, by hand, does not count.
    if config.backup_to.as_deref().is_none_or(|usual| usual == to) {
        db.set_done("backup", time)?;
        if done.bad == 0 {
            db.set_done(COMPLETE, time)?;
        }
    }
    // The key for the backup may not be allowed to delete, and that is good.
    if let Err(e) = remove_old(config, &place, before, time) {
        tracing::warn!(why = %e, "old backups could not be removed");
    }
    Ok(done)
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
    let skipped = format!("skipped for {to}: ");
    let mut stmt = conn.prepare(
        "SELECT account, hash, name FROM objects
         LEFT JOIN done ON name = ?2 || account || ' ' || lower(hex(hash))
         WHERE added >= ?1 OR name IS NOT NULL",
    )?;
    let all = stmt.query_map(params![since, skipped], |r| {
        Ok((r.get(0)?, Hash(r.get(1)?), r.get(2)?))
    })?;
    let file = config
        .data
        .join(format!("backup-{}.tmp", uuid::Uuid::new_v4()));
    for row in all {
        let (account, hash, before): (i64, Hash, Option<String>) = row?;
        let to = in_backup(account, &hash);
        if !place.has(&to)? {
            let Some(object) = read(&objects, &name(account, &hash), &hash)? else {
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

/// Says so if there was no complete backup for too long.
pub fn is_late(config: &Config, db: &Db) -> Result<Option<String>, Fault> {
    let late = (2 * DAY).max(2 * config.backup_every);
    let is_there = db.was_done(COMPLETE, late, now())?;
    let why = format!(
        "there was no complete backup in the last {} days",
        late / DAY
    );
    Ok((!is_there).then_some(why))
}

/// Every copy of the last two days stays, and one of each day before. An object goes when the
/// server has not had it for as long as copies are kept.
fn remove_old(
    config: &Config,
    place: &Store,
    copies: Vec<(i64, String)>,
    now: i64,
) -> Result<(), Fault> {
    let mut days = BTreeSet::new();
    for (time, copy) in copies.iter().rev() {
        let is_new = *time > now - 2 * DAY;
        if !is_new && (*time < now - config.backup_keep || !days.insert(time / DAY)) {
            place.remove(copy)?;
        }
    }
    let conn = db::open_to_read(&config.data.join(db::FILE))?;
    let mut stmt = conn.prepare(
        "SELECT account, hash FROM removed WHERE at < ?1 AND NOT EXISTS
            (SELECT 1 FROM objects AS o WHERE o.account = removed.account AND o.hash = removed.hash)",
    )?;
    let gone = stmt.query_map([now - config.backup_keep], |r| {
        Ok((r.get(0)?, r.get::<_, Option<[u8; 32]>>(1)?))
    })?;
    for row in gone {
        let (account, hash): (i64, _) = row?;
        match hash {
            Some(hash) => place.remove(&in_backup(account, &Hash(hash)))?,
            None => place.list(&format!("objects/{account}"), &mut |name, _| {
                place.remove(name)
            })?,
        }
    }
    Ok(())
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

    let conn = Connection::open(&unfinished)?;
    let answer: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if answer != "ok" {
        return Err(Fault::Broken(
            "this copy is damaged. Try an older one".into(),
        ));
    }
    let file = config.data.join("restoring-object.tmp");
    let mut missing = Vec::new();
    let mut stmt = conn.prepare("SELECT account, hash FROM objects")?;
    let all = stmt.query_map([], |r| Ok((r.get(0)?, Hash(r.get(1)?))))?;
    for row in all {
        let (account, hash): (i64, Hash) = row?;
        let to = name(account, &hash);
        if objects.has(&to)? {
            continue;
        }
        match read(&place, &in_backup(account, &hash), &hash)? {
            Some(object) => {
                save(&object[..], &file)?;
                objects.put(&to, &file, true)?;
            }
            None => missing.push((account, hash)),
        }
    }
    drop(stmt);
    let _ = fs::remove_file(&file);
    forget(&conn, &missing)?;
    drop(conn);
    File::options().write(true).open(&unfinished)?.sync_all()?;
    fs::rename(&unfinished, &path)?;
    Ok(missing.len() as u64)
}

/// Removes revisions whose objects are lost. An older one takes the place of the newest, and the
/// digest shows the clients that they have something that the server needs.
fn forget(conn: &Connection, objects: &[(i64, Hash)]) -> Result<(), Fault> {
    let tx = conn.unchecked_transaction()?;
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    for (account, hash) in objects {
        let lost = params![account, hash.0];
        tx.execute(
            "DELETE FROM revisions WHERE account = ?1 AND rev IN
                (SELECT rev FROM revision_objects WHERE account = ?1 AND hash = ?2)",
            lost,
        )?;
        tx.execute(
            "DELETE FROM revision_objects WHERE account = ?1 AND NOT EXISTS
                (SELECT 1 FROM revisions AS r
                 WHERE r.account = revision_objects.account AND r.rev = revision_objects.rev)",
            [account],
        )?;
        tx.execute("DELETE FROM objects WHERE account = ?1 AND hash = ?2", lost)?;
    }
    tx.execute(
        "UPDATE revisions SET until = NULL WHERE copy = 0 AND seq =
            (SELECT max(seq) FROM revisions AS r WHERE r.copy = 0 AND r.account = revisions.account
                AND r.note = revisions.note AND r.part = revisions.part)",
        [],
    )?;
    let mut digests = std::collections::BTreeMap::<i64, Digest>::new();
    let mut stmt = tx.prepare("SELECT account, rev FROM revisions WHERE until IS NULL")?;
    let newest = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    for row in newest {
        let (account, rev) = row?;
        digests.entry(account).or_default().flip(rev);
    }
    drop(stmt);
    let mut accounts = tx.prepare("SELECT id FROM accounts")?;
    for account in accounts.query_map([], |r| r.get(0))? {
        count_bytes(&tx, account?)?;
    }
    drop(accounts);
    for (account, digest) in digests {
        let sql = "UPDATE accounts SET digest = ?2 WHERE id = ?1";
        tx.execute(sql, params![account, digest.0])?;
    }
    db::begin_era(&tx)?;
    tx.commit()?;
    Ok(())
}

/// Looks at every object. Returns how many are missing or damaged.
pub fn check(config: &Config) -> Result<u64, Fault> {
    let conn = db::open_to_read(&config.data.join(db::FILE))?;
    let answer: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if answer != "ok" {
        return Err(Fault::Broken(format!("the database is damaged: {answer}")));
    }
    let objects = Store::open(&config.objects)?;
    let mut stmt = conn.prepare("SELECT account, hash FROM objects")?;
    let all = stmt.query_map([], |r| Ok((r.get(0)?, Hash(r.get(1)?))))?;
    let mut bad = 0;
    for row in all {
        let (account, hash): (i64, Hash) = row?;
        let name = name(account, &hash);
        if read(&objects, &name, &hash)?.is_none() {
            println!("{name}");
            bad += 1;
        }
    }
    Ok(bad)
}
