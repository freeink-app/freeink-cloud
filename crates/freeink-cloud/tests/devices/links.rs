//! The devices also share notes. Whoever has a link gets one of the copies that were made for it,
//! never a mixture of two and never anything after its end.

use crate::common::Server;
use crate::common::library::{Note, Program, files_of, page_ids};
use crate::{Device, World, view};
use freeink_cloud::upkeep::count_bytes;
use freeink_sync::Error;
use freeink_sync::content::pdf_of;
use freeink_sync::merge::same;
use freeink_sync::share::{Address, Piece, open};
use freeink_sync::wire::Problem;
use serde_json::Value;
use std::collections::BTreeMap;
use std::rc::Rc;
use uuid::Uuid;

/// A note with its files, for each page what was shared.
#[derive(Debug, Clone, Default)]
struct Copy {
    title: Value,
    pages: Vec<Value>,
    /// The content in the place of the ids.
    files: Vec<Vec<u8>>,
}

#[derive(Default)]
pub struct Links {
    all: BTreeMap<Uuid, Link>,
}

struct Link {
    note: Uuid,
    address: Address,
    /// Each copy that a device was about to send, and what this device knows.
    copies: Vec<(Copy, Program)>,
    has_ended: bool,
}

impl Copy {
    fn new(manifest: &Value, pages: Vec<Value>, file: impl Fn(&str) -> Vec<u8>) -> Self {
        let word = manifest["word"].as_str().into_iter();
        let files = word.chain(pages.iter().filter_map(pdf_of)).map(file);
        let files = files.collect();
        let without_file = pages.into_iter().map(|mut page| {
            if pdf_of(&page).is_some() {
                page["pdf"]["file"].take();
            }
            page
        });
        Self {
            title: manifest["title"].clone(),
            pages: without_file.collect(),
            files,
        }
    }

    fn is(&self, other: &Self, program: &Program) -> bool {
        let pages = self.pages.iter().zip(&other.pages);
        let is_same = |(a, b)| same(&view(a, program), &view(b, program));
        self.title == other.title
            && self.files == other.files
            && self.pages.len() == other.pages.len()
            && { pages }.all(is_same)
    }
}

/// What a stranger gets.
fn get(server: &Server, address: &Address) -> Result<Copy, Error> {
    let (mut note, mut files) = (Note::default(), BTreeMap::<String, Vec<u8>>::new());
    open(server, address, |piece| {
        match piece {
            Piece::Begin { manifest } => note.manifest = manifest,
            Piece::Page { page, doc } => _ = note.pages.insert(page, doc),
            Piece::File { file, bytes, .. } => files.entry(file).or_default().extend(bytes),
        }
        Ok(())
    })?;
    assert!(files_of(&note).all(|file| files.contains_key(file)));
    let pages = page_ids(&note.manifest)
        .into_iter()
        .map(|id| note.pages[&id].clone());
    Ok(Copy::new(&note.manifest, pages.collect(), |file| {
        files[file].clone()
    }))
}

impl Device {
    /// Makes a link, sends another copy to one, or ends one.
    pub fn use_links(&mut self) {
        let random = &mut self.api.http.random;
        let notes: Vec<Uuid> = self.library.0.borrow().notes.keys().copied().collect();
        let Some(note) = random.pick(&notes).copied() else {
            return;
        };
        let world = self.world.clone();
        let there: Vec<Uuid> = {
            let links = world.links.borrow();
            let living = links.all.iter().filter(|(_, link)| !link.has_ended);
            living.map(|(id, _)| *id).collect()
        };
        let old = random.pick(&there).copied().filter(|_| random.chance(60));
        if let Some(link) = old.filter(|_| random.chance(30)) {
            match self.api.end_link(link) {
                Ok(()) => {
                    world
                        .links
                        .borrow_mut()
                        .all
                        .get_mut(&link)
                        .unwrap()
                        .has_ended = true
                }
                Err(Error::Offline(_)) => {}
                Err(e) => panic!("{e:?}"),
            }
            return;
        }
        let link = old.unwrap_or_else(|| self.api.http.random.id());
        let note = old.map_or(note, |link| world.links.borrow().all[&link].note);
        match self.share(note, link) {
            Ok(()) | Err(Error::Offline(_)) => {}
            // It ended meanwhile, or another device deleted the note.
            Err(Error::Refused(Problem::NotFound, ..)) => {}
            Err(Error::Library(why)) => assert_eq!(why, "The note changes all the time"),
            Err(Error::Damaged("the note is not here")) => {}
            Err(e) => panic!("{e:?}"),
        }
    }

