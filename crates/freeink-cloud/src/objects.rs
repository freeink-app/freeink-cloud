//! Where the encrypted objects are: a folder or an S3 bucket.

use crate::Fault;
use freeink_sync::wire::Hash;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a signed request to S3 is good for.
const SIGNED: Duration = Duration::from_secs(15 * 60);

pub enum Store {
    Folder(PathBuf),
    S3(Box<S3>),
}

pub struct S3 {
    bucket: Bucket,
    credentials: Credentials,
    prefix: String,
    http: ureq::Agent,
}

/// The name of an object. The folder of an account can go as a whole.
pub fn name(account: i64, hash: &Hash) -> String {
    let hash = hash.to_string();
    format!("{account}/{}/{hash}", &hash[..2])
}

/// The object that has this name, in the store or in a backup. `None` for other files.
pub fn hash_of(name: &str) -> Option<Hash> {
    name.rsplit('/').next()?.parse().ok()
}

fn sync_folder(folder: &Path) -> io::Result<()> {
    // Windows has no such thing.
    if cfg!(unix) {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

fn failed(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("S3: {e}"))
}

impl Store {
    /// `s3://bucket/prefix`, with the usual variables `AWS_ENDPOINT_URL`, `AWS_REGION`,
    /// `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`. Anything else is a folder.
    pub fn open(place: &str) -> Result<Self, Fault> {
        Self::open_with(place, "")
    }

    /// A backup should be at another company, or at least not be open to the same key. So each of
    /// the variables can begin with `BACKUP_` for it.
    pub fn open_backup(place: &str) -> Result<Self, Fault> {
        Self::open_with(place, "BACKUP_")
    }

    fn open_with(place: &str, prefix: &str) -> Result<Self, Fault> {
        let Some(place) = place.strip_prefix("s3://") else {
            fs::create_dir_all(place)?;
            return Ok(Self::Folder(place.into()));
        };
        let need = |name: &str| {
            let read = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
            let value = read(&format!("{prefix}{name}")).or_else(|| read(name));
            value.ok_or_else(|| Fault::Broken(format!("{name} is not set")))
        };
        let (bucket, prefix) = place.split_once('/').unwrap_or((place, ""));
        let endpoint = need("AWS_ENDPOINT_URL")?.parse();
        let endpoint = endpoint.map_err(|_| Fault::Broken("AWS_ENDPOINT_URL is wrong".into()))?;
        let region = need("AWS_REGION").unwrap_or("auto".into());
        let bucket = Bucket::new(endpoint, UrlStyle::Path, bucket.to_string(), region);
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(10 * 60)))
            .http_status_as_error(false);
        Ok(Self::S3(Box::new(S3 {
            bucket: bucket.map_err(|e| Fault::Broken(format!("S3: {e}")))?,
            credentials: Credentials::new(
                need("AWS_ACCESS_KEY_ID")?,
                need("AWS_SECRET_ACCESS_KEY")?,
            ),
            prefix: match prefix.trim_matches('/') {
                "" => String::new(),
                prefix => format!("{prefix}/"),
            },
            http: config.build().into(),
        })))
    }

    /// Adds a file that is on the disk completely. When this returns, it survives a power cut.
    /// `take` moves the file if it can.
    pub fn put(&self, name: &str, from: &Path, take: bool) -> io::Result<()> {
        match self {
            Self::Folder(folder) => {
                let to = folder.join(name);
                let parent = to.parent().expect("a name has a folder");
                if !parent.is_dir() {
                    fs::create_dir_all(parent)?;
                    let above = parent.ancestors().take_while(|p| p.starts_with(folder));
                    above.skip(1).try_for_each(sync_folder)?;
                }
                if !(take && fs::rename(from, &to).is_ok()) {
                    let unfinished = to.with_extension("tmp");
                    fs::copy(from, &unfinished)?;
                    File::options().write(true).open(&unfinished)?.sync_all()?;
                    fs::rename(unfinished, &to)?;
                }
                sync_folder(parent)
            }
            Self::S3(s3) => {
                let key = format!("{}{name}", s3.prefix);
                let url = s3
                    .bucket
                    .put_object(Some(&s3.credentials), &key)
                    .sign(SIGNED);
                let answer = s3.http.put(url.as_str()).send(File::open(from)?);
                s3.done(answer).map(drop)
            }
        }
    }

    /// `None` if it is not there.
    pub fn get(&self, name: &str) -> io::Result<Option<Box<dyn Read + Send>>> {
        match self {
            Self::Folder(folder) => match File::open(folder.join(name)) {
                Ok(file) => Ok(Some(Box::new(file))),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            },
            Self::S3(s3) => {
                let key = format!("{}{name}", s3.prefix);
                let url = s3
                    .bucket
                    .get_object(Some(&s3.credentials), &key)
                    .sign(SIGNED);
                match s3.done(s3.http.get(url.as_str()).call()) {
                    Ok(answer) => Ok(Some(Box::new(answer.into_body().into_reader()))),
                    Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e),
                }
            }
        }
    }

    pub fn has(&self, name: &str) -> io::Result<bool> {
        match self {
            Self::Folder(folder) => folder.join(name).try_exists(),
            Self::S3(s3) => {
                let key = format!("{}{name}", s3.prefix);
                let url = s3
                    .bucket
                    .head_object(Some(&s3.credentials), &key)
                    .sign(SIGNED);
                match s3.done(s3.http.head(url.as_str()).call()) {
                    Ok(_) => Ok(true),
                    Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// One that is not there is no error.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let removed = match self {
            Self::Folder(folder) => fs::remove_file(folder.join(name)),
            Self::S3(s3) => {
                let key = format!("{}{name}", s3.prefix);
                let url = s3
                    .bucket
                    .delete_object(Some(&s3.credentials), &key)
                    .sign(SIGNED);
                s3.done(s3.http.delete(url.as_str()).call()).map(drop)
            }
        };
        match removed {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }

    /// Everything that begins with `folder/`.
    pub fn remove_all(&self, folder: &str) -> io::Result<()> {
        match self {
            Self::Folder(root) => match fs::remove_dir_all(root.join(folder)) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                removed => removed,
            },
            Self::S3(_) => self.list(folder, &mut |name, _| self.remove(name)),
        }
    }

    /// Calls `with` for every name that begins with `folder/`, and tells when it was written, in
    /// seconds since 1970.
    pub fn list(
        &self,
        folder: &str,
        with: &mut dyn FnMut(&str, i64) -> io::Result<()>,
    ) -> io::Result<()> {
        match self {
            Self::Folder(root) => walk(root, &root.join(folder), with),
            Self::S3(s3) => s3.list(&format!("{folder}/"), with),
        }
    }
}

fn walk(
    root: &Path,
    folder: &Path,
    with: &mut dyn FnMut(&str, i64) -> io::Result<()>,
) -> io::Result<()> {
    let files = match fs::read_dir(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    for file in files {
        let file = file?;
        if file.file_type()?.is_dir() {
            walk(root, &file.path(), with)?;
            continue;
        }
        let at = match file.metadata().and_then(|m| m.modified()) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            at => at?.duration_since(std::time::UNIX_EPOCH),
        };
        let path = file.path();
        let name = path.strip_prefix(root).expect("it is inside");
        let name: Vec<_> = name.iter().map(|part| part.to_string_lossy()).collect();
        with(&name.join("/"), at.map_or(0, |d| d.as_secs() as i64))?;
    }
    Ok(())
}

impl S3 {
    fn done(
        &self,
        answer: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> io::Result<ureq::http::Response<ureq::Body>> {
        let answer = answer.map_err(failed)?;
        match answer.status().as_u16() {
            200..300 => Ok(answer),
            404 => Err(ErrorKind::NotFound.into()),
            status => Err(failed(format!("status {status}"))),
        }
    }

    fn list(
        &self,
        folder: &str,
        with: &mut dyn FnMut(&str, i64) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut next: Option<String> = None;
        loop {
            let mut ask = self.bucket.list_objects_v2(Some(&self.credentials));
            ask.with_prefix(format!("{}{folder}", self.prefix));
            if let Some(token) = next.as_deref() {
                ask.with_continuation_token(token.to_string());
            }
            let answer = self.done(self.http.get(ask.sign(SIGNED).as_str()).call())?;
            let text = answer.into_body().read_to_string().map_err(failed)?;
            let list = rusty_s3::actions::ListObjectsV2::parse_response(&text).map_err(failed)?;
            for object in list.contents {
                if let Some(name) = object.key.strip_prefix(&self.prefix) {
                    // One without a time counts as new, so it is not taken for a stray.
                    let at = object.last_modified.as_deref().map_or(i64::MAX, seconds);
                    with(name, at)?;
                }
            }
            next = list.next_continuation_token;
            if next.is_none() {
                return Ok(());
            }
        }
    }
}

/// Of a time such as `2026-12-26T19:00:00.000Z`.
fn seconds(time: &str) -> i64 {
    let mut parts = time
        .split(|c: char| !c.is_ascii_digit())
        .map(|n| n.parse::<i64>().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    let (year, month, day) = (next(), next(), next());
    let (hour, minute, second) = (next(), next(), next());
    // Years that begin in March end with the leap day.
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    ((days * 24 + hour) * 60 + minute) * 60 + second
}

/// Bytes that are free on the disk of a folder, if the system tells.
pub fn free_space(folder: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let disk = rustix::fs::statvfs(folder).ok()?;
        Some(disk.f_bavail * disk.f_frsize)
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_s3_are_understood() {
        assert_eq!(seconds("1970-01-01T00:00:00.000Z"), 0);
        assert_eq!(seconds("2024-02-29T12:30:15.000Z"), 1_709_209_815);
        assert_eq!(seconds("2026-12-26T19:00:00Z"), 1_798_311_600);
    }
}
