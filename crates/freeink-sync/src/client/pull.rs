//! From the server to the library.

use super::{
    Change, Client, Known, Library, LocalNote, Position, Record, Report, TRIES, is, page_ids,
};
use crate::api::Http;
use crate::content::{Common, Part, give_ids, pdf_of, picture_ids, put_pictures, shown};
use crate::files::FileRef;
use crate::wire::{Changes, Digest, Hash, MANIFEST, Problem, Revision};
use crate::{Error, merge};
use serde_json::Value;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

impl<L: Library, H: Http> Client<'_, L, H> {
    pub(super) fn all_changes(
        &mut self,
        mut after: u64,
    ) -> Result<(Vec<Revision>, Changes), Error> {
        let mut newest = HashMap::new();
        loop {
            let changes = self.api.changes(after)?;
            for part in &changes.parts {
                newest.insert((part.note, part.part), part.clone());
            }
            if !changes.more {
                let mut all: Vec<_> = newest.into_values().collect();
                all.sort_by_key(|p| (p.note, p.part));
                return Ok((all, changes));
            }
            if changes.seq <= after {
                return Err(Error::Damaged("the list of changes"));
            }
            after = changes.seq;
        }
    }

    pub(super) fn pull(&mut self, report: &mut Report) -> Result<(), Error> {
        let position = self.library.position()?;
        let (parts, end) = match self.all_changes(position.seq) {
            Err(e) if is(&e, Problem::Ahead) => return self.compare_all(report),
            changes => changes?,
        };
        // Look before anything is changed: a server that came back from a backup may offer old
        // pages as new ones.
        let mut digest = position.digest;
        let mut records: HashMap<Uuid, Record> = HashMap::new();
        for part in &parts {
            if let Entry::Vacant(entry) = records.entry(part.note) {
                entry.insert(self.library.record(part.note)?);
            }
            if let Some(known) = records[&part.note].known.get(&part.part) {
                digest.flip(known.rev);
            }
            digest.flip(part.rev);
        }
        let same_era = position.seq == 0 || position.era == end.era;
        if !same_era || digest != end.digest {
            return self.compare_all(report);
        }
        for parts in parts.chunk_by(|a, b| a.note == b.note) {
            self.receive(parts[0].note, parts, report)?;
        }
        let digest = self.library.position()?.digest;
        self.library.set_position(Position {
            seq: end.seq,
            era: end.era,
            digest,
        })
    }

    /// Something was missed, or the server lost something. Compares every part.
    fn compare_all(&mut self, report: &mut Report) -> Result<(), Error> {
        let (parts, end) = self.all_changes(0)?;
        let there: HashMap<_, _> = parts.iter().map(|p| ((p.note, p.part), p)).collect();
        let mut other = Vec::new();
        for note in self.library.recorded()? {
            for (part, known) in self.library.record(note)?.known {
                let head = there.get(&(note, part));
                if head.is_none_or(|head| head.rev != known.rev) {
                    other.push((note, part, known));
                }
            }
        }
        let revs: Vec<Uuid> = other.iter().map(|o| o.2.rev).collect();
        let lost: BTreeSet<Uuid> = self.api.unknown(&revs)?.into_iter().collect();
        other.retain(|(_, _, known)| lost.contains(&known.rev));
        for of_note in other.chunk_by(|a, b| a.0 == b.0) {
            // The server does not know any more what this device has. It counts as changed here.
            let note = of_note[0].0;
            let mut record = self.library.record(note)?;
            let mut change = Change::default();
            for (_, part, known) in of_note {
                record.known.remove(part);
                change.digest.flip(known.rev);
                // What it has instead is perhaps older, so both began with it. Otherwise there is
                // no common version, and nothing of either side goes away.
                let head = there.get(&(note, *part)).filter(|h| h.seq < known.seq);
                let before = match head.map(|head| self.open(head)) {
                    None | Some(Err(Error::Damaged(_) | Error::TooNew)) => None,
                    Some(content) => {
                        let content = content?;
                        record
                            .known
                            .extend(head.map(|head| (*part, known_as(head))));
                        change
                            .digest
                            .flip(head.map(|head| head.rev).unwrap_or_default());
                        content.map(|c| Common::new(c.doc, self.reader))
                    }
                };
                change.synced.push((*part, before));
            }
            change.mark = of_note.iter().map(|o| o.1).collect();
            change.record = Some(record);
            self.apply_again(note, change)?;
        }
        for parts in parts.chunk_by(|a, b| a.note == b.note) {
            self.receive(parts[0].note, parts, report)?;
        }
        if self.library.position()?.digest != end.digest {
            self.count_again()?;
        }
        let digest = self.library.position()?.digest;
        self.library.set_position(Position {
            seq: end.seq,
            era: end.era,
            digest,
        })
    }

    /// Makes the digest anew from the records.
    fn count_again(&mut self) -> Result<(), Error> {
        let mut position = self.library.position()?;
        position.digest = Digest::default();
        for note in self.library.recorded()? {
            let record = self.library.record(note)?;
            record
                .known
                .values()
                .for_each(|k| position.digest.flip(k.rev));
        }
        self.library.set_position(position)
    }

    /// The parts of the note that the program has, with the manifest.
    pub(super) fn pages_here(&self, note: Uuid) -> Result<BTreeSet<Uuid>, Error> {
        let manifest = self.library.doc(note, MANIFEST)?;
        let here = manifest.iter().map(|_| MANIFEST);
        Ok(manifest.iter().flat_map(page_ids).chain(here).collect())
    }

    /// Takes the newest revisions of some parts of a note.
    pub(super) fn receive(
        &mut self,
        note: Uuid,
        parts: &[Revision],
        report: &mut Report,
    ) -> Result<(), Error> {
        for _ in 0..TRIES {
            let mut record = self.library.record(note)?;
            let new: Vec<Revision> = if record.stuck.take().is_some() {
                // The library does not have what the record says. Begin again.
                match self.api.note(note) {
                    Err(e) if is(&e, Problem::NotFound) => Vec::new(),
                    parts => parts?,
                }
            } else {
                // Without what this device has sent itself.
                let known = |p: &&Revision| record.known.get(&p.part).map(|k| k.rev) != Some(p.rev);
                let new: Vec<Revision> = parts.iter().filter(known).cloned().collect();
                if new.is_empty() {
                    return Ok(());
                }
                new
            };
            let local = self.library.local(note)?;
            let version = Some(local.as_ref().map(|l| l.version));
            let stuck = |why: &str| {
                let mut change = learn(&record, &new);
                if let Some(record) = &mut change.record {
                    record.stuck = Some(why.into());
                }
                change
            };
            let change = match self.prepare(note, &record, local.as_ref(), &new) {
                Ok((change, conflict)) => {
                    report.conflicts.extend(conflict.then_some(note));
                    change
                }
                Err(Error::TooNew) => {
                    report.too_new.insert(note);
                    stuck(self.program)
                }
                // It took so long that the server has thinned out what was new then.
                Err(e) if is(&e, Problem::NotFound) && self.has_newer(note, &new)? => {
                    let again = "Try again".into();
                    return Err(Error::Refused(Problem::Conflict, again, Vec::new()));
                }
                Err(e) if matches!(e, Error::Damaged(_)) || is(&e, Problem::NotFound) => {
                    report.damaged.insert(note);
                    stuck("")
                }
                Err(e) => return Err(e),
            };
            if self.apply(note, version, change)? {
                return Ok(());
            }
        }
        Err(Error::Library("The note changes all the time".into()))
    }

    /// Whether one of these parts was changed again since.
    fn has_newer(&mut self, note: Uuid, parts: &[Revision]) -> Result<bool, Error> {
        let now = self.api.note(note)?;
        let is_there = |p: &Revision| now.iter().any(|n| n.rev == p.rev);
        Ok(!parts.iter().all(is_there))
    }

    /// After an update: perhaps this version of the program knows more of what is in a note.
    pub(super) fn show_again(&mut self, note: Uuid) -> Result<(), Error> {
        for _ in 0..TRIES {
            let mut change = Change::default();
            let local = self.library.local(note)?;
            let mut record = self.library.record(note)?;
            record.partly_read_by = None;
            for page in self
                .pages_here(note)?
                .into_iter()
                .filter(|p| *p != MANIFEST)
            {
                let Some(before) = self
                    .library
                    .synced(note, page)?
                    .filter(|c| c.read.is_some())
                else {
                    continue;
                };
                let full = self.full(note, page)?.unwrap_or_default();
                let now = shown(&full, self.reader).ok_or(Error::Damaged("a page"))?;
                change.local.push((page, now));
                let before = Common::new(before.doc, self.reader);
                change.synced.push((page, Some(before)));
            }
            if !change.local.is_empty() {
                let manifest = self.library.doc(note, MANIFEST)?;
                change.local.extend(manifest.map(|m| (MANIFEST, m)));
            }
            change.modified = local.as_ref().map_or(0, |l| l.modified);
            change.record = Some(record);
            if self.apply(note, Some(local.map(|l| l.version)), change)? {
                return Ok(());
            }
        }
        Err(Error::Library("The note changes all the time".into()))
    }

    /// The content of a revision, with its pictures. `None` if it deletes the part.
    pub(super) fn open(&mut self, revision: &Revision) -> Result<Option<Part>, Error> {
        let mut objects = Vec::new();
        for hash in &revision.body {
            objects.push(self.api.get(*hash)?);
        }
        if objects.is_empty() {
            return Ok(None);
        }
        let key = self.key.of_note(revision.note);
        let (note, part, rev) = (revision.note, revision.part, revision.rev);
        let mut part = Part::open(&objects, &key, note, part, rev)?;
        self.fetch_pictures(&mut part)?;
        Ok(Some(part))
    }

    /// The newest content of a part. Most are among the `new` ones. The others are asked for once.
    fn find(
        &mut self,
        note: Uuid,
        part: Uuid,
        new: &[Revision],
        record: &Record,
        all: &mut Option<Vec<Revision>>,
    ) -> Result<Part, Error> {
        let is_it = |p: &&Revision| p.part == part;
        let missing = Error::Damaged("a page is missing");
        if let Some(found) = new.iter().find(is_it) {
            return self.open(found)?.ok_or(missing);
        }
        if all.is_none() {
            *all = Some(self.api.note(note)?);
        }
        let found = all.iter().flatten().find(is_it).ok_or(missing.clone())?;
        if record.known.get(&part).map(|k| k.rev) != Some(found.rev) {
            // Another device was faster. The next pull brings that, too.
            return Err(Error::Refused(
                Problem::Conflict,
                "Try again".into(),
                Vec::new(),
            ));
        }
        self.open(found)?.ok_or(missing)
    }

    /// Works out what the new revisions make of the note. Also tells whether there was a conflict.
    fn prepare(
        &mut self,
        note: Uuid,
        record: &Record,
        local: Option<&LocalNote>,
        new: &[Revision],
    ) -> Result<(Change, bool), Error> {
        let mut change = learn(record, new);
        let mut record = change.record.take().unwrap_or_default();
        let manifest = record.known.get(&MANIFEST).copied();
        if manifest.is_some_and(|m| m.deleted) {
            match local {
                Some(local) if !local.changed.is_empty() => {
                    // Edited here, deleted there: it stays, and goes back as a whole.
                    change.mark = self.pages_here(note)?.into_iter().collect();
                }
                _ => {
                    change.delete = local.is_some();
                    change.synced = record.known.keys().map(|p| (*p, None)).collect();
                }
            }
            change.record = Some(record);
            return Ok((change, false));
        }
        if manifest.is_none() && local.is_none() {
            // The first pages of a new note. The manifest comes last.
            change.record = Some(record);
            return Ok((change, false));
        }

        // The manifest first: it tells which pages there are. If the note is not here, or was
        // deleted here while another device went on, all of it is taken.
        let mut all = None;
        let (mut old, mut base) = (None, None);
        if local.is_some() {
            old = self.full(note, MANIFEST)?;
            base = self.library.synced(note, MANIFEST)?.map(|c| c.doc);
        }
        let is_new = |part: Uuid| new.iter().any(|p| p.part == part && !p.body.is_empty());
        let mut refs = BTreeMap::new();
        change.modified = local.map_or(0, |l| l.modified);
        let remote = if manifest.is_some() && (is_new(MANIFEST) || local.is_none()) {
            let part = self.find(note, MANIFEST, new, &record, &mut all)?;
            refs = part.files;
            change.modified = change.modified.max(part.modified);
            Some(part.doc)
        } else {
            base.clone()
        };
        let nothing = BTreeSet::new();
        let changed = local.map_or(&nothing, |l| &l.changed);
        let mut conflict = false;
        let file = |doc: Option<&Value>| Some(doc?.get("word")?.as_str()?.to_string());
        let mut doc = match (&old, &remote) {
            (Some(old), Some(remote)) => {
                let edited_there = |p: &str| p.parse().is_ok_and(is_new);
                let edited_here = |p: &str| p.parse().is_ok_and(|p| changed.contains(&p));
                let (b, m) = (base.as_ref(), merge::manifests);
                let merged = m(b, old, remote, edited_here, edited_there);
                let [was, ours, theirs] = [b, Some(old), Some(remote)].map(file);
                if ours.is_some() && ours != was && theirs != was && ours != theirs {
                    change.keep_copy = true;
                } else if merged.lost {
                    record.copies.push((MANIFEST, old.clone()));
                }
                conflict |= merged.lost;
                merged.doc
            }
            (Some(one), None) | (None, Some(one)) => one.clone(),
            (None, None) => return Err(Error::Damaged("the record of a note")),
        };

        // Then the pages that changed there, and those that are missing here.
        let mut pages = page_ids(&doc);
        let mut added = Vec::new();
        let have: BTreeSet<Uuid> = old.iter().flat_map(page_ids).collect();
        for page in &pages {
            if !is_new(*page) && have.contains(page) {
                continue;
            }
            let part = self.find(note, *page, new, &record, &mut all)?;
            change.modified = change.modified.max(part.modified);
            refs.extend(part.files);
            let mut theirs = part.doc;
            give_ids(&mut theirs);
            shown(&theirs, self.reader).ok_or(Error::TooNew)?;
            let mut result = theirs.clone();
            if changed.contains(page) && have.contains(page) {
                let ours = self
                    .full(note, *page)?
                    .ok_or(Error::Damaged("a page is missing"))?;
                let base = self.library.synced(note, *page)?.map(|c| c.doc);
                let merged = merge::pages(base.as_ref(), &ours, &theirs);
                conflict |= merged.lost || merged.extra.is_some();
                if merged.lost {
                    record.copies.push((*page, ours));
                }
                if let Some(extra) = merged.extra {
                    let id = Uuid::new_v4();
                    added.push((*page, id));
                    let known = shown(&extra, self.reader).ok_or(Error::TooNew)?;
                    change.local.push((id, known));
                    let extra = Common::new(extra, self.reader);
                    change.synced.push((id, Some(extra)));
                }
                result = merged.doc;
            }
            if merge::same(&result, &theirs) {
                change.unmark.push(*page);
            }
            let result = shown(&result, self.reader).ok_or(Error::TooNew)?;
            change.local.push((*page, result));
            let theirs = Common::new(theirs, self.reader);
            change.synced.push((*page, Some(theirs)));
        }
        for (after, new) in added {
            let place = pages.iter().position(|p| *p == after);
            pages.insert(place.map_or(pages.len(), |p| p + 1), new);
        }
        // New ones, and those that are kept although the other side deleted them, are sent.
        let send = |p: &&Uuid| record.known.get(p).is_none_or(|k| k.deleted);
        change.mark = pages.iter().filter(send).copied().collect();
        let gone = new.iter().map(|p| p.part);
        let gone = gone.filter(|p| *p != MANIFEST && !pages.contains(p));
        change.synced.extend(gone.map(|p| (p, None)));
        set_page_ids(&mut doc, &pages);
        match &remote {
            Some(remote) if merge::same(&doc, remote) => change.unmark.push(MANIFEST),
            _ => change.mark.push(MANIFEST),
        }

        change.local.push((MANIFEST, doc));
        self.fetch_files(note, note, &refs, &mut change)?;
        change
            .synced
            .push((MANIFEST, remote.map(|doc| Common { doc, read: None })));
        change.record = Some(record);
        Ok((change, conflict))
    }

    /// Gets the files that `change` brings to a note and that it does not have. Perhaps they are in
    /// another one here.
    pub(super) fn fetch_files(
        &mut self,
        note: Uuid,
        other: Uuid,
        refs: &BTreeMap<String, FileRef>,
        change: &mut Change,
    ) -> Result<(), Error> {
        let docs = change.local.iter();
        let named = docs.filter_map(|(part, doc)| match *part {
            MANIFEST => doc.get("word")?.as_str(),
            _ => pdf_of(doc),
        });
        let files: BTreeSet<String> = named.map(String::from).collect();
        for file in files {
            if self.library.file_size(note, &file)?.is_none() {
                let known = self.library.file_ref(&file)?;
                let from = refs.get(&file).cloned().or(known);
                let from = from.ok_or(Error::Damaged("a file is missing"))?;
                self.stage(other, &file, &from)?;
                change.files.push(file);
            }
        }
        Ok(())
    }

    fn fetch_pictures(&mut self, part: &mut Part) -> Result<(), Error> {
        let ids: Vec<String> = picture_ids(&part.doc).map(String::from).collect();
        let mut pictures = HashMap::new();
        for id in ids {
            let from = part
                .files
                .get(&id)
                .ok_or(Error::Damaged("a picture is missing"))?;
            let mut picture = Vec::new();
            for piece in from.pieces()? {
                picture.extend(piece.open(&self.api.get(piece.object)?)?);
            }
            self.library.set_file_ref(&id, Some(from))?;
            pictures.insert(id, picture);
        }
        let read = |id: &str| pictures.get(id).cloned().ok_or(Error::Damaged("a picture"));
        put_pictures(&mut part.doc, read)
    }

    /// Takes a file from this note, or from the server if it is not there. `note` may have some
    /// pieces of it in the version that it shows now.
    fn stage(&mut self, note: Uuid, file: &str, from: &FileRef) -> Result<(), Error> {
        let done = self.library.staged(file)?;
        let mut pieces = from.pieces()?;
        pieces.retain(|piece| piece.from >= done);
        let mut here = HashMap::new();
        if self.library.file_size(note, file)? == Some(from.size) {
            let all = pieces.iter().map(|p| (p.object, (file.to_owned(), p.from)));
            here.extend(all);
        } else if !from.parts.is_empty() {
            here = self.word_pieces(note)?;
        }
        for piece in pieces {
            // The user may have deleted it meanwhile.
            let read = |(file, from): &(String, u64)| {
                let content = self.library.read_file(note, file, *from, piece.size);
                content.ok()
            };
            let content = match here.get(&piece.object).and_then(read) {
                Some(content) => content,
                None => piece.open(&self.api.get(piece.object)?)?,
            };
            self.library.stage(file, piece.from, &content)?;
        }
        if self.library.staged(file)? != from.size {
            return Err(Error::Damaged("a file"));
        }
        self.library.set_file_ref(file, Some(from))
    }

    /// The pieces of the Word file that a note shows now: in which file and where.
    fn word_pieces(&self, note: Uuid) -> Result<HashMap<Hash, (String, u64)>, Error> {
        let doc = self.library.doc(note, MANIFEST)?;
        let Some(file) = doc.as_ref().and_then(|doc| doc.get("word")?.as_str()) else {
            return Ok(HashMap::new());
        };
        let known = self.library.file_ref(file)?;
        let known = known.filter(|known| !known.parts.is_empty());
        let (Some(known), Some(_)) = (known, self.library.file_size(note, file)?) else {
            return Ok(HashMap::new());
        };
        let pieces = known.pieces()?.into_iter();
        Ok(pieces
            .map(|p| (p.object, (file.to_owned(), p.from)))
            .collect())
    }
}

fn known_as(revision: &Revision) -> Known {
    Known {
        rev: revision.rev,
        seq: revision.seq,
        deleted: revision.body.is_empty(),
    }
}

/// Remembers revisions, and nothing else.
fn learn(record: &Record, parts: &[Revision]) -> Change {
    let mut change = Change::default();
    let mut record = record.clone();
    for part in parts {
        if let Some(old) = record.known.insert(part.part, known_as(part)) {
            change.digest.flip(old.rev);
        }
        change.digest.flip(part.rev);
    }
    change.record = Some(record);
    change
}

pub(super) fn set_page_ids(manifest: &mut Value, pages: &[Uuid]) {
    if let Some(fields) = manifest.as_object_mut() {
        let ids = pages.iter().map(|p| Value::String(p.to_string()));
        fields.insert("pages".into(), Value::Array(ids.collect()));
    }
}
