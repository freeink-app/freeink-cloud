//! Finds objects that are missing or damaged, and brings them back.

use crate::Fault;
use crate::backup::{DAMAGED, copies, forget, in_backup, read, save};
use crate::config::Config;
use crate::db::{self, Db};
use crate::objects::{Store, name};
use freeink_sync::wire::Hash;
use rusqlite::{Connection, params};
use std::fs;

type Object = (i64, Hash);

/// The server looks at one of seven parts each day.
fn part_of(hash: &Hash) -> i64 {
    i64::from(hash.0[0]) % 7
}

/// Calls `with` for every object in a database. It reads some at a time, so the server can go on.
fn each(conn: &Connection, mut with: impl FnMut(Object) -> Result<(), Fault>) -> Result<(), Fault> {
    let mut last = (0, Hash([0; 32]));
    loop {
        let sql = "SELECT account, hash FROM objects WHERE (account, hash) > (?1, ?2)
             ORDER BY account, hash LIMIT 1000";
        let mut some = conn.prepare_cached(sql)?;
        let some = some.query_map(params![last.0, last.1.0], |r| {
            Ok((r.get(0)?, Hash(r.get(1)?)))
        })?;
        let some = some.collect::<Result<Vec<Object>, _>>()?;
        let Some(end) = some.last() else {
            return Ok(());
        };
        last = *end;
        some.into_iter().try_for_each(&mut with)?;
    }
}

/// Looks at every object, or at one of seven parts of them. What is missing or damaged comes back
/// from the backup. Returns what is not there either. The server may be running.
pub fn check(config: &Config, part: Option<i64>) -> Result<Vec<Object>, Fault> {
    let db = Db::open(&config.data)?;
    let conn = db::open_to_read(&config.data.join(db::FILE))?;
    if part.is_none() {
        let answer: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if answer != "ok" {
            return Err(Fault::Broken(format!("the database is damaged: {answer}")));
        }
    }
    let objects = Store::open(&config.objects)?;
    let file = config
        .data
        .join(format!("check-{}.tmp", uuid::Uuid::new_v4()));
    let from_backup = |account, hash: &Hash| -> Result<_, Fault> {
        let Some(place) = &config.backup_to else {
            return Ok(None);
        };
        let place = Store::open_backup(place)?;
        Ok(read(&place, &in_backup(account, hash), hash)?)
    };
    let mut lost: Vec<Object> = Vec::new();
    each(&conn, |(account, hash)| {
        let name = name(account, &hash);
        let is_other_part = part.is_some_and(|part| part_of(&hash) != part);
        if is_other_part || read(&objects, &name, &hash)?.is_some() {
            return Ok(());
        }
        let sql = "SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2";
        if !conn.prepare_cached(sql)?.exists(params![account, hash.0])? {
            return Ok(()); // it went meanwhile
        }
        let copy = from_backup(account, &hash).unwrap_or_else(|why| {
            tracing::warn!(?why, "the backup cannot be read");
            None
        });
        match copy {
            Some(object) => {
                save(&object[..], &file)?;
                objects.put(&name, &file, true)?;
                tracing::warn!("a damaged object came back from the backup");
            }
            None => lost.push((account, hash)),
        }
        Ok(())
    })?;
    if !lost.is_empty() {
        let why = "objects are missing or damaged, and not in the backup either";
        tracing::error!(count = lost.len(), why, "run `freeink-cloud repair`");
    }
    for n in part.map_or(0..7, |part| part..part + 1) {
        let is_bad = lost.iter().any(|(_, hash)| part_of(hash) == n);
        db.set_done(&format!("{DAMAGED}{n}"), i64::from(is_bad))?;
    }
    Ok(lost)
}

/// Looks whether the newest copy in a backup has everything. Returns how many objects it lacks.
pub fn check_backup(config: &Config, place: &str) -> Result<u64, Fault> {
    let place = Store::open_backup(place)?;
    let copies = copies(&place)?;
    let missing = || Fault::Broken("there is no backup".into());
    let (_, copy) = copies.last().ok_or_else(missing)?;
    let file = config
        .data
        .join(format!("check-{}.tmp", uuid::Uuid::new_v4()));
    let look = || {
        save(place.get(copy)?.ok_or_else(missing)?, &file)?;
        let mut bad = 0;
        each(&db::open_to_read(&file)?, |(account, hash)| {
            let object = read(&place, &in_backup(account, &hash), &hash)?;
            bad += u64::from(object.is_none());
            Ok(())
        })?;
        Ok(bad)
    };
    let done = look();
    let _ = fs::remove_file(&file);
    done
}

/// For a data folder that lost something, or that is an old copy. The devices notice it as after
/// `restore`, and send what the server lacks. The server must not be running. Returns how many
/// objects could not be brought back.
pub fn repair(config: &Config) -> Result<usize, Fault> {
    let lost = check(config, None)?;
    forget(&Connection::open(config.data.join(db::FILE))?, &lost)?;
    check(config, None)?; // takes the alarm back
    Ok(lost.len())
}
