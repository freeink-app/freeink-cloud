//! Links: a copy of a note, for everybody who has the link. The key is in the link, and the server
//! never sees it.
//!
//! A link names objects of its account, as a revision does. So whatever decides whether an object
//! is needed must look at `link_objects`, too.

use crate::accounts::Caller;
use crate::sync::{ROW, quota};
use crate::upkeep::release;
use crate::{Cloud, DAY, Fault, now};
use freeink_sync::wire::*;
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// After how many days a link may end.
const DAYS: [u32; 3] = [7, 30, 90];
/// How many an account may have at once.
const MOST: usize = 50;
/// So many ended links of an account are remembered. Their requests may still be on the way, and
/// must not begin them again.
const ENDED: usize = 1000;

/// Also for a link that was there. Nobody else is to know.
pub const NO_LINK: Fault = Fault::Say(Problem::NotFound, "There is nothing here");

pub fn rules() -> LinkRules {
    LinkRules {
        days: DAYS.into(),
        max_size: MAX_LINK,
        max_pages: MAX_LINK_PAGES,
        max_links: MOST,
    }
}

fn check(new: &PutLink) -> Result<(), Fault> {
    let invalid = |message| Err(Fault::Say(Problem::Invalid, message));
    if !DAYS.contains(&new.days) {
        return invalid("A link ends after 7, 30 or 90 days");
    }
    if new.parts.len() > MAX_LINK_PAGES + 1 {
        return Err(TOO_LARGE);
    }
    let objects = new.parts.iter().map(|p| p.body.len() + p.files.len());
    if objects.sum::<usize>() > MAX_OBJECTS {
        return Err(TOO_LARGE);
    }
    let parts: BTreeSet<Uuid> = new.parts.iter().map(|p| p.part).collect();
    let is_whole = parts.contains(&MANIFEST) && new.parts.iter().all(|p| !p.body.is_empty());
    if !is_whole || parts.len() != new.parts.len() {
        return invalid("A link has a manifest and its pages, each of them once");
    }
    Ok(())
}

const TOO_LARGE: Fault = Fault::Say(
    Problem::TooLarge,
    "This note is too large for a link. It can have 200 MB and 2000 pages",
);

pub enum Which {
    /// Those of a note.
    Note(Uuid),
    One(Uuid),
    /// Those whose time is over.
    Over,
}

/// Ends links of an account. Returns the objects that they named, for `release`.
pub fn end(tx: &Transaction, account: i64, which: Which, now: i64) -> Result<Vec<Hash>, Fault> {
    let (filter, id) = match which {
        Which::Note(note) => ("note = ?2 AND until > 0", note),
        Which::One(link) => ("link = ?2 AND until > 0", link),
        Which::Over => ("?2 NOTNULL AND until BETWEEN 1 AND ?3", Uuid::nil()),
    };
    let sql = format!(
        "UPDATE links SET until = 0, at = ?3 WHERE account = ?1 AND {filter} RETURNING link"
    );
    let mut ended = tx.prepare_cached(&sql)?;
    let ended = ended.query_map(params![account, id, now], |r| r.get(0))?;
    let ended = ended.collect::<Result<Vec<Uuid>, _>>()?;
    let mut objects = Vec::new();
    for link in &ended {
        objects.extend(clear(tx, account, *link)?);
    }
    if !ended.is_empty() {
        let sql = "DELETE FROM links WHERE account = ?1 AND until = 0 AND link NOT IN
            (SELECT link FROM links WHERE account = ?1 AND until = 0 ORDER BY at DESC LIMIT ?2)";
        tx.prepare_cached(sql)?.execute(params![account, ENDED])?;
    }
    Ok(objects)
}

/// Takes the content of a link away.
fn clear(tx: &Transaction, account: i64, link: Uuid) -> Result<Vec<Hash>, Fault> {
    let sql = "DELETE FROM link_objects WHERE link = ?1 RETURNING hash";
    let mut objects = tx.prepare_cached(sql)?;
    let objects = objects.query_map([link], |r| Ok(Hash(r.get(0)?)))?;
    let objects = objects.collect::<Result<Vec<_>, _>>()?;
    let sql = "UPDATE accounts SET bytes = max(0, bytes - ?2) WHERE id = ?1";
    tx.prepare_cached(sql)?
        .execute(params![account, objects.len() as u64 * ROW])?;
    Ok(objects)
}