    fn share(&mut self, note: Uuid, link: Uuid) -> Result<(), Error> {
        let (world, library) = (self.world.clone(), self.library.clone());
        let is_old = self.program.old.get();
        let address = Address::new("https://notes.example.org", link, &self.key).unwrap();
        let shared = self.client().share(note, link, 30, |done, all| {
            let state = library.0.borrow();
            // After the last one no request comes before the client looks whether it is the same
            // note as before.
            let Some(now) = state.notes.get(&note).filter(|_| done == all) else {
                return;
            };
            let pages = page_ids(&now.manifest)
                .into_iter()
                .map(|id| now.pages[&id].clone());
            let file = |file: &str| state.files[&(note, file.into())].clone();
            let copy = Copy::new(&now.manifest, pages.collect(), file);
            let mut links = world.links.borrow_mut();
            let of_link = links.all.entry(link).or_insert_with(|| Link {
                note,
                address: address.clone(),
                copies: Vec::new(),
                has_ended: false,
            });
            // Right after an update, the note has things that the program did not know before. They
            // are shared, but the page shows them only after the next sync.
            let mut synced = now
                .pages
                .keys()
                .filter_map(|p| state.synced.get(&(note, *p)));
            let is_partly = synced.any(|both| both.read.is_some());
            let old = Rc::new((is_old || is_partly).into());
            of_link.copies.push((copy, Program { old }));
        });
        shared.map(drop)
    }

    /// In the end, over a good connection.
    pub fn check_links(&mut self, seed: u64) {
        let at = format!("seed {seed}");
        let world = self.world.clone();
        look(&world, seed);
        for info in self.api.links().unwrap() {
            let (link, note) = (info.link, info.note);
            if !self.library.0.borrow().notes.contains_key(&note) {
                // Only one that was deleted before the server ever had it.
                let known = self.api.note(note);
                assert!(
                    matches!(known, Err(Error::Refused(Problem::NotFound, ..))),
                    "{at}: the link of a deleted note lives"
                );
                self.api.end_link(link).unwrap();
                continue;
            }
            self.share(note, link).unwrap();
            let links = world.links.borrow();
            let (newest, program) = links.all[&link].copies.last().unwrap();
            let got = get(&world.server.borrow(), &links.all[&link].address).unwrap();
            assert!(newest.is(&got, program), "{at}: not the newest copy");
        }

        // Nothing stays behind, and it was counted right all the time.
        let bytes = |device: &mut Self| device.api.account().unwrap().bytes;
        let is_counted = |device: &mut Self| {
            let before = bytes(device);
            let server = world.server.borrow();
            server.cloud.db.write(|tx| count_bytes(tx, 1)).unwrap();
            assert_eq!(bytes(device), before, "{at}");
        };
        let upkeep = world.server.borrow().cloud.upkeep(freeink_cloud::now());
        upkeep.unwrap();
        is_counted(self);
        let note = self.library.0.borrow().notes.keys().next().copied();
        if let Some(note) = note {
            self.share(note, Uuid::from_u128(1)).unwrap();
            is_counted(self);
        }
        for link in self.api.links().unwrap() {
            self.api.end_link(link.link).unwrap();
        }
        is_counted(self);
        let nothing_left = |tx: &rusqlite::Transaction| {
            let sql = "SELECT count(*) FROM link_objects";
            Ok(tx.query_row(sql, [], |r| r.get::<_, i64>(0))?)
        };
        let left = world.server.borrow().cloud.db.read(nothing_left).unwrap();
        assert_eq!(left, 0, "{at}");
    }
}

/// Opens every link.
pub fn look(world: &World, seed: u64) {
    let (server, links) = (world.server.borrow(), world.links.borrow());
    for (id, link) in &links.all {
        match get(&server, &link.address) {
            Ok(got) => {
                assert!(!link.has_ended, "seed {seed}: {id} is back");
                let mut copies = link.copies.iter();
                let is_one = copies.any(|(copy, program)| copy.is(&got, program));
                assert!(is_one, "seed {seed}: {id} shows what nobody shared");
            }
            // Its request was lost, its note is deleted, or it has ended.
            Err(Error::Refused(Problem::NotFound, ..)) => {}
            Err(e) => panic!("seed {seed}: {e:?}"),
        }
    }
}

/// The server was set back, which ends all links.
pub fn forget_all(world: &World) {
    let mut links = world.links.borrow_mut();
    let server = world.server.borrow();
    for link in links.all.values_mut() {
        assert!(get(&server, &link.address).is_err());
        link.has_ended = true;
    }
}
