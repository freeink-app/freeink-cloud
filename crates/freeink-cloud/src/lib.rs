//! The FreeInk Cloud server. `docs/DESIGN.md` says why it is built this way.

pub mod accounts;
pub mod backup;
pub mod config;
pub mod db;
pub mod http;
pub mod limits;
pub mod news;
pub mod objects;
pub mod repair;
pub mod sync;
pub mod upkeep;

use config::Config;
use db::Db;
use freeink_sync::wire::{Hash, Problem};
use objects::{Store, free_space};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Below this much free space, only the database may still grow. Below half of it, only by what
/// makes room.
pub const RESERVE: u64 = 512 * 1024 * 1024;

/// Why a request was not done.
#[derive(Debug)]
pub enum Fault {
    /// The client can do something about it.
    Say(Problem, &'static str),
    Missing(Vec<Hash>),
    /// The server is to blame. Only its log says why.
    Broken(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Say(_, message) => f.write_str(message),
            Self::Missing(_) => f.write_str("Upload the missing objects first"),
            Self::Broken(why) => f.write_str(why),
        }
    }
}

impl From<rusqlite::Error> for Fault {
    fn from(e: rusqlite::Error) -> Self {
        Self::Broken(format!("database: {e}"))
    }
}

impl From<std::io::Error> for Fault {
    fn from(e: std::io::Error) -> Self {
        Self::Broken(format!("storage: {e}"))
    }
}

/// Everything the server works with.
pub struct Cloud {
    pub config: Config,
    pub db: Db,
    pub objects: Store,
    /// Held to write while objects are removed, and to read while one is added. So none goes that
    /// was just added again.
    pub removing: RwLock<()>,
    pub limits: limits::Limits,
    pub metrics: http::Metrics,
    pub news: news::News,
    /// When which note of which account was last written, for `thin_recent`.
    pub recent: Mutex<HashMap<(i64, Uuid), i64>>,
}

impl Cloud {
    /// Whether the server has less space than that left for anything. If the system does not tell,
    /// it has enough.
    pub fn has_less_than(&self, bytes: u64) -> bool {
        let objects = match &self.objects {
            Store::Folder(folder) => folder,
            Store::S3(_) => &self.config.data,
        };
        let mut places = [&self.config.data, objects].into_iter();
        places.any(|place| free_space(place).is_some_and(|free| free < bytes))
    }

    /// Opens the data folder for the server, which holds its lock.
    pub fn open(config: Config) -> Result<Self, Fault> {
        std::fs::create_dir_all(config.incoming())?;
        for left in std::fs::read_dir(config.incoming())? {
            std::fs::remove_file(left?.path())?; // of an upload that was interrupted
        }
        Self::open_beside(config)
    }

    /// Opens it for a command of the administrator. The server may be running.
    pub fn open_beside(config: Config) -> Result<Self, Fault> {
        Ok(Self {
            db: Db::open(&config.data)?,
            objects: Store::open(&config.objects)?,
            removing: RwLock::default(),
            limits: limits::Limits::default(),
            metrics: http::Metrics::default(),
            news: news::News::default(),
            recent: Mutex::default(),
            config,
        })
    }

    /// A new name for a file that is not complete yet.
    pub fn new_file(&self) -> PathBuf {
        self.config
            .incoming()
            .join(uuid::Uuid::new_v4().to_string())
    }
}

/// Seconds since 1970.
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}
