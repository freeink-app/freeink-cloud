//! What clients and servers say to each other. `docs/PROTOCOL.md` explains it.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use sha2::{Digest as _, Sha256};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

pub const PROTOCOL: u32 = 1;
/// The part of a note that holds its title and the order of its pages.
pub const MANIFEST: Uuid = Uuid::nil();
/// The largest object that a server takes.
pub const MAX_OBJECT: usize = 8 * 1024 * 1024;
pub const MAX_PARTS: usize = 1_000;
pub const MAX_OBJECTS: usize = 20_000;
/// The largest link: bytes of all its objects, and pages. Nobody opens a larger one either.
pub const MAX_LINK: u64 = 200 * 1024 * 1024;
pub const MAX_LINK_PAGES: usize = 2_000;

/// The SHA-256 of an object, which is also its name.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Hash {
    type Err = &'static str;

    /// Only lower case, so that an object has one name.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digit = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        let mut hash = [0; 32];
        if text.len() != 64 {
            return Err("not a SHA-256");
        }
        for (byte, pair) in hash.iter_mut().zip(text.as_bytes().chunks(2)) {
            let (high, low) = (digit(pair[0]), digit(pair[1]));
            *byte = high
                .zip(low)
                .map(|(h, l)| h << 4 | l)
                .ok_or("not a SHA-256")?;
        }
        Ok(Self(hash))
    }
}

impl Serialize for Hash {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Hash {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(from)?;
        text.parse().map_err(D::Error::custom)
    }
}

/// All newest revisions of an account in one number: their ids, combined with XOR. Two sides with
/// the same one have the same notes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Digest(pub Uuid);

impl Digest {
    /// Adds a revision, or takes it away again.
    pub fn flip(&mut self, rev: Uuid) {
        self.0 = Uuid::from_u128(self.0.as_u128() ^ rev.as_u128());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Registration {
    Open,
    Invite,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub version: String,
    /// The oldest and the newest protocol that it speaks.
    pub protocol: [u32; 2],
    pub registration: Registration,
    pub max_object: usize,
    /// How many seconds `changes` can wait for something new. Older servers do not.
    #[serde(default)]
    pub max_wait: u64,
    /// Nothing if the server has no links, because it is older or they are turned off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<LinkRules>,
}

/// Which links a server takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRules {
    /// After so many days a link may end.
    pub days: Vec<u32>,
    /// Bytes of all objects of a link.
    pub max_size: u64,
    pub max_pages: usize,
    /// So many links of an account at once.
    pub max_links: usize,
}

/// How a password becomes keys. The server keeps it for the next device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kdf {
    pub salt: String,
    pub memory_kib: u32,
    pub passes: u32,
}

/// One way into an account: the password or the recovery code.
#[derive(Clone, Serialize, Deserialize)]
pub struct Lock {
    /// Proves to the server that the user knows it.
    pub auth: String,
    /// The account key, encrypted with the other half.
    pub key: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Register {
    pub user: String,
    #[serde(default)]
    pub invite: Option<String>,
    pub kdf: Kdf,
    pub password: Lock,
    pub recovery: Lock,
    pub device: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AskKdf {
    pub user: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proof {
    Password(String),
    Recovery(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SignIn {
    pub user: String,
    pub proof: Proof,
    pub device: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SignedIn {
    pub token: String,
    /// The account key, encrypted for the proof that was given.
    pub key: String,
}

/// New ways into the account. One that is not here stays as it is.
#[derive(Clone, Serialize, Deserialize)]
pub struct NewLocks {
    /// A session alone must not lock the owner out: the device may be stolen.
    pub proof: Proof,
    #[serde(default)]
    pub password: Option<(Kdf, Lock)>,
    #[serde(default)]
    pub recovery: Option<Lock>,
    /// All other devices have to sign in again.
    #[serde(default)]
    pub end_other_sessions: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DeleteAccount {
    pub proof: Proof,
}

/// Notes of which only the newest version is to stay, and of deleted ones nothing.
#[derive(Clone, Serialize, Deserialize)]
pub struct Forget {
    pub proof: Proof,
    pub notes: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: i64,
    pub device: String,
    /// Seconds since 1970, as all times of a server.
    pub created: i64,
    pub used: i64,
    pub current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub user: String,
    pub bytes: u64,
    pub quota: u64,
    pub sessions: Vec<Session>,
}

/// Changes of one note. The server takes all of them or none.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Push {
    pub note: Uuid,
    /// From `Changes`. Numbers of another era mean nothing.
    pub era: Uuid,
    /// The client knows every change of this note up to here.
    pub seen: u64,
    pub parts: Vec<PushPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushPart {
    pub part: Uuid,
    /// Made by the client, and new for every content.
    pub rev: Uuid,
    /// The encrypted content. Without it, the part is deleted, and with the manifest the note.
    #[serde(default)]
    pub body: Vec<Hash>,
    /// Other objects that this revision needs, such as those of a PDF.
    #[serde(default)]
    pub files: Vec<Hash>,
    /// Only for the history: it lost a conflict.
    #[serde(default)]
    pub copy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pushed {
    pub seq: u64,
}

/// A revision as the server knows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub note: Uuid,
    pub part: Uuid,
    pub rev: Uuid,
    pub seq: u64,
    pub at: i64,
    pub device: String,
    /// Empty for one that deletes the part.
    pub body: Vec<Hash>,
    #[serde(default)]
    pub copy: bool,
}

/// The newest revisions of what changed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Changes {
    pub parts: Vec<Revision>,
    /// Ask again from here.
    pub seq: u64,
    /// Another one after the server came back from a backup. Then it may lack revisions that the
    /// client has, even if it has newer ones of the same parts.
    pub era: Uuid,
    /// Of the whole account. It only fits when there is no `more`.
    pub digest: Digest,
    pub more: bool,
}

/// A copy of a note for everybody who has the link. It takes the place of the one before.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutLink {
    /// When it is deleted, the link ends.
    pub note: Uuid,
    pub days: u32,
    pub parts: Vec<LinkPart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkPart {
    pub part: Uuid,
    pub rev: Uuid,
    pub body: Vec<Hash>,
    /// Only the server needs it, and does not tell it to others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Hash>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkUntil {
    pub until: i64,
}

/// A link of the account that has not ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub link: Uuid,
    pub note: Uuid,
    /// When its content was sent.
    pub at: i64,
    pub until: i64,
}

/// What somebody without an account gets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shared {
    pub parts: Vec<LinkPart>,
    pub until: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The note has changes that the client does not know.
    Conflict,
    /// Upload these objects first.
    MissingObjects,
    /// The client is ahead of the server, which was restored from a backup.
    Ahead,
    QuotaExceeded,
    /// The session has ended, or the user name or password is wrong.
    SignIn,
    /// Signed in, but this needs the password or the recovery code, too.
    WrongProof,
    NotFound,
    Taken,
    Invalid,
    TooLarge,
    TooManyRequests,
    UpdateRequired,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failure {
    pub error: Problem,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<Hash>,
}
