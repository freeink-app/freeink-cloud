//! The requests of the protocol. A program only brings a function that sends one.

use crate::Error;
use crate::crypto::{
    Key, new_recovery_code, password_key, password_lock, recovery_key, recovery_lock,
};
use crate::wire::*;
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

pub struct Request<'a> {
    pub method: &'static str,
    /// Begins with `/v1/`.
    pub path: String,
    /// For the header `Authorization: Bearer …`.
    pub token: Option<&'a str>,
    pub body: Vec<u8>,
}

pub trait Http {
    /// Returns the status and the body, or why there was no answer.
    fn send(&mut self, request: Request) -> Result<(u16, Vec<u8>), String>;
}

pub struct Api<H> {
    pub http: H,
    pub token: Option<String>,
}

/// A new or opened account. `key` and `token` must stay on this device.
pub struct Access {
    pub token: String,
    pub key: Key,
}

/// What only the owner of an account knows.
#[derive(Clone, Copy)]
pub enum Secret<'a> {
    Password(&'a str),
    RecoveryCode(&'a str),
}

impl<H: Http> Api<H> {
    pub fn new(http: H, token: Option<String>) -> Self {
        Self { http, token }
    }

    fn bytes(
        &mut self,
        method: &'static str,
        path: String,
        body: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        let token = self.token.as_deref();
        let request = Request {
            method,
            path,
            token,
            body,
        };
        let (status, body) = self.http.send(request).map_err(Error::Offline)?;
        if (200..300).contains(&status) {
            return Ok(body);
        }
        // A proxy in front of the server answers with a page of its own.
        let failure = serde_json::from_slice::<Failure>(&body);
        Err(failure.map_or_else(|_| Error::Offline(format!("status {status}")), Error::from))
    }

    fn ask<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        path: String,
        question: &impl Serialize,
    ) -> Result<T, Error> {
        let question = match method {
            "GET" => Vec::new(),
            _ => serde_json::to_vec(question).expect("messages are JSON"),
        };
        let answer = self.bytes(method, path, question)?;
        serde_json::from_slice(&answer).map_err(|_| Error::Damaged("the answer of the server"))
    }

    pub fn server(&mut self) -> Result<ServerInfo, Error> {
        self.ask("GET", "/v1/server".into(), &())
    }

    /// Returns the recovery code, too. It is shown once, and nobody else knows it.
    pub fn register(
        &mut self,
        user: &str,
        password: &str,
        invite: Option<String>,
        device: &str,
    ) -> Result<(Access, String), Error> {
        let (key, code) = (Key::random(), new_recovery_code());
        let (kdf, lock) = password_lock(password, &key)?;
        let register = Register {
            user: user.into(),
            invite,
            kdf,
            password: lock,
            recovery: recovery_lock(&code, &key)?,
            device: device.into(),
        };
        let done: SignedIn = self.ask("POST", "/v1/accounts".into(), &register)?;
        self.token = Some(done.token.clone());
        Ok((
            Access {
                token: done.token,
                key,
            },
            code,
        ))
    }

    fn password_key(&mut self, user: &str, password: &str) -> Result<Key, Error> {
        let kdf: Kdf = self.ask("POST", "/v1/kdf".into(), &AskKdf { user: user.into() })?;
        password_key(password, &kdf)
    }

    fn enter(&mut self, user: &str, device: &str, key: Key, proof: Proof) -> Result<Access, Error> {
        let sign_in = SignIn {
            user: user.into(),
            proof,
            device: device.into(),
        };
        let done: SignedIn = self.ask("POST", "/v1/sessions".into(), &sign_in)?;
        let key = key.unlock(&done.key)?;
        self.token = Some(done.token.clone());
        Ok(Access {
            token: done.token,
            key,
        })
    }

    pub fn sign_in(&mut self, user: &str, password: &str, device: &str) -> Result<Access, Error> {
        let key = self.password_key(user, password)?;
        let proof = Proof::Password(key.auth());
        self.enter(user, device, key, proof)
    }

    /// With the recovery code. Set a new password next.
    pub fn recover(&mut self, user: &str, code: &str, device: &str) -> Result<Access, Error> {
        let key = recovery_key(code)?;
        let proof = Proof::Recovery(key.auth());
        self.enter(user, device, key, proof)
    }

    fn prove(&mut self, user: &str, secret: Secret) -> Result<Proof, Error> {
        Ok(match secret {
            Secret::Password(password) => {
                Proof::Password(self.password_key(user, password)?.auth())
            }
            Secret::RecoveryCode(code) => Proof::Recovery(recovery_key(code)?.auth()),
        })
    }

    /// `end_other_sessions` is for a device that was stolen, or a password that somebody knows.
    pub fn set_password(
        &mut self,
        user: &str,
        secret: Secret,
        password: &str,
        account: &Key,
        end_other_sessions: bool,
    ) -> Result<(), Error> {
        let locks = NewLocks {
            proof: self.prove(user, secret)?,
            password: Some(password_lock(password, account)?),
            recovery: None,
            end_other_sessions,
        };
        self.ask("PUT", "/v1/account/locks".into(), &locks)
    }

    /// The old code stops working.
    pub fn renew_recovery_code(
        &mut self,
        user: &str,
        secret: Secret,
        account: &Key,
    ) -> Result<String, Error> {
        let code = new_recovery_code();
        let locks = NewLocks {
            proof: self.prove(user, secret)?,
            password: None,
            recovery: Some(recovery_lock(&code, account)?),
            end_other_sessions: false,
        };
        self.ask::<()>("PUT", "/v1/account/locks".into(), &locks)?;
        Ok(code)
    }

    pub fn account(&mut self) -> Result<Account, Error> {
        self.ask("GET", "/v1/account".into(), &())
    }

    pub fn delete_account(&mut self, user: &str, secret: Secret) -> Result<(), Error> {
        let proof = self.prove(user, secret)?;
        self.ask("DELETE", "/v1/account".into(), &DeleteAccount { proof })
    }

    pub fn end_session(&mut self, id: i64) -> Result<(), Error> {
        self.ask("DELETE", format!("/v1/sessions/{id}"), &())
    }

    pub fn changes(&mut self, after: u64) -> Result<Changes, Error> {
        self.ask("GET", format!("/v1/changes?after={after}"), &())
    }

    /// The same, but if nothing is new, the answer comes when something is, or after so many
    /// seconds. Not more than `ServerInfo::max_wait`, or `after` may be asked for again and again.
    pub fn wait_for_changes(&mut self, after: u64, seconds: u64) -> Result<Changes, Error> {
        let path = format!("/v1/changes?after={after}&wait={seconds}");
        self.ask("GET", path, &())
    }

    /// The newest revision of every part of a note.
    pub fn note(&mut self, note: Uuid) -> Result<Vec<Revision>, Error> {
        self.ask("GET", format!("/v1/notes/{note}"), &())
    }

    /// The revisions of a part that the server still has, newest first.
    pub fn history(&mut self, note: Uuid, part: Uuid) -> Result<Vec<Revision>, Error> {
        self.ask("GET", format!("/v1/notes/{note}/{part}"), &())
    }

    /// Frees the space of deleted notes at once, and that of old versions of the others. Nobody can
    /// bring them back.
    pub fn forget(&mut self, user: &str, secret: Secret, notes: &[Uuid]) -> Result<(), Error> {
        let proof = self.prove(user, secret)?;
        for some in notes.chunks(MAX_PARTS) {
            let forget = Forget {
                proof: proof.clone(),
                notes: some.into(),
            };
            self.ask::<()>("POST", "/v1/notes/forget".into(), &forget)?;
        }
        Ok(())
    }

    /// Which of these revisions the server does not have.
    pub fn unknown(&mut self, revs: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        let mut unknown = Vec::new();
        for some in revs.chunks(MAX_OBJECTS) {
            unknown.extend(self.ask::<Vec<Uuid>>("POST", "/v1/revisions/unknown".into(), &some)?);
        }
        Ok(unknown)
    }

    /// Which of these objects the server does not have.
    pub fn missing(&mut self, objects: &[Hash]) -> Result<Vec<Hash>, Error> {
        let mut missing = Vec::new();
        for some in objects.chunks(MAX_OBJECTS) {
            missing.extend(self.ask::<Vec<Hash>>("POST", "/v1/objects/missing".into(), &some)?);
        }
        Ok(missing)
    }

    pub fn put(&mut self, object: Vec<u8>) -> Result<(), Error> {
        let path = format!("/v1/objects/{}", Hash::of(&object));
        self.bytes("PUT", path, object).map(drop)
    }

    pub fn get(&mut self, object: Hash) -> Result<Vec<u8>, Error> {
        self.object(format!("/v1/objects/{object}"), object)
    }

    fn object(&mut self, path: String, object: Hash) -> Result<Vec<u8>, Error> {
        let bytes = self.bytes("GET", path, Vec::new())?;
        if Hash::of(&bytes) != object {
            return Err(Error::Damaged("an object from the server"));
        }
        Ok(bytes)
    }

    pub fn push(&mut self, push: &Push) -> Result<Pushed, Error> {
        self.ask("POST", "/v1/push".into(), push)
    }

    /// The links of the account that have not ended, the oldest content first.
    pub fn links(&mut self) -> Result<Vec<LinkInfo>, Error> {
        self.ask("GET", "/v1/links".into(), &())
    }

    pub fn put_link(&mut self, link: Uuid, new: &PutLink) -> Result<LinkUntil, Error> {
        self.ask("PUT", format!("/v1/links/{link}"), new)
    }

    /// Ends a link for everybody, at once and for good.
    pub fn end_link(&mut self, link: Uuid) -> Result<(), Error> {
        self.ask("DELETE", format!("/v1/links/{link}"), &())
    }

    /// What a link of anybody shows.
    pub fn shared(&mut self, link: Uuid) -> Result<Shared, Error> {
        self.ask("GET", format!("/v1/shared/{link}"), &())
    }

    pub fn shared_object(&mut self, link: Uuid, object: Hash) -> Result<Vec<u8>, Error> {
        self.object(format!("/v1/shared/{link}/{object}"), object)
    }
}
