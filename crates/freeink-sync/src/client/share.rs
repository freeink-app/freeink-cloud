//! Shares a copy of a note with everybody who has the link.

use super::{Client, Library, Sending, TRIES, page_ids, push::PUSH_TEXT};
use crate::Error;
use crate::api::Http;
use crate::content::{Common, pdf_of};
use crate::share::Budget;
use crate::wire::{LinkPart, MANIFEST, MAX_LINK_PAGES, Problem, PutLink};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

impl<L: Library, H: Http> Client<'_, L, H> {
    /// Sends a note as it is in the library now, also if the server does not have it yet. Returns
    /// when the link ends. `share::Address::new` writes the link.
    ///
    /// For a new link, `link` is a new `Uuid::new_v4()`. With that of an old one, whoever opens it
    /// gets this copy from now on, and it lives `days` from today. If this fails, call it again
    /// with the same id: what has arrived is not sent again. `tell` hears how many of how many
    /// parts are done.
    ///
    /// The note goes out as a whole, with what the user may not see any more: ink below an eraser,
    /// and all pages of the PDF. `docs/PROTOCOL.md` says under "Links" how to find both. Save what
    /// is on the screen first. A note that is deleted before the server ever had it does not end
    /// its links: call `Api::end_link`.
    ///
    /// Refused as `NotFound` if the link has ended, the note is deleted on the server, or the
    /// server has no links. As `TooLarge` if the note is too large, and as `QuotaExceeded` if the
    /// account is full or has too many links.
    pub fn share(
        &mut self,
        note: Uuid,
        link: Uuid,
        days: u32,
        mut tell: impl FnMut(usize, usize),
    ) -> Result<i64, Error> {
        for _ in 0..TRIES {
            let missing = Error::Damaged("the note is not here");
            let version = self.library.local(note)?.ok_or(missing)?.version;
            let parts = self.send_copy(note, link, &mut tell);
            if self
                .library
                .local(note)?
                .is_none_or(|l| l.version != version)
            {
                continue; // the pages may be from two moments. Most of them are sent already
            }
            let new = PutLink {
                note,
                days,
                parts: parts?,
            };
            match self.api.put_link(link, &new) {
                Err(Error::Refused(Problem::MissingObjects, ..)) => {}
                done => return done.map(|done| done.until),
            }
        }
        Err(Error::Library("The note changes all the time".into()))
    }

    /// Uploads the parts of a copy, some at a time.
    fn send_copy(
        &mut self,
        note: Uuid,
        link: Uuid,
        tell: &mut impl FnMut(usize, usize),
    ) -> Result<Vec<LinkPart>, Error> {
        let key = self.key.of_link(link);
        let missing = Error::Damaged("a page is missing");
        let mut manifest = self.full(note, MANIFEST)?.ok_or(missing.clone())?;
        if let Some(fields) = manifest.as_object_mut() {
            // Not the folder, nor what this program does not know: it cannot tell whether that is
            // for others.
            fields.retain(|key, _| ["title", "created", "word", "pages"].contains(&&**key));
        }
        let ids = page_ids(&manifest);
        if ids.len() > MAX_LINK_PAGES {
            return Err(Budget::too_large());
        }
        let count = ids.len() + 1;
        let mut todo = [MANIFEST].into_iter().chain(ids).peekable();
        let mut manifest = Some(manifest);
        let (mut budget, mut files) = (Budget::default(), HashSet::new());
        let mut done = Vec::new();
        while todo.peek().is_some() {
            tell(done.len(), count);
            let (mut some, mut size) = (Vec::new(), 0);
            while let Some(part) = todo.next_if(|_| size <= PUSH_TEXT) {
                let doc = match part {
                    MANIFEST => manifest.take(),
                    page => self.full(note, page)?,
                };
                let doc = doc.ok_or(missing.clone())?;
                size += doc.to_string().len();
                some.push(Sending {
                    part,
                    rev: Uuid::nil(), // comes from the content
                    content: Some(Common { doc, read: None }),
                    modified: 0,
                    copy: false,
                });
            }
            let sealed = self.seal(note, &some, (&key, link), |sending, part, json| {
                budget.part(json.len() as u64)?;
                budget.pictures(part)?;
                let word = part.doc.get("word").and_then(Value::as_str);
                for file in word.into_iter().chain(pdf_of(&part.doc)) {
                    if files.insert(file.to_string()) {
                        budget.take(part.files.get(file).map_or(0, |file| file.size))?;
                    }
                }
                Ok(key.revision(sending.part, json))
            })?;
            self.upload(note, &sealed, None)?;
            done.extend(sealed.parts.into_iter().map(|p| LinkPart {
                part: p.part,
                rev: p.rev,
                body: p.body,
                files: p.files,
            }));
        }
        tell(count, count);
        Ok(done)
    }
}
