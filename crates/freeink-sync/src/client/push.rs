//! From the library to the server.

use super::{
    Change, Client, Known, Library, LocalNote, Pending, Position, Record, Sending, TRIES, is,
};
use crate::Error;
use crate::api::Http;
use crate::content::{Common, Part, give_ids, pdf_of, seal, take_pictures};
use crate::crypto::Key;
use crate::files::FileRef;
use crate::wire::{Hash, MANIFEST, MAX_PARTS, Problem, Push, PushPart};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// Pages of a large note go in several pushes. Parsed ink takes many times the memory of its text.
pub(super) const PUSH_TEXT: usize = 4 * 1024 * 1024;

/// Parts that are ready to be sent.
pub(super) struct Sealed {
    pub parts: Vec<PushPart>,
    bodies: HashMap<Hash, Vec<u8>>,
    /// Which piece of which file an object is.
    origins: HashMap<Hash, (String, usize)>,
    pictures: BTreeMap<String, Vec<u8>>,
}

impl<L: Library, H: Http> Client<'_, L, H> {
    /// A part of the program, with everything that only newer programs know.
    pub(super) fn full(&self, note: Uuid, part: Uuid) -> Result<Option<Value>, Error> {
        let Some(mut doc) = self.library.doc(note, part)? else {
            return Ok(None);
        };
        let before = self.library.synced(note, part)?;
        if part == MANIFEST {
            let before = before.map(|c| c.doc);
            if let (Some(fields), Some(Value::Object(before))) = (doc.as_object_mut(), before) {
                for (key, value) in before {
                    fields.entry(key).or_insert(value);
                }
            }
            return Ok(Some(doc));
        }
        give_ids(&mut doc);
        Ok(Some(match before {
            Some(before) => before.with_unknown(&doc, self.reader),
            None => doc,
        }))
    }

    /// Sends what changed in a note. Returns false if there are changes on the server to take
    /// first, or if the user was faster.
    pub(super) fn push(&mut self, note: Uuid) -> Result<bool, Error> {
        let Position {
            era, seq: mut seen, ..
        } = self.library.position()?;
        for _ in 0..TRIES {
            let mut record = self.library.record(note)?;
            if record.stuck.is_some() {
                return Ok(true);
            }
            let local = self.library.local(note)?;
            let (sending, rest) = self.next_push(note, &record, local.as_ref())?;
            let version = Some(local.as_ref().map(|l| l.version));
            if sending.is_empty() {
                // Only marks of pages that are gone everywhere, or a note that was deleted before
                // the server ever had it.
                let marks = local.map_or_else(|| [MANIFEST].into(), |l| l.changed);
                let change = Change {
                    unmark: marks.into_iter().collect(),
                    record: Some(record).filter(|r| !r.known.is_empty()),
                    ..Change::default()
                };
                self.apply(note, version, change)?;
                return Ok(true);
            }
            record
                .copies
                .drain(..sending.iter().filter(|s| s.copy).count());
            let parts = sending.iter().filter(|s| !s.copy).map(|s| s.part);
            let change = Change {
                mark: rest,
                unmark: parts.collect(),
                record: Some(Record {
                    pending: Some(Pending {
                        era,
                        seen,
                        parts: sending,
                    }),
                    ..record
                }),
                modified: local.as_ref().map_or(0, |l| l.modified),
                ..Change::default()
            };
            if !self.apply(note, version, change)? {
                continue;
            }
            match self.finish_push(note)? {
                Some(seq) => seen = seq,
                None => return Ok(false),
            }
        }
        Ok(false)
    }

    /// The next parts to send, and deleted pages that have to wait for the push after this one.
    /// Pages go first, so that a manifest never names one that is missing.
    fn next_push(
        &self,
        note: Uuid,
        record: &Record,
        local: Option<&LocalNote>,
    ) -> Result<(Vec<Sending>, Vec<Uuid>), Error> {
        let send = |part, doc: Option<Value>, modified, copy| Sending {
            part,
            rev: Uuid::new_v4(),
            content: doc.map(|doc| match part {
                MANIFEST => Common { doc, read: None },
                _ => Common::new(doc, self.reader),
            }),
            modified,
            copy,
        };
        let known = |part: &Uuid| record.known.get(part).is_some_and(|k| !k.deleted);
        let modified = local.map_or(0, |l| l.modified);
        // One place stays free: all else goes on only while there is room.
        let copies = record.copies.iter().take(MAX_PARTS - 1).cloned();
        let mut all: Vec<_> = copies
            .map(|(p, doc)| send(p, Some(doc), modified, true))
            .collect();
        let Some(local) = local else {
            let parts: Vec<Uuid> = match record.known.get(&MANIFEST) {
                Some(manifest) if manifest.deleted => Vec::new(),
                Some(_) => vec![MANIFEST],
                // The server only has some pages of it, and nobody else has seen the note.
                None => {
                    let pages = record.known.keys().copied().filter(|p| known(p));
                    pages.take(MAX_PARTS - all.len()).collect()
                }
            };
            all.extend(parts.iter().map(|p| send(*p, None, modified, false)));
            return Ok((all, Vec::new()));
        };
        let here = self.pages_here(note)?;
        let mut size = 0;
        for page in local
            .changed
            .iter()
            .filter(|p| **p != MANIFEST && here.contains(p))
        {
            if size > PUSH_TEXT || all.len() + 1 >= MAX_PARTS {
                return Ok((all, Vec::new())); // the next push goes on
            }
            let doc = self
                .full(note, *page)?
                .ok_or(Error::Damaged("a page is missing"))?;
            size += doc.to_string().len();
            all.push(send(*page, Some(doc), modified, false));
        }
        if local.changed.contains(&MANIFEST) {
            all.push(send(MANIFEST, self.full(note, MANIFEST)?, modified, false));
        }
        // After the manifest that does not name them any more, or others would bring them back.
        let mut rest = Vec::new();
        for page in record
            .known
            .keys()
            .filter(|p| !here.contains(p) && known(p))
        {
            if all.len() < MAX_PARTS {
                all.push(send(*page, None, modified, false));
            } else {
                rest.push(*page);
            }
        }
        Ok((all, rest))
    }

    /// Sends the pending push of a note, perhaps once more. Returns its number, or `None` if there
    /// is none or the note was changed elsewhere.
    pub(super) fn finish_push(&mut self, note: Uuid) -> Result<Option<u64>, Error> {
        let mut record = self.library.record(note)?;
        let Some(pending) = record.pending.take() else {
            return Ok(None);
        };
        let mut change = Change::default();
        match self.send(note, &pending) {
            Ok(seq) => {
                for s in pending.parts.into_iter().filter(|s| !s.copy) {
                    let new = Known {
                        rev: s.rev,
                        seq,
                        deleted: s.content.is_none(),
                    };
                    if let Some(old) = record.known.insert(s.part, new) {
                        change.digest.flip(old.rev);
                    }
                    change.digest.flip(s.rev);
                    change.synced.push((s.part, s.content.map(|c| c.to_text())));
                }
                change.record = Some(record);
                self.apply(note, None, change)?;
                Ok(Some(seq))
            }
            // Nobody knows whether it arrived. The next time tells.
            Err(e) if !is_refusal(&e) => Err(e),
            Err(e) => {
                // It counts as changed again, or a change from elsewhere would replace it.
                for s in pending.parts {
                    match s.content {
                        Some(content) if s.copy => record.copies.push((s.part, content.doc)),
                        _ => change.mark.push(s.part),
                    }
                }
                // If the user went on, a file of the old version may be gone. Then try the new one.
                let local = self.library.local(note)?;
                let again = local.is_none_or(|l| !l.changed.is_empty());
                change.record = Some(record);
                self.apply_again(note, change)?;
                match is(&e, Problem::Conflict) || is(&e, Problem::Ahead) || again {
                    true => Ok(None),
                    false => Err(e),
                }
            }
        }
    }

    fn send(&mut self, note: Uuid, pending: &Pending) -> Result<u64, Error> {
        let key = self.key.of_note(note);
        let sealed = self.seal(note, &pending.parts, (&key, note), |s, _, _| Ok(s.rev))?;
        let push = Push {
            note,
            era: pending.era,
            seen: pending.seen,
            parts: sealed.parts.clone(),
        };
        self.upload(note, &sealed, None)?;
        for _ in 0..3 {
            match self.api.push(&push) {
                Err(Error::Refused(Problem::MissingObjects, _, objects)) => {
                    self.upload(note, &sealed, Some(objects))?;
                }
                pushed => return pushed.map(|p| p.seq),
            }
        }
        Err(Error::Offline("objects get lost".into()))
    }

    /// Makes the objects of some parts, with the key and id of the note or of a link. `rev` gets
    /// each part and its JSON.
    pub(super) fn seal(
        &mut self,
        note: Uuid,
        sending: &[Sending],
        (key, place): (&Key, Uuid),
        mut rev: impl FnMut(&Sending, &Part, &[u8]) -> Result<Uuid, Error>,
    ) -> Result<Sealed, Error> {
        let mut parts = Vec::new();
        let mut bodies: HashMap<Hash, Vec<u8>> = HashMap::new();
        let mut origins: HashMap<Hash, (String, usize)> = HashMap::new();
        let mut pictures = BTreeMap::new();
        for s in sending {
            let mut part = PushPart {
                part: s.part,
                rev: s.rev,
                body: Vec::new(),
                files: Vec::new(),
                copy: s.copy,
            };
            if let Some(content) = &s.content {
                let mut doc = content.doc.clone();
                let taken = take_pictures(&mut doc);
                let mut files: Vec<String> = taken.keys().cloned().collect();
                files.extend(pdf_of(&doc).map(String::from));
                files.extend(doc.get("word").and_then(Value::as_str).map(String::from));
                pictures.extend(taken);
                let mut refs = BTreeMap::new();
                for file in files {
                    let to = match self.file_ref(note, &file, pictures.get(&file)) {
                        // An older version, whose file the program has deleted meanwhile.
                        Err(Error::Damaged(_)) if s.copy => continue,
                        to => to?,
                    };
                    for (n, object) in to.objects.iter().enumerate() {
                        origins.insert(*object, (file.clone(), n));
                        part.files.push(*object);
                    }
                    refs.insert(file, to);
                }
                let content = Part::new(doc, refs, s.modified);
                let json = content.to_json();
                part.rev = rev(s, &content, &json)?;
                for object in seal(&json, key, place, s.part, part.rev) {
                    let hash = Hash::of(&object);
                    part.body.push(hash);
                    bodies.insert(hash, object);
                }
            }
            parts.push(part);
        }
        Ok(Sealed {
            parts,
            bodies,
            origins,
            pictures,
        })
    }

    /// Sends the objects that the server says it does not have.
    pub(super) fn upload(
        &mut self,
        note: Uuid,
        sealed: &Sealed,
        missing: Option<Vec<Hash>>,
    ) -> Result<(), Error> {
        let all = sealed.bodies.keys().chain(sealed.origins.keys()).copied();
        let all: BTreeSet<Hash> = all.collect();
        let missing = match missing {
            Some(missing) => missing,
            None if all.is_empty() => Vec::new(),
            None => self.api.missing(&all.into_iter().collect::<Vec<_>>())?,
        };
        for hash in missing {
            let object = match (sealed.bodies.get(&hash), sealed.origins.get(&hash)) {
                (Some(body), _) => body.clone(),
                (None, Some((file, n))) => {
                    self.seal_piece(note, file, *n, sealed.pictures.get(file))?
                }
                (None, None) => return Err(Error::Damaged("the answer of the server")),
            };
            self.api.put(object)?;
        }
        Ok(())
    }

    fn read(
        &self,
        note: Uuid,
        file: &str,
        picture: Option<&Vec<u8>>,
        from: u64,
        len: usize,
    ) -> Result<Vec<u8>, Error> {
        match picture {
            Some(bytes) => Ok(bytes[from as usize..][..len].to_vec()),
            None => self.library.read_file(note, file, from, len),
        }
    }

    fn seal_piece(
        &mut self,
        note: Uuid,
        file: &str,
        n: usize,
        picture: Option<&Vec<u8>>,
    ) -> Result<Vec<u8>, Error> {
        let to = self.library.file_ref(file)?;
        let pieces = to.ok_or(Error::Damaged("a file"))?.pieces()?;
        let piece = &pieces[n];
        match self.read(note, file, picture, piece.from, piece.size) {
            Err(Error::Damaged(_)) => {
                // The server came back from a backup without it, and here it was deleted.
                self.library.set_file_ref(file, None)?;
                let again = "Try again".into();
                Err(Error::Refused(Problem::Conflict, again, Vec::new()))
            }
            content => Ok(piece.seal(&content?)),
        }
    }

    /// Where a file is or will be on the server. Reads the file only the first time.
    fn file_ref(
        &mut self,
        note: Uuid,
        file: &str,
        picture: Option<&Vec<u8>>,
    ) -> Result<FileRef, Error> {
        if let Some(known) = self.library.file_ref(file)? {
            return Ok(known);
        }
        let size = match picture {
            Some(bytes) => bytes.len() as u64,
            None => {
                (self.library.file_size(note, file)?).ok_or(Error::Damaged("a file is missing"))?
            }
        };
        let read = |from, len| self.read(note, file, picture, from, len);
        let to = FileRef::new(self.key, size, read)?;
        self.library.set_file_ref(file, Some(&to))?;
        Ok(to)
    }
}

/// Whether the server or this device cannot do it, however often it tries.
pub(super) fn is_refusal(error: &Error) -> bool {
    use Problem::*;
    match error {
        Error::Damaged(_) | Error::TooNew => true,
        Error::Refused(problem, ..) => !matches!(
            problem,
            SignIn | TooManyRequests | Internal | UpdateRequired
        ),
        Error::Offline(_) | Error::Library(_) => false,
    }
}
