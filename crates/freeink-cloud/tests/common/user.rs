//! A user who talks to the server without the help of the client.

use super::Server;
use freeink_cloud::sync::{BLOCK, ROW};
use freeink_sync::Error;
use freeink_sync::api::Api;
use freeink_sync::wire::*;
use uuid::Uuid;

pub const DAY: i64 = 24 * 60 * 60;

/// One user with one device. The server cares for bytes only, so nothing is encrypted here.
pub struct User<'a> {
    pub api: Api<&'a Server>,
    pub seen: u64,
}

impl<'a> User<'a> {
    pub fn new(server: &'a Server, name: &str) -> Self {
        let mut api = server.api();
        let lock = |text: &str| Lock {
            auth: format!("{name} {text} {}", "x".repeat(32)),
            key: "k".repeat(40),
        };
        let register = Register {
            user: name.into(),
            invite: None,
            kdf: freeink_sync::crypto::new_kdf(),
            password: lock("password"),
            recovery: lock("recovery"),
            device: "test".into(),
        };
        let body = serde_json::to_vec(&register).unwrap();
        let (status, answer) = server.send("POST", "/v1/accounts", None, body);
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&answer));
        let done: SignedIn = serde_json::from_slice(&answer).unwrap();
        api.token = Some(done.token);
        Self { api, seen: 0 }
    }

    pub fn part(&mut self, part: Uuid, content: &str) -> PushPart {
        self.api.put(content.into()).unwrap();
        PushPart {
            part,
            rev: Uuid::new_v4(),
            body: vec![Hash::of(content.as_bytes())],
            files: Vec::new(),
            copy: false,
        }
    }

    pub fn push(&mut self, note: Uuid, parts: Vec<PushPart>) -> Result<Push, Error> {
        let push = Push {
            note,
            era: self.api.changes(0)?.era,
            seen: self.seen,
            parts,
        };
        self.seen = self.api.push(&push)?.seq;
        Ok(push)
    }

    pub fn write(&mut self, note: Uuid, part: Uuid, content: &str) {
        let part = self.part(part, content);
        self.push(note, vec![part]).unwrap();
    }

    pub fn history(&mut self, note: Uuid, part: Uuid) -> Vec<String> {
        let all = self.api.history(note, part).unwrap();
        let mut read = |r: Revision| String::from_utf8(self.api.get(r.body[0]).unwrap()).unwrap();
        all.into_iter().map(&mut read).collect()
    }
}

/// What small objects, and revisions with their objects, count.
pub fn space(objects: u64, rows: u64) -> u64 {
    objects * BLOCK + rows * ROW
}

pub fn deleted(part: Uuid) -> PushPart {
    PushPart {
        part,
        rev: Uuid::new_v4(),
        body: Vec::new(),
        files: Vec::new(),
        copy: false,
    }
}

/// Of a `User`, who has a password as simple as this.
pub fn proof(name: &str) -> Proof {
    Proof::Password(format!("{name} password {}", "x".repeat(32)))
}

pub fn json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap()
}

#[track_caller]
pub fn refused<T: std::fmt::Debug>(result: Result<T, Error>, problem: Problem) {
    match result {
        Err(Error::Refused(p, ..)) if p == problem => {}
        other => panic!("{problem:?} expected, and not {other:?}"),
    }
}
