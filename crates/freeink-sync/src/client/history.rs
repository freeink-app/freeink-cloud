//! Older versions of a note. Looking at one changes nothing, and one that is brought back becomes
//! another note: the present one stays as it is, here and everywhere.

use super::{Change, Client, Library, Record, is, page_ids, pull::set_page_ids};
use crate::Error;
use crate::api::Http;
use crate::content::{Common, Part, give_ids, shown};
use crate::wire::{MANIFEST, Problem, Revision};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::HashMap;
use uuid::Uuid;

/// What the server still has of a note.
#[derive(Debug, Clone, Default)]
pub struct History {
    /// Newest first within each part. A conflict copy takes precedence in its own version.
    parts: HashMap<Uuid, Vec<Revision>>,
}

/// A note as it was after a device sent something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// When the server got it.
    pub at: i64,
    pub device: String,
    /// It lost a conflict: the note looked like this on one device only.
    pub copy: bool,
    pub seq: u64,
}

/// The content of a version, as far as it is still there.
#[derive(Debug, Clone)]
pub struct Old {
    note: Uuid,
    manifest: Part,
    /// In their order.
    pub pages: Vec<Revision>,
    /// The first page that came with this version.
    pub changed: Option<usize>,
    /// So many pages are not on the server any more.
    pub missing: usize,
}

/// A deleted note that can be brought back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub note: Uuid,
    pub title: String,
    /// When the server learned of it.
    pub at: i64,
}

impl History {
    fn new(revisions: Vec<Revision>) -> Self {
        let mut history = Self::default();
        for revision in revisions {
            history
                .parts
                .entry(revision.part)
                .or_default()
                .push(revision);
        }
        for part in history.parts.values_mut() {
            part.sort_by_key(|r| Reverse((r.seq, r.copy)));
        }
        history
    }

    fn of(&self, part: Uuid) -> impl DoubleEndedIterator<Item = &Revision> {
        self.parts.get(&part).into_iter().flatten()
    }

    /// The manifest tells whether the note was there, and which pages it had.
    fn manifest(&self, version: &Version) -> Option<&Revision> {
        let found = self.of(MANIFEST).find(|r| version.has(r));
        found.filter(|r| !r.body.is_empty())
    }

    /// The versions before the present one, the newest first.
    pub fn versions(&self) -> Vec<Version> {
        let mut revisions: Vec<_> = self.parts.values().flatten().collect();
        revisions.sort_unstable_by_key(|r| (Reverse(r.seq), r.copy));
        revisions.dedup_by_key(|r| (r.seq, r.copy));
        let mut all: Vec<_> = revisions
            .into_iter()
            .map(|r| Version {
                at: r.at,
                device: r.device.clone(),
                copy: r.copy,
                seq: r.seq,
            })
            .collect();
        if let Some(present) = all.iter().position(|v| !v.copy) {
            // Not if the note is deleted: then the present is no version.
            if self.manifest(&all[present]).is_some() {
                all.remove(present);
            }
        }
        all.retain(|version| self.manifest(version).is_some());
        all
    }

    /// The page in this version. The server keeps fewer and fewer versions as time goes by. If that
    /// one is gone, it is the one before, or else the one after.
    fn page(&self, version: &Version, page: Uuid) -> Option<&Revision> {
        let all = || self.of(page).filter(|r| !r.body.is_empty());
        let after = || all().rfind(|r| !r.copy);
        all().find(|r| version.has(r)).or_else(after)
    }
}

impl Version {
    /// Whether the note had this revision or a later one of the same part.
    fn has(&self, revision: &Revision) -> bool {
        match revision.copy {
            true => self.copy && revision.seq == self.seq,
            false => revision.seq <= self.seq,
        }
    }
}

fn title(manifest: &Part) -> &str {
    manifest.doc["title"].as_str().unwrap_or_default()
}

impl Old {
    pub fn title(&self) -> &str {
        title(&self.manifest)
    }

    /// A Word file instead of pages.
    pub fn is_word(&self) -> bool {
        self.manifest.doc["word"].is_string()
    }
}

