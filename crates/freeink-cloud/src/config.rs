//! The settings, all from the environment. `.env.example` lists them.

use crate::DAY;
use freeink_sync::wire::Registration;
use std::net::SocketAddr;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Config {
    pub data: PathBuf,
    pub bind: SocketAddr,
    pub metrics_bind: Option<SocketAddr>,
    /// A folder, or `s3://bucket`.
    pub objects: String,
    pub registration: Registration,
    /// Bytes for one account, with its history.
    pub quota: u64,
    /// The address of a client is in `X-Forwarded-For`.
    pub behind_proxy: bool,
    pub backup_to: Option<String>,
    pub backup_every: i64,
    pub backup_keep: i64,
    pub retention: Retention,
    /// Whether users may share notes with everybody who has the link.
    pub links: bool,
    /// The web version is at `/app/`, so the page of a link leads there.
    pub web: bool,
}

/// How long old revisions stay, in seconds since they were replaced.
#[derive(Debug, Clone, Copy)]
pub struct Retention {
    pub every: i64,
    pub hourly: i64,
    pub daily: i64,
    /// Instead of the two before, for a Word file of more than 1 MB: every version is a whole file.
    pub large: i64,
    /// Of a deleted note.
    pub deleted: i64,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            every: DAY,
            hourly: 7 * DAY,
            daily: 90 * DAY,
            large: 14 * DAY,
            deleted: 30 * DAY,
        }
    }
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::read(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
    }

    pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let wrong = |name: &str, value: &str| format!("{name} cannot be \"{value}\"");
        let number = |name: &str, usual: i64| match get(name) {
            None => Ok(usual),
            Some(v) => (v.parse().ok().filter(|n| (0..=1_000_000_000).contains(n)))
                .ok_or_else(|| wrong(name, &v)),
        };
        let address = |name: &str| match get(name) {
            None => Ok(None),
            Some(v) => v.parse().map(Some).map_err(|_| wrong(name, &v)),
        };
        let switch = |name: &str, usual: bool| match get(name).as_deref() {
            None => Ok(usual),
            Some("on") => Ok(true),
            Some("off") => Ok(false),
            Some(other) => Err(wrong(name, other)),
        };
        let data = PathBuf::from(get("FREEINK_DATA").unwrap_or("data".into()));
        let objects = data.join("objects");
        let retention = Retention {
            every: number("FREEINK_KEEP_ALL_HOURS", 24)? * 60 * 60,
            hourly: number("FREEINK_KEEP_HOURLY_DAYS", 7)? * DAY,
            daily: number("FREEINK_KEEP_DAILY_DAYS", 90)? * DAY,
            large: number("FREEINK_KEEP_LARGE_DAYS", 14)? * DAY,
            deleted: number("FREEINK_KEEP_DELETED_DAYS", 30)? * DAY,
        };
        if retention.daily < retention.deleted || retention.daily < retention.hourly {
            return Err("FREEINK_KEEP_DAILY_DAYS must be the longest of the three".into());
        }
        Ok(Self {
            bind: address("FREEINK_BIND")?.unwrap_or(([127, 0, 0, 1], 8080).into()),
            metrics_bind: address("FREEINK_METRICS_BIND")?,
            objects: get("FREEINK_OBJECTS").unwrap_or(objects.to_string_lossy().into()),
            registration: match get("FREEINK_REGISTRATION").as_deref() {
                None | Some("invite") => Registration::Invite,
                Some("open") => Registration::Open,
                Some("closed") => Registration::Closed,
                Some(other) => return Err(wrong("FREEINK_REGISTRATION", other)),
            },
            quota: number("FREEINK_QUOTA_MB", 2048)? as u64 * 1024 * 1024,
            behind_proxy: number("FREEINK_BEHIND_PROXY", 0)? != 0,
            backup_to: get("FREEINK_BACKUP_TO"),
            backup_every: number("FREEINK_BACKUP_HOURS", 24)?.max(1) * 60 * 60,
            backup_keep: number("FREEINK_BACKUP_KEEP_DAYS", 35)? * DAY,
            retention,
            links: switch("FREEINK_LINKS", true)?,
            web: switch("FREEINK_WEB", false)?,
            data,
        })
    }

    /// Files that are not complete yet. What is left there goes when the server starts.
    pub fn incoming(&self) -> PathBuf {
        self.data.join("incoming")
    }

    /// A new name in that folder.
    pub fn new_file(&self) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(self.incoming())?;
        Ok(self.incoming().join(Uuid::new_v4().to_string()))
    }
}
