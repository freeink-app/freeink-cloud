//! Finds objects that are missing or damaged, and brings them back.

use crate::Fault;
use crate::backup::{DAMAGED, copies, find, forget, in_backup, read, save};
use crate::config::Config;
use crate::db::{self, Db};
use crate::objects::{Store, name};
use freeink_sync::wire::Hash;
use rusqlite::{Connection, params};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

type Object = (i64, Hash);

/// So many objects of a backup are on their way at once. Far away, each takes a tenth of a second.
const AT_ONCE: usize = 8;

/// The server looks at one of seven parts each day.
fn part_of(hash: &Hash) -> i64 {
    i64::from(hash.0[0]) % 7
}

/// Calls `with` for all objects in a database, some at a time, so the server can go on.
pub(crate) fn each(
    conn: &Connection,
    mut with: impl FnMut(&[Object]) -> Result<(), Fault>,
) -> Result<(), Fault> {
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
        with(&some)?;
    }
}

/// Several of these objects at once. Returns those for which `work` says `false`.
pub(crate) fn side_by_side(
    some: &[Object],
    work: impl Fn(&Object) -> Result<bool, Fault> + Sync,
) -> Result<Vec<Object>, Fault> {
    let next = AtomicUsize::new(0);
    let go_on = || {
        let mut bad = Vec::new();
        while let Some(object) = some.get(next.fetch_add(1, Relaxed)) {
            // After an error the others end, too.
            if !work(object).inspect_err(|_| next.store(some.len(), Relaxed))? {
                bad.push(*object);
            }
        }
        Ok(bad)
    };
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..AT_ONCE).map(|_| scope.spawn(go_on)).collect();
        let done = all.into_iter().map(|t| t.join().expect("no panic"));
        Ok(done.collect::<Result<Vec<_>, Fault>>()?.concat())
    })
}

/// Looks at every object, or at one of seven parts of them. What is missing or damaged comes back
/// from the backup. Returns what is not there either. The server may be running.
pub fn check(config: &Config, part: Option<i64>) -> Result<Vec<Object>, Fault> {
    let db = Db::open(&config.data)?;
    let conn = db::open_to_read(&config.data.join(db::FILE))?;
    if part.is_none() {
        db::demand_whole(&conn)?;
    }
    let objects = Store::open(&config.objects)?;
    let file = config.new_file()?;
    let mut backup = None;
    let mut from_backup = |account, hash: &Hash| -> Result<_, Fault> {
        let Some(place) = &config.backup_to else {
            return Ok(None);
        };
        let store = match &backup {
            Some(store) => store,
            None => backup.insert(Store::open_backup(place)?),
        };
        Ok(read(store, &in_backup(account, hash), hash)?)
    };
    let mut lost: Vec<Object> = Vec::new();
    let mut unavailable = None;
    let mut look = |&(account, hash): &Object| {
        let name = name(account, &hash);
        if part.is_some_and(|part| part_of(&hash) != part) {
            return Ok(());
        }
        let unreadable = match read(&objects, &name, &hash) {
            Ok(Some(_)) => return Ok(()),
            // The network is bad for all the others, too.
            Err(why) if matches!(objects, Store::S3(_)) => return Err(why.into()),
            found => found.err(),
        };
        let sql = "SELECT 1 FROM objects WHERE account = ?1 AND hash = ?2";
        if !conn.prepare_cached(sql)?.exists(params![account, hash.0])? {
            return Ok(()); // it went meanwhile
        }
        let copy = from_backup(account, &hash).unwrap_or_else(|why| {
            let place = config.backup_to.as_deref().unwrap_or_default();
            unavailable = Some((format!("{place}/{}", in_backup(account, &hash)), why));
            None
        });
        match copy {
            Some(object) => {
                save(&object[..], &file)?;
                objects.put(&name, &file, true)?;
                tracing::warn!("a damaged object came back from the backup");
            }
            None => {
                if let Some(why) = unreadable {
                    unavailable = Some((format!("{}/{name}", config.objects), why.into()));
                }
                lost.push((account, hash));
            }
        }
        Ok(())
    };
    each(&conn, |some| some.iter().try_for_each(&mut look))?;
    for n in part.map_or(0..7, |part| part..part + 1) {
        let is_bad = lost.iter().any(|(_, hash)| part_of(hash) == n);
        db.set_done(&format!("{DAMAGED}{n}"), i64::from(is_bad))?;
    }
    // A read failure does not prove that the object is gone. Repair must not drop its revisions.
    if let Some((file, why)) = unavailable {
        // The commands name it. The daily check writes into the log, which has no such names.
        let file = part.map_or(file, |_| "an object".into());
        return Err(Fault::Broken(format!(
            "{file} cannot be read: {why}. Is the disk or the bucket there? If only this file is \
             bad, move it away and run `freeink-cloud check` again"
        )));
    }
    if !lost.is_empty() {
        let why = "objects are missing or damaged, and not in the backup either";
        tracing::error!(count = lost.len(), why, "run `freeink-cloud repair`");
    }
    Ok(lost)
}

/// Reads the newest copy in a backup and all its objects. Returns how many it lacks.
pub fn check_backup(config: &Config, place: &str) -> Result<u64, Fault> {
    let place = Store::open_backup(place)?;
    let copies = copies(&place)?;
    let missing = || Fault::Broken("there is no backup".into());
    let (_, copy) = copies.last().ok_or_else(missing)?;
    let file = config.new_file()?;
    let look = || {
        save(place.get(copy)?.ok_or_else(missing)?, &file)?;
        let conn = db::open_to_read(&file)?;
        db::demand_whole(&conn)?;
        let mut bad = 0;
        each(&conn, |some| {
            let is_there = |(account, hash): &Object| {
                Ok(find(&place, &in_backup(*account, hash), hash)?.is_some())
            };
            bad += side_by_side(some, is_there)?.len() as u64;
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
    if !lost.is_empty()
        && let Some(to) = &config.backup_to
        && copies(&Store::open_backup(to)?)?.is_empty()
    {
        return Err(Fault::Broken(
            "objects are lost, and there is nothing in FREEINK_BACKUP_TO. Is the disk there? If \
             there never was a backup, leave that setting empty and try again"
                .into(),
        ));
    }
    forget(&Connection::open(config.data.join(db::FILE))?, &lost)?;
    check(config, None)?; // takes the alarm back
    Ok(lost.len())
}
