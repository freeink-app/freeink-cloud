//! Accounts and the devices that are signed in to them.

use crate::objects::{Store, free_space};
use crate::{Cloud, DAY, Fault, RESERVE, now};
use freeink_sync::crypto::new_kdf;
use freeink_sync::wire::*;
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use sha2::Sha256;
use std::sync::Arc;

/// A device that did not ask for so long has to sign in again.
pub const SESSION: i64 = 180 * DAY;
/// How long an invitation is good.
const INVITE: i64 = 30 * DAY;
/// How an invitation is called in the list: the start of its hash, because the code is secret.
const INVITE_NAME: &str = "lower(substr(hex(code), 1, 8))";

/// Who sent a request.
#[derive(Debug, Clone)]
pub struct Caller {
    pub account: i64,
    pub session: i64,
    pub device: String,
    /// The requests of an account use the database one after the other, so that a busy one does not
    /// hold up the others.
    pub turn: Arc<tokio::sync::Mutex<()>>,
}

/// Only the hash of a secret is stored. All of them are long and random, so a fast one will do.
fn hashed(secret: &str) -> [u8; 32] {
    Hash::of(secret.as_bytes()).0
}

fn secret() -> Result<String, Fault> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| Fault::Broken(e.to_string()))?;
    Ok(Hash(bytes).to_string())
}

fn clean_user(user: &str) -> Result<String, Fault> {
    let good = |c: char| c.is_ascii_alphanumeric() || "._-@+".contains(c);
    if !(3..=64).contains(&user.len()) || !user.chars().all(good) {
        let message = "A user name has 3 to 64 letters without accents, digits or . _ - @ +";
        return Err(Fault::Say(Problem::Invalid, message));
    }
    Ok(user.to_ascii_lowercase())
}

fn clean_device(device: &str) -> String {
    let device: String = device
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    match device.trim() {
        "" => "?".into(),
        device => device.into(),
    }
}

fn clean_lock(lock: &Lock) -> Result<(), Fault> {
    if !(32..=128).contains(&lock.auth.len()) || !(32..=512).contains(&lock.key.len()) {
        return Err(Fault::Say(Problem::Invalid, "These keys are not valid"));
    }
    Ok(())
}

fn kdf_text(kdf: &Kdf) -> Result<String, Fault> {
    if kdf.salt.len() > 64 {
        return Err(Fault::Say(Problem::Invalid, "These keys are not valid"));
    }
    serde_json::to_string(kdf).map_err(|e| Fault::Broken(e.to_string()))
}

fn begin_session(tx: &Transaction, account: i64, device: &str) -> Result<String, Fault> {
    let token = secret()?;
    tx.execute(
        "INSERT INTO sessions (account, token, device, created, used) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![account, hashed(&token), clean_device(device), now()],
    )?;
    Ok(token)
}

/// An account as the administrator sees it.
#[derive(Debug, PartialEq, Serialize)]
pub struct Row {
    pub user: String,
    pub bytes: u64,
    pub quota: u64,
    pub devices: u32,
    /// When a device last asked, in steps of a day.
    pub used: Option<i64>,
    /// Notes that are open to everybody who has the link.
    pub links: u32,
}

/// Bytes that the accounts may take together, with those that are still invited, and bytes that
/// the disk has for them.
pub struct Room {
    pub promised: u64,
    pub there: u64,
}

impl Cloud {
    /// Makes a new password for the admin page, and with that the page. The one before stops working.
    pub fn new_admin_password(&self) -> Result<String, Fault> {
        let password = secret()?;
        self.db.write(|tx| {
            let sql = "INSERT OR REPLACE INTO secrets VALUES ('admin', ?1)";
            tx.execute(sql, [hashed(&password)])?;
            Ok(password)
        })
    }

    /// Without a password there is no admin page.
    pub fn remove_admin_page(&self) -> Result<bool, Fault> {
        let sql = "DELETE FROM secrets WHERE name = 'admin'";
        self.db.write(|tx| Ok(tx.execute(sql, [])? > 0))
    }

    pub fn has_admin_page(&self) -> Result<bool, Fault> {
        let sql = "SELECT 1 FROM secrets WHERE name = 'admin'";
        self.db.read(|tx| Ok(tx.prepare_cached(sql)?.exists([])?))
    }

    pub fn is_admin(&self, password: &str) -> Result<bool, Fault> {
        let sql = "SELECT 1 FROM secrets WHERE name = 'admin' AND value = ?1";
        let password = [hashed(password)];
        self.db
            .read(|tx| Ok(tx.prepare_cached(sql)?.exists(password)?))
    }

