//! Keeps the library of a program and the server the same.
//!
//! Everything that must survive a crash is in the library, and `Library::apply` writes it in one
//! step. So `sync` may end anywhere, with an error or with the program, and the next one goes on.

pub mod history;
pub(crate) mod pull;
mod push;
mod share;

use crate::Error;
use crate::api::{Api, Http};
use crate::content::{Common, Reader, pdf_of};
use crate::crypto::Key;
use crate::files::FileRef;
use crate::wire::{Digest, MANIFEST, Problem};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// How often to begin again when another device or the user is faster.
const TRIES: usize = 20;

/// How far this device is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub seq: u64,
    pub era: Uuid,
    pub digest: Digest,
}

/// A note as the program has it now.
#[derive(Debug, Clone, Default)]
pub struct LocalNote {
    /// Another number after every save.
    pub version: u64,
    pub modified: i64,
    /// The pages, and `MANIFEST`, that were saved or in `Change::mark`, and not in
    /// `Change::unmark` since.
    pub changed: BTreeSet<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub rev: Uuid,
    /// Later revisions have higher numbers, also after a server came back from a backup.
    pub seq: u64,
    pub deleted: bool,
}

/// What was sent, or will be, under this revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sending {
    pub part: Uuid,
    pub rev: Uuid,
    /// `None` deletes the part.
    pub content: Option<Common>,
    pub modified: i64,
    pub copy: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    /// What the client had seen when it made this push.
    pub era: Uuid,
    pub seen: u64,
    pub parts: Vec<Sending>,
}

/// What the client remembers of a note. The library keeps it as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The revision of each part that the library has or had.
    pub known: BTreeMap<Uuid, Known>,
    /// A push whose answer has not come yet.
    pub pending: Option<Pending>,
    /// Versions that lost a conflict, for the history.
    pub copies: Vec<(Uuid, Value)>,
    /// The note on the server could not be read, so it stays as it is here, and nothing is sent.
    /// Holds the version of the program that is too old for it, or nothing if it is damaged there.
    pub stuck: Option<String>,
    /// The version of the program that did not know everything in the note.
    pub partly_read_by: Option<String>,
}

impl Record {
    /// Whether there is something to send, apart from what changed.
    pub fn has_work(&self) -> bool {
        self.pending.is_some() || !self.copies.is_empty()
    }
}

/// One step, written at once or not at all.
#[derive(Debug, Clone, Default)]
pub struct Change {
    /// The new record, or `None` to forget the note.
    pub record: Option<Record>,
    /// Combine it with the digest of `Position`.
    pub digest: Digest,
    /// First put the note as it is into another one, "(other version)".
    pub keep_copy: bool,
    /// Delete the note of the program. Its record stays.
    pub delete: bool,
    /// Pages and manifest for the program, as JSON: a whole note is here, and parsed ink takes 20
    /// times the memory. Pages that the new manifest does not name are deleted.
    pub local: Vec<(Uuid, String)>,
    /// What to return from `Library::synced`.
    pub synced: Vec<(Uuid, Option<Common<String>>)>,
    pub modified: i64,
    pub mark: Vec<Uuid>,
    pub unmark: Vec<Uuid>,
    /// Files from `Library::stage` that the note needs now.
    pub files: Vec<String>,
}

impl Change {
    /// `fetch_files` then gets the file that the part names.
    fn show(&mut self, part: Uuid, doc: &Value) {
        let file = match part {
            MANIFEST => doc.get("word").and_then(Value::as_str),
            _ => pdf_of(doc),
        };
        self.files.extend(file.map(String::from));
        self.local.push((part, doc.to_string()));
    }
}

/// The notes of the program. An error ends `sync`, and nothing is lost.
pub trait Library {
    fn position(&self) -> Result<Position, Error>;
    fn set_position(&mut self, position: Position) -> Result<(), Error>;
    /// Every note that has a record.
    fn recorded(&self) -> Result<Vec<Uuid>, Error>;
    /// Recorded notes that were `stuck` or `partly_read_by` another version of the program.
    fn revisit(&self, _program: &str) -> Result<Vec<Uuid>, Error> {
        self.recorded()
    }
    /// Notes with something in `LocalNote::changed`, and those whose record `has_work`. If the
    /// program deletes a note, its `MANIFEST` counts as changed, and nothing else.
    fn waiting(&self) -> Result<Vec<Uuid>, Error>;
    fn record(&self, note: Uuid) -> Result<Record, Error>;
    /// `None` if the program does not have it.
    fn local(&self, note: Uuid) -> Result<Option<LocalNote>, Error>;
    /// A page without its `id`, which is `part`. Or for `MANIFEST` the `title`, when it was
    /// `created`, the ids of its `pages` in their order, and the id of its `word` file.
    /// A field that the manifest leaves out is one that the program does not know, so it says
    /// `null` where there is nothing.
    fn doc(&self, note: Uuid, part: Uuid) -> Result<Option<Value>, Error>;
    /// The part as it was when both sides last had the same.
    fn synced(&self, note: Uuid, part: Uuid) -> Result<Option<Common>, Error>;
    /// The size of a PDF or Word file.
    fn file_size(&self, note: Uuid, file: &str) -> Result<Option<u64>, Error>;
    fn read_file(&self, note: Uuid, file: &str, from: u64, len: usize) -> Result<Vec<u8>, Error>;
    /// Where the server has a file. Its content never changes, so this stays true until the server
    /// is set back.
    fn file_ref(&self, file: &str) -> Result<Option<FileRef>, Error>;
    fn set_file_ref(&mut self, file: &str, to: Option<&FileRef>) -> Result<(), Error>;
    /// How much of a file is here from an earlier download.
    fn staged(&self, file: &str) -> Result<u64, Error>;
    fn stage(&mut self, file: &str, from: u64, bytes: &[u8]) -> Result<(), Error>;
    /// Returns false, and changes nothing, if the note does not have this `version` any more:
    /// `Some(None)` means that it must not be there. `None` fits always.
    fn apply(
        &mut self,
        note: Uuid,
        version: Option<Option<u64>>,
        change: Change,
    ) -> Result<bool, Error>;
}

