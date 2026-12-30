//! What the library of FreeInk does, in memory: every method of `Library` is one transaction.
//! With a `Disk` it also compares all answers with those of the real one.

use super::disk::Disk;
use freeink_sync::Error;
use freeink_sync::client::{Change, Library, LocalNote, Position, Record};
use freeink_sync::content::{Common, Reader, pdf_of};
use freeink_sync::crypto::Key;
use freeink_sync::files::FileRef;
use freeink_sync::merge::same;
use freeink_sync::wire::{Digest, MANIFEST};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use uuid::Uuid;

fn parse(json: &str) -> Value {
    serde_json::from_str(json).unwrap()
}

#[derive(Debug, Clone, Default, PartialEq)]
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
    pub disk: Option<Disk>,
}

impl State {
    /// The program saves a note, and drops the files that it does not show any more.
    pub fn save(&mut self, id: Uuid, parts: impl IntoIterator<Item = Uuid>) {
        // A program that knows no folders takes the field away, whatever it saves.
        self.touch(id, parts.into_iter().chain([MANIFEST]));
        let note = &self.notes[&id];
        let used: BTreeSet<&str> = files_of(note).collect();
        self.files
            .retain(|(note, file), _| *note != id || used.contains(&**file));
        if let Some(disk) = &self.disk {
            disk.save(id, note, &self.files);
        }
    }

    fn touch(&mut self, note: Uuid, parts: impl IntoIterator<Item = Uuid>) {
        self.versions += 1;
        // Never one of the numbers of the disk.
        let version = self.versions | 1 << 40;
        self.notes.get_mut(&note).unwrap().version = version;
        self.changed.entry(note).or_default().extend(parts);
    }

    pub fn delete(&mut self, id: Uuid) {
        self.notes.remove(&id);
        self.files.retain(|(note, _), _| *note != id);
        self.changed.insert(id, [MANIFEST].into());
        if let Some(disk) = &self.disk {
            disk.delete(id);
        }
    }

    pub fn doc(&self, id: Uuid, part: Uuid) -> Option<Value> {
        let note = self.notes.get(&id)?;
        if part != MANIFEST {
            return note.pages.get(&part).cloned();
        }
        let mut manifest = note.manifest.clone();
        let sent = self.synced.get(&(id, MANIFEST));
        let sent = sent.and_then(|both| both.doc.get("folder").cloned());
        let folder = match manifest.as_object_mut().unwrap().remove("folder") {
            // Only told if there was something else before.
            Some(Value::Null) => sent.map(|_| Value::Null),
            None => sent, // this program knows no folders
            folder => folder,
        };
        if let Some(folder) = folder {
            manifest["folder"] = folder;
        }
        Some(manifest)
    }

    /// The program is replaced by one that knows folders.
    pub fn update(&mut self) {
        for (id, note) in &mut self.notes {
            let sent = self.synced.get(&(*id, MANIFEST));
            let sent = sent.and_then(|both| both.doc.get("folder"));
            if let (None, Some(folder)) = (note.manifest.get("folder"), sent) {
                note.manifest["folder"] = folder.clone();
            }
        }
        self.disk.iter().for_each(Disk::update);
    }