    pub fn accounts(&self) -> Result<Vec<Row>, Fault> {
        self.db.read(|tx| {
            let mut all = tx.prepare(
                "SELECT user, bytes, coalesce(quota, ?1), count(sessions.id), max(used),
                    (SELECT count(*) FROM links WHERE links.account = accounts.id AND until > ?2)
                 FROM accounts LEFT JOIN sessions ON account = accounts.id
                 GROUP BY accounts.id ORDER BY user",
            )?;
            let all = all.query_map(params![self.config.quota, now()], |r| {
                Ok(Row {
                    user: r.get(0)?,
                    bytes: r.get(1)?,
                    quota: r.get(2)?,
                    devices: r.get(3)?,
                    used: r.get(4)?,
                    links: r.get(5)?,
                })
            })?;
            Ok(all.collect::<Result<_, _>>()?)
        })
    }

    /// Deletes an account and its notes. Its objects go with `clear_deleted_accounts`. Returns
    /// whether there was one.
    pub fn remove_user(&self, user: &str) -> Result<bool, Fault> {
        self.db.write(|tx| {
            let sql = "SELECT id FROM accounts WHERE user = ?1";
            let id = tx.query_row(sql, [user.to_ascii_lowercase()], |r| r.get(0));
            let id = id.optional()?;
            id.map(|id| remove_account(tx, id)).transpose()?;
            Ok(id.is_some())
        })
    }

    pub fn new_invite(&self) -> Result<String, Fault> {
        let code = secret()?[..24].to_string();
        self.db.write(|tx| {
            let sql = "INSERT INTO invites VALUES (?1, ?2)";
            tx.execute(sql, params![hashed(&code), now()])?;
            self.demand_room(tx)?;
            Ok(code)
        })
    }