/// What the user may want to know.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Notes in which two versions could not be brought together completely.
    pub conflicts: BTreeSet<Uuid>,
    /// Notes that need a newer FreeInk.
    pub too_new: BTreeSet<Uuid>,
    /// Notes that are damaged on the server.
    pub damaged: BTreeSet<Uuid>,
    /// Why some notes were not sent, while the others were.
    pub problem: Option<Error>,
}

pub struct Client<'a, L, H> {
    pub library: &'a mut L,
    pub api: &'a mut Api<H>,
    pub reader: &'a dyn Reader,
    /// The account key.
    pub key: &'a Key,
    /// The version of the program, for `Record::stuck`.
    pub program: &'a str,
}

impl Report {
    /// A problem with one note must not stop the others.
    fn keep<T>(&mut self, result: Result<T, Error>) -> Result<Option<T>, Error> {
        match result {
            Err(e) if push::is_refusal(&e) => {
                self.problem.get_or_insert(e);
                Ok(None)
            }
            result => result.map(Some),
        }
    }
}

fn is(error: &Error, problem: Problem) -> bool {
    matches!(error, Error::Refused(p, ..) if *p == problem)
}

/// Something changed meanwhile. `sync` then begins again.
fn try_again() -> Error {
    Error::Refused(Problem::Conflict, "Try again".into(), Vec::new())
}

impl<L: Library, H: Http> Client<'_, L, H> {
    /// Brings changes in both directions.
    pub fn sync(&mut self) -> Result<Report, Error> {
        let mut report = Report::default();
        // What was sent before a crash comes first: it may have arrived.
        for note in self.library.waiting()? {
            let sent = self.finish_push(note);
            report.keep(sent)?;
        }
        for note in self.library.revisit(self.program)? {
            let record = self.library.record(note)?;
            if record.partly_read_by.is_some_and(|by| by != self.program) {
                self.show_again(note)?;
            }
            if record.stuck.is_some_and(|by| by != self.program) {
                self.receive(note, &[], &mut report)?;
            }
        }
        for _ in 0..TRIES {
            match self.pull(&mut report) {
                // What was new a moment ago is not any more, or is even thinned out already.
                Err(e) if is(&e, Problem::Conflict) || is(&e, Problem::NotFound) => continue,
                pulled => pulled?,
            }
            let mut again = false;
            for note in self.library.waiting()? {
                let pushed = self.push(note);
                again |= report.keep(pushed)? == Some(false);
            }
            if !again {
                return Ok(report);
            }
        }
        Err(Error::Offline("other devices are busy".into()))
    }
}

impl<L: Library, H: Http> Client<'_, L, H> {
    fn apply(
        &mut self,
        note: Uuid,
        version: Option<Option<u64>>,
        mut change: Change,
    ) -> Result<bool, Error> {
        if let Some(record) = &mut change.record {
            let mut pending = record.pending.iter().flat_map(|pending| &pending.parts);
            let mut synced = change.synced.iter();
            if pending.any(|s| s.content.as_ref().is_some_and(|c| c.read.is_some()))
                || synced.any(|(_, common)| common.as_ref().is_some_and(|c| c.read.is_some()))
            {
                record.partly_read_by.get_or_insert(self.program.into());
            }
        }
        self.library.apply(note, version, change)
    }

    /// Applies a change that counts parts as changed again. If the user has deleted the note, only
    /// that is left to send: nothing would ever take the marks of its pages away.
    fn apply_again(&mut self, note: Uuid, change: Change) -> Result<(), Error> {
        loop {
            let local = self.library.local(note)?;
            let mut change = change.clone();
            if local.is_none() {
                change.mark = vec![MANIFEST];
            }
            if self.apply(note, Some(local.map(|l| l.version)), change)? {
                return Ok(());
            }
        }
    }
}

pub(crate) fn page_ids(manifest: &Value) -> Vec<Uuid> {
    let pages = manifest.get("pages").and_then(Value::as_array);
    let ids = pages.into_iter().flatten().filter_map(Value::as_str);
    ids.filter_map(|id| id.parse().ok()).collect()
}