    /// The user turns the cloud off, and on again with another account.
    pub fn change_account(&mut self, key: &Key) {
        self.records.clear();
        self.synced.clear();
        self.refs.clear();
        self.staged.clear();
        self.position = Position::default();
        let notes = self.notes.iter();
        let all = notes.map(|(id, n)| (*id, n.pages.keys().copied().chain([MANIFEST]).collect()));
        self.changed = all.collect();
        if let Some(disk) = &mut self.disk {
            disk.change_account(key);
        }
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
        let word = |note: Option<&Note>| Some(note?.manifest["word"].as_str()?.to_string());
        let old_word = word(self.notes.get(&id));
        if change.keep_copy {
            let mut copy = self.notes[&id].clone();
            let title = copy.manifest["title"].as_str().unwrap_or_default();
            copy.manifest["title"] = json!(format!("{title} (other version)"));
            let new = Uuid::from_u128(id.as_u128() ^ u128::from(self.versions + 1));
            let there = self.disk.iter().flat_map(Disk::ids);
            let mut there = there.filter(|note| *note != id && !self.notes.contains_key(note));
            let new = there.next().unwrap_or(new);
            let parts: Vec<Uuid> = copy.pages.keys().copied().chain([MANIFEST]).collect();
            self.notes.insert(new, copy);
            let files = self.files.iter().filter(|((note, _), _)| *note == id);
            let files = files.map(|((_, file), bytes)| ((new, file.clone()), bytes.clone()));
            let files: Vec<_> = files.collect();
            self.files.extend(files);
            self.touch(new, parts);
        }
        if change.delete {
            self.notes.remove(&id);
            self.files.retain(|(note, _), _| *note != id);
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
                let doc = parse(&doc);
                match part {
                    MANIFEST => {
                        note.manifest = doc;
                        let folder = note.manifest["folder"].take(); // `null` if it is missing
                        note.manifest["folder"] = folder;
                    }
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
            let new_word = word(self.notes.get(&id));
            if let Some(old) = old_word.filter(|old| new_word.as_ref() != Some(old)) {
                self.files.remove(&(id, old));
            }
            self.touch(id, []);
        }
        for (part, doc) in change.synced {
            match doc {
                Some(Common { doc, read }) => {
                    let (doc, read) = (parse(&doc), read.as_deref().map(parse));
                    self.synced.insert((id, part), Common { doc, read });
                }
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

impl State {
    /// The disk has the same notes.
    pub fn check(&self) {
        let Some(disk) = &self.disk else { return };
        for id in self.notes.keys().chain(&disk.ids()) {
            disk.check(*id, self.notes.get(id), &self.files);
        }
    }
}

pub fn page_ids(manifest: &Value) -> Vec<Uuid> {
    let pages = manifest["pages"].as_array().into_iter().flatten();
    pages
        .map(|p| p.as_str().unwrap().parse().unwrap())
        .collect()
}

/// The files that a note shows.
pub fn files_of(note: &Note) -> impl Iterator<Item = &str> {
    let word = note.manifest["word"].as_str();
    word.into_iter()
        .chain(note.pages.values().filter_map(pdf_of))
}

/// The user goes on writing while the client works, so both have it.
#[derive(Clone, Default)]
pub struct Shared(pub Rc<RefCell<State>>);

/// The answer of the memory, after comparing it with that of the disk.
macro_rules! both {
    ($state:expr, $ours:expr, $ask:ident($($with:expr),*)) => {{
        let ours = $ours;
        if let Some(disk) = &$state.disk {
            assert_eq!(disk.library.$ask($($with),*)?, ours);
        }
        Ok(ours)
    }};
}

impl Library for Shared {
    fn position(&self) -> Result<Position, Error> {
        let state = self.0.borrow();
        both!(state, state.position, position())
    }

    fn set_position(&mut self, position: Position) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        state.crash(false)?;
        state.position = position;
        if let Some(disk) = &mut state.disk {
            disk.library.set_position(position)?;
        }
        state.crash(true)
    }

    fn recorded(&self) -> Result<Vec<Uuid>, Error> {
        let state = self.0.borrow();
        both!(state, state.records.keys().copied().collect(), recorded())
    }

    fn revisit(&self, program: &str) -> Result<Vec<Uuid>, Error> {
        let state = self.0.borrow();
        let ours: Vec<Uuid> = state
            .records
            .iter()
            .filter(|(_, r)| {
                r.partly_read_by.as_deref().is_some_and(|by| by != program)
                    || r.stuck.as_deref().is_some_and(|by| by != program)
            })
            .map(|(note, _)| *note)
            .collect();
        both!(state, ours, revisit(program))
    }

    fn waiting(&self) -> Result<Vec<Uuid>, Error> {
        let notes: Vec<Uuid> = self.0.borrow().notes.keys().copied().collect();
        for note in notes {
            self.local(note)?; // which drops what was saved without a change
        }
        let state = self.0.borrow();
        let changed = state.changed.iter().filter(|(_, parts)| !parts.is_empty());
        let work = state.records.iter().filter(|(_, r)| r.has_work());
        let all: BTreeSet<Uuid> = changed.map(|c| *c.0).chain(work.map(|w| *w.0)).collect();
        both!(state, all.into_iter().collect(), waiting())
    }

    fn record(&self, note: Uuid) -> Result<Record, Error> {
        let state = self.0.borrow();
        let ours = state.records.get(&note).cloned().unwrap_or_default();
        both!(state, ours, record(note))
    }

    fn local(&self, id: Uuid) -> Result<Option<LocalNote>, Error> {
        let mut state = self.0.borrow_mut();
        let ours = state.notes.get(&id).map(|n| LocalNote {
            version: n.version,
            modified: n.modified,
            changed: state.changed.get(&id).cloned().unwrap_or_default(),
        });
        let Some(disk) = &state.disk else {
            return Ok(ours);
        };
        let there = disk.library.local(id)?;
        assert_eq!(there.is_some(), ours.is_some());
        if let (Some(ours), Some(there)) = (ours, &there) {
            assert_eq!(there.modified, ours.modified);
            let pending = state.records.get(&id).and_then(|r| r.pending.as_ref());
            for part in there.changed.symmetric_difference(&ours.changed) {
                // It was saved as it was before, or is not there any more. The memory always marks
                // that, the disk if it cannot tell: while it is being sent, or if the program did
                // not read all of it.
                let now = state.doc(id, *part);
                let sent =
                    pending.and_then(|p| p.parts.iter().find(|s| s.part == *part && !s.copy));
                let sent = sent.and_then(|s| s.content.as_ref());
                let both = sent.or(state.synced.get(&(id, *part)));
                let is_same = both.is_some_and(|both| {
                    both.read.is_some() || now.as_ref().is_some_and(|now| same(now, &both.doc))
                });
                assert!(
                    now.is_none() || is_same,
                    "note {id}, part {part}: only the {} says that it changed. Now {now:?}, \
                     before {both:?}",
                    if there.changed.contains(part) {
                        "disk"
                    } else {
                        "memory"
                    },
                );
            }
            state.notes.get_mut(&id).unwrap().version = there.version;
            state.changed.insert(id, there.changed.clone());
        }
        Ok(there)
    }

    fn doc(&self, note: Uuid, part: Uuid) -> Result<Option<Value>, Error> {
        let state = self.0.borrow();
        both!(state, state.doc(note, part), doc(note, part))
    }

    fn synced(&self, note: Uuid, part: Uuid) -> Result<Option<Common>, Error> {
        let state = self.0.borrow();
        let ours = state.synced.get(&(note, part)).cloned();
        both!(state, ours, synced(note, part))
    }

    fn file_size(&self, note: Uuid, file: &str) -> Result<Option<u64>, Error> {
        let state = self.0.borrow();
        let bytes = state.files.get(&(note, file.into()));
        both!(state, bytes.map(|f| f.len() as u64), file_size(note, file))
    }

    fn read_file(&self, note: Uuid, file: &str, from: u64, len: usize) -> Result<Vec<u8>, Error> {
        let state = self.0.borrow();
        let bytes = state.files.get(&(note, file.into()));
        let bytes = bytes.ok_or(Error::Damaged("a file"))?;
        let piece = bytes[from as usize..bytes.len().min(from as usize + len)].to_vec();
        both!(state, piece, read_file(note, file, from, len))
    }

    fn file_ref(&self, file: &str) -> Result<Option<FileRef>, Error> {
        let state = self.0.borrow();
        both!(state, state.refs.get(file).cloned(), file_ref(file))
    }

    fn set_file_ref(&mut self, file: &str, to: Option<&FileRef>) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        state.refs.remove(file);
        state.refs.extend(to.map(|to| (file.into(), to.clone())));
        let disk = state.disk.as_mut();
        disk.map_or(Ok(()), |disk| disk.library.set_file_ref(file, to))
    }

    fn staged(&self, file: &str) -> Result<u64, Error> {
        let state = self.0.borrow();
        let ours = state.staged.get(file).map_or(0, |f| f.len() as u64);
        both!(state, ours, staged(file))
    }

    fn stage(&mut self, file: &str, from: u64, bytes: &[u8]) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        state.crash(false)?;
        let staged = state.staged.entry(file.into()).or_default();
        staged.truncate(from as usize);
        assert_eq!(staged.len() as u64, from);
        staged.extend(bytes);
        let disk = state.disk.as_mut();
        disk.map_or(Ok(()), |disk| disk.library.stage(file, from, bytes))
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
        let fits = version.is_none_or(|version| version == now);
        if let Some(disk) = &mut state.disk {
            assert_eq!(disk.library.apply(note, version, change.clone())?, fits);
        }
        if fits {
            state.write(note, change);
            let disk = state.disk.iter();
            disk.for_each(|disk| disk.check(note, state.notes.get(&note), &state.files));
            state.crash(true)?;
        }
        Ok(fits)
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

/// As much of a ZIP as a client looks at. Each letter is a picture.
pub fn large_word_file(text: String, pictures: &str) -> Vec<u8> {
    let number = |n: usize| (n as u32).to_le_bytes();
    let pictures = pictures.bytes().map(|letter| vec![letter; 550_000]);
    let (mut file, mut list) = (Vec::new(), Vec::new());
    for entry in std::iter::once(text.into_bytes()).chain(pictures) {
        list.extend([b"PK\x01\x02", &[0; 38][..], &number(file.len())].concat());
        file.extend(entry);
    }
    let sizes = [number(list.len()), number(file.len())].concat();
    [
        file,
        list,
        [b"PK\x05\x06", &[0; 8][..], &sizes, &[0; 2]].concat(),
    ]
    .concat()
}