    /// The names of the open invitations, and the days that they are still good.
    pub fn invites(&self) -> Result<Vec<(String, i64)>, Fault> {
        self.db.read(|tx| {
            let sql = format!(
                "SELECT {INVITE_NAME}, (created + ?1 - ?2) / 86400 FROM invites
                 WHERE created > ?2 - ?1 ORDER BY created"
            );
            let mut open = tx.prepare(&sql)?;
            let open = open.query_map([INVITE, now()], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(open.collect::<Result<_, _>>()?)
        })
    }

    /// Takes an invitation back, by its name or its code. Returns whether there was one.
    pub fn remove_invite(&self, invite: &str) -> Result<bool, Fault> {
        let sql = format!("DELETE FROM invites WHERE code = ?1 OR {INVITE_NAME} = ?2");
        let ask = params![hashed(invite), invite];
        self.db.write(|tx| Ok(tx.execute(&sql, ask)? > 0))
    }

    /// Returns whether there is such a user.
    pub fn set_quota(&self, user: &str, bytes: u64) -> Result<bool, Fault> {
        let user = &user.to_ascii_lowercase();
        self.db.write(|tx| {
            let sql = "SELECT coalesce(quota, ?2) FROM accounts WHERE user = ?1";
            let before = tx.query_row(sql, params![user, self.config.quota], |r| r.get(0));
            let Some(before): Option<u64> = before.optional()? else {
                return Ok(false);
            };
            let sql = "UPDATE accounts SET quota = ?2 WHERE user = ?1";
            tx.execute(sql, params![user, bytes])?;
            if bytes > before {
                self.demand_room(tx)?;
            }
            Ok(true)
        })
    }

    /// `None` if the notes are in S3, or the system does not tell. A tenth of the disk stays free
    /// for what is not counted: copies of the database, logs and other programs.
    pub fn room(&self, tx: &Transaction) -> Result<Option<Room>, Fault> {
        let (Store::Folder(folder), quota) = (&self.objects, self.config.quota) else {
            return Ok(None);
        };
        let sql = "SELECT total(max(bytes, coalesce(quota, ?1))) + ?1 *
                (SELECT count(*) FROM invites WHERE created > ?2), total(bytes) FROM accounts";
        let ask = params![quota, now() - INVITE];
        let numbers = |r: &rusqlite::Row| Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?));
        let (promised, used) = tx.query_row(sql, ask, numbers)?;
        Ok(free_space(folder).map(|free| Room {
            promised: promised as u64,
            there: ((free + used as u64) / 10 * 9).saturating_sub(RESERVE),
        }))
    }

    fn demand_room(&self, tx: &Transaction) -> Result<(), Fault> {
        match self.room(tx)? {
            Some(room) if room.promised > room.there => {
                let gb = |bytes: u64| bytes as f64 / f64::from(1 << 30);
                Err(Fault::Broken(format!(
                    "all accounts together could then need {:.1} GB, and the disk has {:.1} GB \
                     for them. Lower FREEINK_QUOTA_MB, and give more to those who need it with \
                     `quota`, take back an invitation, or use a larger disk",
                    gb(room.promised),
                    gb(room.there)
                )))
            }
            _ => Ok(()),
        }
    }

    pub fn register(&self, new: &Register) -> Result<SignedIn, Fault> {
        let user = clean_user(&new.user)?;
        clean_lock(&new.password)?;
        clean_lock(&new.recovery)?;
        let kdf = kdf_text(&new.kdf)?;
        self.db.write(|tx| {
            match self.config.registration {
                Registration::Open => {}
                Registration::Closed => {
                    let message = "This server takes no new accounts";
                    return Err(Fault::Say(Problem::SignIn, message));
                }
                // Before the name, so that nobody else can find out which ones there are.
                Registration::Invite => {
                    let sql = "DELETE FROM invites WHERE code = ?1 AND created > ?2";
                    let code = hashed(new.invite.as_deref().unwrap_or_default().trim());
                    if tx.execute(sql, params![code, now() - INVITE])? == 0 {
                        let message = "This server needs an invitation, and this one is not valid";
                        return Err(Fault::Say(Problem::SignIn, message));
                    }
                }
            }
            let added = tx.execute(
                "INSERT INTO accounts (user, created, kdf, password_auth, password_key,
                    recovery_auth, recovery_key, digest)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT DO NOTHING",
                params![
                    user,
                    now(),
                    kdf,
                    hashed(&new.password.auth),
                    new.password.key,
                    hashed(&new.recovery.auth),
                    new.recovery.key,
                    Digest::default().0
                ],
            )?;
            if added == 0 {
                return Err(Fault::Say(Problem::Taken, "This user name is taken"));
            }
            let account = tx.last_insert_rowid();
            // An invitation was counted before.
            if self.config.registration == Registration::Open && self.demand_room(tx).is_err() {
                let message = "This server has no space for new accounts";
                return Err(Fault::Say(Problem::SignIn, message));
            }
            Ok(SignedIn {
                token: begin_session(tx, account, &new.device)?,
                key: new.password.key.clone(),
            })
        })
    }

    /// A user that does not exist gets an answer, too, and always the same one.
    pub fn kdf(&self, user: &str) -> Result<Kdf, Fault> {
        let user = user.to_ascii_lowercase();
        self.db.read(|tx| {
            let sql = "SELECT kdf FROM accounts WHERE user = ?1";
            let kdf: Option<String> = tx.query_row(sql, [&user], |r| r.get(0)).optional()?;
            if let Some(kdf) = kdf {
                return serde_json::from_str(&kdf).map_err(|e| Fault::Broken(e.to_string()));
            }
            let sql = "SELECT value FROM secrets WHERE name = 'names'";
            let secret: Vec<u8> = tx.query_row(sql, [], |r| r.get(0))?;
            let mut mac = Hmac::<Sha256>::new_from_slice(&secret).expect("HMAC takes any key");
            mac.update(user.as_bytes());
            let random = Hash(mac.finalize().into_bytes().into());
            Ok(freeink_sync::crypto::kdf_with(&random.0[..16], new_kdf()))
        })
    }

    pub fn sign_in(&self, ask: &SignIn) -> Result<SignedIn, Fault> {
        let user = ask.user.to_ascii_lowercase();
        self.db.write(|tx| {
            let sql = "SELECT id FROM accounts WHERE user = ?1";
            let account: Option<i64> = tx.query_row(sql, [&user], |r| r.get(0)).optional()?;
            let key = match account {
                Some(account) => prove(tx, account, &ask.proof)?.map(|key| (account, key)),
                None => None,
            };
            let message = "The user name or the password is wrong";
            let (account, key) = key.ok_or(Fault::Say(Problem::SignIn, message))?;
            Ok(SignedIn {
                token: begin_session(tx, account, &ask.device)?,
                key,
            })
        })
    }

    pub fn caller(&self, token: &str) -> Result<Caller, Fault> {
        let token = hashed(token);
        let sql = "SELECT account, id, device, used FROM sessions WHERE token = ?1";
        let found = self.db.read(|tx| {
            let read = |r: &rusqlite::Row| {
                let caller = Caller {
                    account: r.get(0)?,
                    session: r.get(1)?,
                    device: r.get(2)?,
                    turn: Arc::default(),
                };
                Ok((caller, r.get::<_, i64>(3)?))
            };
            Ok(tx
                .prepare_cached(sql)?
                .query_row([token], read)
                .optional()?)
        })?;
        let message = "Sign in again";
        let found = found.filter(|(_, used)| *used > now() - SESSION);
        let (caller, used) = found.ok_or(Fault::Say(Problem::SignIn, message))?;
        if used < now() - DAY {
            self.db.write(|tx| {
                let sql = "UPDATE sessions SET used = ?2 WHERE id = ?1";
                Ok(tx.execute(sql, [caller.session, now()])?)
            })?;
        }
        Ok(caller)
    }

    /// For a request that took long.
    pub fn is_signed_in(&self, caller: &Caller) -> Result<(), Fault> {
        let sql = "SELECT 1 FROM sessions WHERE id = ?1 AND account = ?2";
        let ids = [caller.session, caller.account];
        let is_there = self
            .db
            .read(|tx| Ok(tx.prepare_cached(sql)?.exists(ids)?))?;
        let message = "Sign in again";
        is_there
            .then_some(())
            .ok_or(Fault::Say(Problem::SignIn, message))
    }

    pub fn account(&self, caller: &Caller) -> Result<Account, Fault> {
        self.db.read(|tx| {
            let mut sessions = tx.prepare(
                "SELECT id, device, created, used FROM sessions WHERE account = ?1 ORDER BY id",
            )?;
            let sessions = sessions.query_map([caller.account], |r| {
                Ok(Session {
                    id: r.get(0)?,
                    device: r.get(1)?,
                    created: r.get(2)?,
                    used: r.get(3)?,
                    current: r.get::<_, i64>(0)? == caller.session,
                })
            })?;
            let sessions = sessions.collect::<Result<_, _>>()?;
            let sql = "SELECT user, bytes, coalesce(quota, ?2) FROM accounts WHERE id = ?1";
            Ok(
                tx.query_row(sql, params![caller.account, self.config.quota], |r| {
                    Ok(Account {
                        user: r.get(0)?,
                        bytes: r.get(1)?,
                        quota: r.get(2)?,
                        sessions,
                    })
                })?,
            )
        })
    }

    pub fn end_session(&self, caller: &Caller, session: i64) -> Result<(), Fault> {
        self.db.write(|tx| {
            let sql = "DELETE FROM sessions WHERE account = ?1 AND id = ?2";
            match tx.execute(sql, [caller.account, session])? {
                0 => Err(Fault::Say(Problem::NotFound, "There is no such device")),
                _ => Ok(()),
            }
        })
    }

    pub fn set_locks(&self, caller: &Caller, new: &NewLocks) -> Result<(), Fault> {
        self.db.write(|tx| {
            demand(tx, caller, &new.proof)?;
            if let Some((kdf, lock)) = &new.password {
                clean_lock(lock)?;
                tx.execute(
                    "UPDATE accounts SET kdf = ?2, password_auth = ?3, password_key = ?4
                     WHERE id = ?1",
                    params![caller.account, kdf_text(kdf)?, hashed(&lock.auth), lock.key],
                )?;
            }
            if let Some(lock) = &new.recovery {
                clean_lock(lock)?;
                tx.execute(
                    "UPDATE accounts SET recovery_auth = ?2, recovery_key = ?3 WHERE id = ?1",
                    params![caller.account, hashed(&lock.auth), lock.key],
                )?;
            }
            if new.end_other_sessions {
                let sql = "DELETE FROM sessions WHERE account = ?1 AND id != ?2";
                tx.execute(sql, [caller.account, caller.session])?;
            }
            Ok(())
        })
    }

    pub fn delete_account(&self, caller: &Caller, ask: &DeleteAccount) -> Result<(), Fault> {
        self.db.write(|tx| {
            demand(tx, caller, &ask.proof)?;
            remove_account(tx, caller.account)
        })
    }
}