impl Cloud {
    /// Makes a link, or gives it another content and more time. Returns the objects for
    /// `remove_objects`, too.
    pub fn put_link(
        &self,
        caller: &Caller,
        link: Uuid,
        new: &PutLink,
    ) -> Result<(LinkUntil, Vec<Hash>), Fault> {
        check(new)?;
        let (account, now) = (caller.account, now());
        self.db.write(|tx| {
            let sql = "SELECT account, until FROM links WHERE link = ?1";
            let before = tx
                .prepare_cached(sql)?
                .query_row([link], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)));
            match before.optional()? {
                Some((other, _)) if other != account => {
                    return Err(Fault::Say(Problem::Taken, "This link is taken"));
                }
                Some((_, until)) if until <= now => {
                    return Err(Fault::Say(Problem::NotFound, "This link has ended"));
                }
                _ => {}
            }
            // Its links ended with it. This request may have been on the way for long.
            let sql = "SELECT 1 FROM notes WHERE account = ?1 AND note = ?2
                AND deleted IS NOT NULL";
            if tx.prepare_cached(sql)?.exists(params![account, new.note])? {
                return Err(Fault::Say(Problem::NotFound, "This note is deleted"));
            }
            let sql = "SELECT count(*) FROM links
                WHERE account = ?1 AND link <> ?2 AND until > ?3";
            let count = tx.prepare_cached(sql)?;
            let count: usize = { count }.query_row(params![account, link, now], |r| r.get(0))?;
            if count >= MOST {
                let message = "You have 50 links already. End one of them first";
                return Err(Fault::Say(Problem::QuotaExceeded, message));
            }

            let mut sizes: BTreeMap<Hash, Option<u64>> = BTreeMap::new();
            let sql = "SELECT size FROM objects WHERE account = ?1 AND hash = ?2";
            let mut size = tx.prepare_cached(sql)?;
            for hash in new.parts.iter().flat_map(|p| p.body.iter().chain(&p.files)) {
                if !sizes.contains_key(hash) {
                    let size = size.query_row(params![account, hash.0], |r| r.get(0));
                    sizes.insert(*hash, size.optional()?);
                }
            }
            let missing = sizes.iter().filter(|(_, size)| size.is_none());
            let missing: Vec<Hash> = missing.map(|(hash, _)| *hash).collect();
            if !missing.is_empty() {
                return Err(Fault::Missing(missing));
            }
            if sizes.values().flatten().sum::<u64>() > MAX_LINK {
                return Err(TOO_LARGE);
            }

            let old = clear(tx, account, link)?;
            let rows = new.parts.iter().map(|p| p.body.len() + p.files.len());
            let bytes = rows.sum::<usize>() as u64 * ROW;
            quota(tx, account, bytes, self.config.quota)?;
            let sql = "UPDATE accounts SET bytes = bytes + ?2 WHERE id = ?1";
            tx.prepare_cached(sql)?.execute(params![account, bytes])?;
            let until = now + i64::from(new.days) * DAY;
            tx.prepare_cached(
                "INSERT INTO links (link, account, note, at, until) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT DO UPDATE SET note = ?3, at = ?4, until = ?5",
            )?
            .execute(params![link, account, new.note, now, until])?;
            let mut insert = tx.prepare_cached(
                "INSERT INTO link_objects (link, n, account, part, rev, hash, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let objects = new.parts.iter().flat_map(|part| {
                let bodies = part.body.iter().map(|h| (h, true));
                let all = bodies.chain(part.files.iter().map(|h| (h, false)));
                all.map(move |(hash, body)| (part, hash, body))
            });
            for (n, (part, hash, body)) in objects.enumerate() {
                insert.execute(params![link, n, account, part.part, part.rev, hash.0, body])?;
            }
            Ok((LinkUntil { until }, release(tx, account, old, now)?))
        })
    }

    pub fn links(&self, caller: &Caller) -> Result<Vec<LinkInfo>, Fault> {
        self.db.read(|tx| {
            let sql = "SELECT link, note, at, until FROM links
                WHERE account = ?1 AND until > ?2 ORDER BY at, link";
            let mut links = tx.prepare_cached(sql)?;
            let links = links.query_map([caller.account, now()], |r| {
                Ok(LinkInfo {
                    link: r.get(0)?,
                    note: r.get(1)?,
                    at: r.get(2)?,
                    until: r.get(3)?,
                })
            })?;
            Ok(links.collect::<Result<_, _>>()?)
        })
    }

    /// Ends a link of the caller, also one whose content is still on its way. Returns the objects
    /// for `remove_objects`.
    pub fn end_link(&self, caller: &Caller, link: Uuid) -> Result<Vec<Hash>, Fault> {
        let (account, now) = (caller.account, now());
        self.db.write(|tx| {
            tx.prepare_cached(
                "INSERT INTO links (link, account, note, at, until) VALUES (?1, ?2, ?1, ?3, 1)
                 ON CONFLICT DO NOTHING",
            )?
            .execute(params![link, account, now])?;
            let objects = end(tx, account, Which::One(link), now)?;
            release(tx, account, objects, now)
        })
    }

    /// The same for the administrator, whoever has it. Returns whether it was there.
    pub fn remove_link(&self, link: Uuid) -> Result<bool, Fault> {
        let done = self.db.write(|tx| {
            let sql = "SELECT account FROM links WHERE link = ?1 AND until > ?2";
            let account = tx.query_row(sql, params![link, now()], |r| r.get(0));
            let Some(account): Option<i64> = account.optional()? else {
                return Ok(None);
            };
            let objects = end(tx, account, Which::One(link), now())?;
            Ok(Some((account, release(tx, account, objects, now())?)))
        })?;
        if let Some((account, unused)) = &done {
            self.remove_objects(*account, unused)?;
        }
        Ok(done.is_some())
    }

    /// What a link shows, and whose it is.
    pub fn shared(&self, link: Uuid) -> Result<(i64, Shared), Fault> {
        self.db.read(|tx| {
            let (account, until) = living(tx, link)?;
            let sql =
                "SELECT part, rev, hash FROM link_objects WHERE link = ?1 AND body ORDER BY n";
            let mut rows = tx.prepare_cached(sql)?;
            let rows = rows.query_map([link], |r| Ok((r.get(0)?, r.get(1)?, Hash(r.get(2)?))))?;
            let mut parts: Vec<LinkPart> = Vec::new();
            for row in rows {
                let (part, rev, hash) = row?;
                match parts.last_mut().filter(|last| last.part == part) {
                    Some(last) => last.body.push(hash),
                    None => parts.push(LinkPart {
                        part,
                        rev,
                        body: vec![hash],
                        files: Vec::new(),
                    }),
                }
            }
            Ok((account, Shared { parts, until }))
        })
    }

    /// The account whose object this is, if the link names it.
    pub fn shared_object(&self, link: Uuid, hash: Hash) -> Result<i64, Fault> {
        self.db.read(|tx| {
            let (account, _) = living(tx, link)?;
            let sql = "SELECT 1 FROM link_objects WHERE account = ?1 AND hash = ?2 AND link = ?3";
            let ask = params![account, hash.0, link];
            let is_named = tx.prepare_cached(sql)?.exists(ask)?;
            is_named.then_some(account).ok_or(NO_LINK)
        })
    }

    /// Takes away the content of links whose time is over. Nobody could open them any more.
    pub fn clear_ended_links(&self, now: i64) -> Result<(), Fault> {
        let accounts: Vec<i64> = self.db.read(|tx| {
            let sql = "SELECT DISTINCT account FROM links WHERE until BETWEEN 1 AND ?1";
            let mut stmt = tx.prepare(sql)?;
            let ids = stmt.query_map([now], |r| r.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })?;
        for account in accounts {
            let unused = self.db.write(|tx| {
                let objects = end(tx, account, Which::Over, now)?;
                release(tx, account, objects, now)
            })?;
            self.remove_objects(account, &unused)?;
        }
        Ok(())
    }
}

fn living(tx: &Transaction, link: Uuid) -> Result<(i64, i64), Fault> {
    let sql = "SELECT account, until FROM links WHERE link = ?1 AND until > ?2";
    let found = tx.prepare_cached(sql)?;
    let found = { found }.query_row(params![link, now()], |r| Ok((r.get(0)?, r.get(1)?)));
    found.optional()?.ok_or(NO_LINK)
}
