//! What the library of FreeInk does, in memory: every method of `Library` is one transaction.

use freeink_sync::Error;
use freeink_sync::client::{Change, Library, LocalNote, Position, Record};
use freeink_sync::content::{Common, FileRef, Reader};
use freeink_sync::wire::{Digest, MANIFEST};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct Note {
    pub version: u64,
    pub modified: i64,
    pub manifest: Value,
    pub pages: BTreeMap<Uuid, Value>,
}

#[derive(Default)]
pub struct State {
    pub notes: BTreeMap<Uuid, Note>,
    /// PDFs and Word files by their note and id.
    pub files: BTreeMap<(Uuid, String), Vec<u8>>,
    pub changed: BTreeMap<Uuid, BTreeSet<Uuid>>,
    pub records: BTreeMap<Uuid, Record>,
    pub synced: BTreeMap<(Uuid, Uuid), Common>,
    pub position: Position,
    refs: BTreeMap<String, FileRef>,
    staged: BTreeMap<String, Vec<u8>>,
    versions: u64,
    /// The program ends after so many steps, before or after the last one is written.
    pub crash_in: Option<(usize, bool)>,
}

impl State {
    /// The user or the program saves a note.
    pub fn save(&mut self, note: Uuid, parts: impl IntoIterator<Item = Uuid>) {
        self.versions += 1;
        let version = self.versions;
        self.notes.get_mut(&note).unwrap().version = version;
        self.changed.entry(note).or_default().extend(parts);
    }

    pub fn delete(&mut self, note: Uuid) {
        self.notes.remove(&note);
        self.changed.insert(note, [MANIFEST].into());
    }

    pub fn has_work(&self) -> bool {
        self.changed.values().any(|c| !c.is_empty()) || self.records.values().any(|r| r.has_work())
    }

    /// Tells whether the program ends here.
    fn crash(&mut self, written: bool) -> Result<(), Error> {
        if let Some((steps, after)) = &mut self.crash_in
            && *after == written
        {
            if *steps == 0 {
                self.crash_in = None;
                return Err(Error::Library("crash".into()));
            }
            *steps -= 1;
        }
        Ok(())
    }

    fn write(&mut self, id: Uuid, change: Change) {
        if change.keep_copy {
            let mut copy = self.notes[&id].clone();
            let title = copy.manifest["title"].as_str().unwrap_or_default();
            copy.manifest["title"] = json!(format!("{title} (other version)"));
            let new = Uuid::from_u128(id.as_u128() ^ u128::from(self.versions + 1));
            let parts: Vec<Uuid> = copy.pages.keys().copied().chain([MANIFEST]).collect();
            self.notes.insert(new, copy);
            let files = self.files.iter().filter(|((note, _), _)| *note == id);
            let files = files.map(|((_, file), bytes)| ((new, file.clone()), bytes.clone()));
            let files: Vec<_> = files.collect();
            self.files.extend(files);
            self.save(new, parts);
        }
        if change.delete {
            self.notes.remove(&id);
            self.changed.remove(&id);
        }
        for file in change.files {
            let staged = self.staged.remove(&file).expect("it was staged");
            self.files.insert((id, file), staged);
        }
        if !change.local.is_empty() {
            let note = self.notes.entry(id).or_default();
            note.modified = change.modified;
            for (part, doc) in change.local {
                match part {
                    MANIFEST => note.manifest = doc,
                    part => _ = note.pages.insert(part, doc),
                }
            }
            let named = page_ids(&note.manifest);
            note.pages.retain(|page, _| named.contains(page));
            assert_eq!(
                note.pages.len(),
                named.len(),
                "the manifest names a missing page"
            );
            self.save(id, []);
        }
        for (part, doc) in change.synced {
            match doc {
                Some(doc) => _ = self.synced.insert((id, part), doc),
                None => _ = self.synced.remove(&(id, part)),
            }
        }
        let changed = self.changed.entry(id).or_default();
        changed.extend(change.mark);
        changed.retain(|part| !change.unmark.contains(part));
        match change.record {
            Some(record) => _ = self.records.insert(id, record),
            None => _ = self.records.remove(&id),
        }
        let digest = self.position.digest.0;
        self.position.digest.flip(change.digest.0);
        assert!(digest == self.position.digest.0 || change.digest != Digest::default());
    }
}

pub fn page_ids(manifest: &Value) -> Vec<Uuid> {
    let pages = manifest["pages"].as_array().into_iter().flatten();
    pages
        .map(|p| p.as_str().unwrap().parse().unwrap())
        .collect()
}