/// The encrypted account key, if the proof is right.
fn prove(tx: &Transaction, account: i64, proof: &Proof) -> Result<Option<String>, Fault> {
    let (sql, proof) = match proof {
        Proof::Password(p) => (
            "SELECT password_key FROM accounts WHERE id = ?1 AND password_auth = ?2",
            p,
        ),
        Proof::Recovery(p) => (
            "SELECT recovery_key FROM accounts WHERE id = ?1 AND recovery_auth = ?2",
            p,
        ),
    };
    let proof = params![account, hashed(proof)];
    Ok(tx.query_row(sql, proof, |r| r.get(0)).optional()?)
}

/// For what a stolen device must not do, although it is signed in.
pub fn demand(tx: &Transaction, caller: &Caller, proof: &Proof) -> Result<(), Fault> {
    match prove(tx, caller.account, proof)? {
        Some(_) => Ok(()),
        None => Err(Fault::Say(
            Problem::WrongProof,
            "The password or the code is wrong",
        )),
    }
}

/// Everything goes at once but the objects, which `upkeep` deletes next.
pub fn remove_account(tx: &Transaction, account: i64) -> Result<(), Fault> {
    let sql = "INSERT INTO removed (account, hash, at) VALUES (?1, NULL, ?2)";
    tx.execute(sql, [account, now()])?;
    tx.execute("DELETE FROM accounts WHERE id = ?1", [account])?;
    Ok(())
}