impl<L: Library, H: Http> Client<'_, L, H> {
    /// Tells how many of how many parts are done.
    // shortcut: a request for every page, so 1000 pages take a minute. Let the server list all of
    // them at once when somebody has to wait for it.
    pub fn history(
        &mut self,
        note: Uuid,
        mut tell: impl FnMut(usize, usize),
    ) -> Result<History, Error> {
        let parts = match self.api.note(note) {
            Err(e) if is(&e, Problem::NotFound) => return Ok(History::default()), // not sent yet
            parts => parts?,
        };
        let mut revisions = Vec::new();
        for (n, part) in parts.iter().enumerate() {
            tell(n, parts.len());
            revisions.extend(self.api.history(note, part.part)?);
        }
        Ok(History::new(revisions))
    }

    /// The deleted notes that the server still has the content of, the last one first.
    // shortcut: a request for every note that was ever deleted. Let the server leave out those
    // without content when somebody has to wait for it.
    pub fn deleted(&mut self) -> Result<Vec<Deleted>, Error> {
        let (mut marks, _) = self.all_changes(0)?;
        marks.retain(|r| r.part == MANIFEST && r.body.is_empty());
        marks.sort_by_key(|r| Reverse(r.seq));
        let mut deleted = Vec::new();
        for mark in marks {
            let history = History::new(self.api.history(mark.note, MANIFEST)?);
            let versions = history.versions();
            let last = versions.iter().find(|v| !v.copy);
            let Some(last) = last.and_then(|last| history.manifest(last)) else {
                continue;
            };
            let title = match self.open(last) {
                Ok(part) => part.map(|p| title(&p).to_string()).unwrap_or_default(),
                // It is in the list anyway: bringing it back tells what is wrong.
                Err(Error::Damaged(_) | Error::TooNew) => String::new(),
                Err(e) => return Err(e),
            };
            let (note, at) = (mark.note, mark.at);
            deleted.push(Deleted { note, title, at });
        }
        Ok(deleted)
    }

    pub fn look(&mut self, history: &History, version: &Version) -> Result<Old, Error> {
        let gone = Error::Damaged("this version is not there any more");
        let revision = history.manifest(version).ok_or(gone.clone())?;
        let manifest = self.open(revision)?.ok_or(gone)?;
        let named = page_ids(&manifest.doc);
        let pages = named.iter().filter_map(|page| history.page(version, *page));
        let pages: Vec<Revision> = pages.cloned().collect();
        let is_new = |r: &Revision| (r.seq, r.copy) == (version.seq, version.copy);
        Ok(Old {
            note: revision.note,
            changed: pages.iter().position(is_new),
            missing: named.len() - pages.len(),
            manifest,
            pages,
        })
    }

    fn open_page(&mut self, revision: &Revision) -> Result<Part, Error> {
        let missing = Error::Damaged("a page is missing");
        let mut part = self.open(revision)?.ok_or(missing)?;
        give_ids(&mut part.doc);
        Ok(part)
    }

    /// One of `Old::pages`, as this program shows it.
    pub fn page(&mut self, revision: &Revision) -> Result<Value, Error> {
        let page = self.open_page(revision)?.doc;
        shown(&page, self.reader).ok_or(Error::TooNew)
    }

    /// Makes a new note of an old version. It is sent like every other.
    pub fn bring_back(&mut self, old: &Old, title: &str, now: i64) -> Result<Uuid, Error> {
        if old.pages.is_empty() && old.missing > 0 {
            return Err(Error::Damaged("no page of this version is left"));
        }
        let mut change = Change {
            // It remembers whether this program knew everything in it.
            record: Some(Record::default()),
            modified: now,
            ..Change::default()
        };
        let mut files = old.manifest.files.clone();
        for revision in &old.pages {
            let part = self.open_page(revision)?;
            files.extend(part.files);
            let page = shown(&part.doc, self.reader).ok_or(Error::TooNew)?;
            change.show(revision.part, &page);
            let all = Common::new(part.doc, self.reader);
            if all.read.is_some() {
                change.synced.push((revision.part, Some(all.to_text())));
            }
        }
        let pages: Vec<Uuid> = old.pages.iter().map(|r| r.part).collect();
        let mut doc = old.manifest.doc.clone();
        doc["title"] = title.into();
        set_page_ids(&mut doc, &pages);
        // It goes where the note lies today: people want back what they wrote, not its old place.
        // A note that cannot be read must not keep an old version from coming back.
        if let Ok(Some(today)) = self.full(old.note, MANIFEST) {
            doc["folder"] = today.get("folder").cloned().unwrap_or_default();
        }
        change.mark = pages.into_iter().chain([MANIFEST]).collect();
        change.show(MANIFEST, &doc);
        let all = Common { doc, read: None }.to_text();
        change.synced.push((MANIFEST, Some(all)));

        let new = Uuid::new_v4();
        self.fetch_files(new, old.note, &files, &mut change)?;
        match self.apply(new, Some(None), change)? {
            true => Ok(new),
            false => Err(Error::Library("The note is there already".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Hash;

    fn revision(part: Uuid, seq: u64, copy: bool, has_content: bool) -> Revision {
        Revision {
            note: Uuid::from_u128(1),
            part,
            rev: Uuid::from_u128(seq.into()),
            seq,
            at: seq as i64,
            device: "Mac".into(),
            body: has_content.then(|| Hash::of(b"")).into_iter().collect(),
            copy,
        }
    }

    #[test]
    fn a_version_has_what_was_there_at_its_time() {
        let [first, second] = [2, 3].map(Uuid::from_u128);
        let history = History::new(vec![
            revision(first, 1, false, true), // before the first manifest
            revision(second, 1, false, true),
            revision(MANIFEST, 2, false, true),
            revision(first, 5, false, true),
            revision(first, 7, true, true),
            revision(second, 7, false, true),
            revision(MANIFEST, 9, false, true),
            revision(second, 9, false, false), // deleted
            revision(first, 10, false, true),
        ]);
        let versions = history.versions();
        let seen: Vec<_> = versions.iter().map(|v| (v.seq, v.copy)).collect();
        // Without 10, which is the present, and 1, when the note was not complete.
        assert_eq!(
            seen,
            [(9, false), (7, false), (7, true), (5, false), (2, false)]
        );
        let pages = |version| [first, second].map(|p| history.page(version, p).unwrap());
        let seen = versions.iter().map(|v| pages(v).map(|r| (r.seq, r.copy)));
        let expected = [
            [(5, false), (7, false)],
            [(5, false), (7, false)],
            [(7, true), (7, false)],
            [(5, false), (1, false)],
            [(1, false), (1, false)],
        ];
        assert_eq!(seen.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_conflict_copy_wins_only_when_looking_at_that_copy() {
        let page = Uuid::from_u128(2);
        let history = History::new(vec![
            revision(MANIFEST, 1, false, true),
            revision(page, 1, false, true),
            revision(MANIFEST, 1, true, true),
            revision(page, 1, true, true),
            revision(page, 2, false, true),
        ]);
        let versions = history.versions();
        assert_eq!(versions.len(), 2);
        for (version, copy) in versions.iter().zip([false, true]) {
            assert_eq!(version.copy, copy);
            assert_eq!(history.manifest(version).unwrap().copy, copy);
            assert_eq!(history.page(version, page).unwrap().copy, copy);
        }
    }

    #[test]
    fn a_page_that_was_thinned_out_comes_from_another_time() {
        let page = Uuid::from_u128(2);
        let mut all = vec![
            revision(MANIFEST, 1, false, true),
            revision(page, 8, false, true),
            revision(page, 9, false, true),
            revision(MANIFEST, 10, false, false),
        ];
        let history = History::new(all.clone());
        let versions = history.versions();
        // The note is deleted, so its last version is an old one, too.
        assert_eq!(
            versions.iter().map(|v| v.seq).collect::<Vec<_>>(),
            [9, 8, 1]
        );
        assert_eq!(history.page(&versions[2], page).unwrap().seq, 8);
        all.retain(|r| r.part == MANIFEST);
        let history = History::new(all);
        assert!(history.page(&history.versions()[0], page).is_none());
        assert!(History::default().versions().is_empty());
    }
}