/// The user goes on writing while the client works, so both have it.
#[derive(Clone, Default)]
pub struct Shared(pub Rc<RefCell<State>>);

impl Library for Shared {
    fn position(&self) -> Result<Position, Error> {
        Ok(self.0.borrow().position)
    }

    fn set_position(&mut self, position: Position) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        state.crash(false)?;
        state.position = position;
        state.crash(true)
    }

    fn recorded(&self) -> Result<Vec<Uuid>, Error> {
        Ok(self.0.borrow().records.keys().copied().collect())
    }

    fn waiting(&self) -> Result<Vec<Uuid>, Error> {
        let state = self.0.borrow();
        let changed = state.changed.iter().filter(|(_, parts)| !parts.is_empty());
        let work = state.records.iter().filter(|(_, r)| r.has_work());
        let all: BTreeSet<Uuid> = changed.map(|c| *c.0).chain(work.map(|w| *w.0)).collect();
        Ok(all.into_iter().collect())
    }

    fn record(&self, note: Uuid) -> Result<Record, Error> {
        Ok(self
            .0
            .borrow()
            .records
            .get(&note)
            .cloned()
            .unwrap_or_default())
    }

    fn local(&self, note: Uuid) -> Result<Option<LocalNote>, Error> {
        let state = self.0.borrow();
        Ok(state.notes.get(&note).map(|n| LocalNote {
            version: n.version,
            modified: n.modified,
            changed: state.changed.get(&note).cloned().unwrap_or_default(),
        }))
    }

    fn doc(&self, note: Uuid, part: Uuid) -> Result<Option<Value>, Error> {
        let state = self.0.borrow();
        let note = state.notes.get(&note);
        Ok(note.and_then(|n| match part {
            MANIFEST => Some(n.manifest.clone()),
            part => n.pages.get(&part).cloned(),
        }))
    }

    fn synced(&self, note: Uuid, part: Uuid) -> Result<Option<Common>, Error> {
        Ok(self.0.borrow().synced.get(&(note, part)).cloned())
    }

    fn file_size(&self, note: Uuid, file: &str) -> Result<Option<u64>, Error> {
        Ok(self
            .0
            .borrow()
            .files
            .get(&(note, file.into()))
            .map(|f| f.len() as u64))
    }

    fn read_file(&self, note: Uuid, file: &str, from: u64, len: usize) -> Result<Vec<u8>, Error> {
        let state = self.0.borrow();
        let file = state
            .files
            .get(&(note, file.into()))
            .ok_or(Error::Damaged("a file"))?;
        let from = from as usize;
        Ok(file[from..file.len().min(from + len)].to_vec())
    }

    fn file_ref(&self, file: &str) -> Result<Option<FileRef>, Error> {
        Ok(self.0.borrow().refs.get(file).cloned())
    }

    fn set_file_ref(&mut self, file: &str, to: &FileRef) -> Result<(), Error> {
        self.0.borrow_mut().refs.insert(file.into(), to.clone());
        Ok(())
    }

    fn staged(&self, file: &str) -> Result<u64, Error> {
        Ok(self
            .0
            .borrow()
            .staged
            .get(file)
            .map_or(0, |f| f.len() as u64))
    }

    fn stage(&mut self, file: &str, from: u64, bytes: &[u8]) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        state.crash(false)?;
        let staged = state.staged.entry(file.into()).or_default();
        staged.truncate(from as usize);
        assert_eq!(staged.len() as u64, from);
        staged.extend(bytes);
        Ok(())
    }

    fn apply(
        &mut self,
        note: Uuid,
        version: Option<Option<u64>>,
        change: Change,
    ) -> Result<bool, Error> {
        let mut state = self.0.borrow_mut();
        state.crash(false)?;
        let now = state.notes.get(&note).map(|n| n.version);
        if version.is_some_and(|version| version != now) {
            return Ok(false);
        }
        state.write(note, change);
        state.crash(true)?;
        Ok(true)
    }
}

/// A program that knows everything, or an older one that does not know stickers and glow.
#[derive(Clone, Default)]
pub struct Program {
    pub old: Rc<Cell<bool>>,
}

impl Reader for Program {
    fn page(&self, page: &Value) -> Option<Value> {
        let mut page = page.clone();
        if self.old.get() {
            if page.get("folded").is_some() {
                return None;
            }
            page.as_object_mut()?.remove("mood");
        }
        Some(page)
    }

    fn item(&self, item: &Value) -> Option<Value> {
        let mut item = item.clone();
        if self.old.get() {
            if item["type"] == "sticker" {
                return None;
            }
            item.as_object_mut()?.remove("glow");
        }
        Some(item)
    }
}
