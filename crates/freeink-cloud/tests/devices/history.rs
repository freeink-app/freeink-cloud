//! Old versions of notes, and bringing them back.

use crate::Device;
use crate::common::library::{Note, Program, Shared, page_ids};
use crate::common::{Folder, Server};
use crate::writer::large_word_file;
use freeink_sync::Error;
use freeink_sync::api::{Api, Http, Request, Secret};
use freeink_sync::client::{Client, Library};
use freeink_sync::crypto::Key;
use freeink_sync::wire::{MANIFEST, Problem};
use serde_json::{Value, json};
use uuid::Uuid;

impl Device {
    /// The user brings some version of some note back. A bad network or a crash may end that.
    pub fn bring_something_back(&mut self) -> Result<(), Error> {
        let notes = self.library.recorded()?;
        let random = &mut self.api.http.random;
        let Some(note) = random.pick(&notes).copied() else {
            return Ok(());
        };
        let (n, looks) = (random.below(100), random.below(3));
        let nobody_writes = self.api.http.faults == 0;
        let is_old = self.program.old.get();
        let shared = self.library.clone();
        let present = || shared.0.borrow().notes.get(&note).cloned();
        let before = present();

        let mut client = self.client();
        let history = client.history(note, |_, _| ())?;
        let versions = history.versions();
        if versions.is_empty() {
            return Ok(());
        }
        let version = &versions[n % versions.len()];
        // Whoever looks for hours may find that a version was thinned out.
        let is_gone =
            |e: &Error| !nobody_writes && matches!(e, Error::Refused(Problem::NotFound, ..));
        let old = match client.look(&history, version) {
            Err(e) if is_gone(&e) => return Ok(()),
            old => old?,
        };
        let shown = old.pages.iter().take(looks).map(|page| client.page(page));
        let back = shown.collect::<Result<Vec<_>, _>>();
        let back = back.and_then(|pages| Ok((pages, client.bring_back(&old, "back", 9)?)));
        let (pages, new) = match back {
            Err(Error::TooNew) if is_old => return Ok(()),
            Err(Error::Damaged("no page of this version is left")) => return Ok(()),
            Err(e) if is_gone(&e) => return Ok(()),
            back => back?,
        };
        let new = shared.0.borrow().notes[&new].clone();
        assert_eq!(new.pages.len(), old.pages.len());
        // One that lost a conflict may name a page that was deleted before it was sent.
        assert!(old.missing == 0 || version.copy);
        for (page, revision) in pages.iter().zip(&old.pages) {
            assert_eq!(new.pages[&revision.part], *page);
        }
        assert!(!nobody_writes || present() == before, "the note changed");
        Ok(())
    }
}

/// What the pages of a note say.
fn texts(note: &Note) -> Vec<String> {
    let ids = page_ids(&note.manifest);
    ids.iter().map(|page| text(&note.pages[page])).collect()
}

fn text(page: &Value) -> String {
    page["text"].as_str().unwrap().into()
}

/// Counts what is sent and received.
struct Line<'a> {
    server: &'a Server,
    bytes: usize,
}

impl Http for Line<'_> {
    fn send(&mut self, r: Request) -> Result<(u16, Vec<u8>), String> {
        self.bytes += r.body.len();
        let (status, answer) = (&mut &*self.server).send(r)?;
        self.bytes += answer.len();
        Ok((status, answer))
    }
}

struct Computer<'a> {
    library: Shared,
    api: Api<Line<'a>>,
    key: Key,
}

const NOTE: Uuid = Uuid::from_u128(1);

impl<'a> Computer<'a> {
    fn new(server: &'a Server, is_first: bool) -> Self {
        let mut api = Api::new(Line { server, bytes: 0 }, None);
        let access = match is_first {
            true => api.register("ann", "horse", None, "one").unwrap().0,
            false => api.sign_in("ann", "horse", "two").unwrap(),
        };
        let (library, key) = (Shared::default(), access.key);
        Self { library, api, key }
    }

    fn client<T>(&mut self, work: impl FnOnce(&mut Client<Shared, Line<'a>>) -> T) -> T {
        let mut client = Client {
            library: &mut self.library,
            api: &mut self.api,
            reader: &Program::default(),
            key: &self.key,
            program: "2",
        };
        work(&mut client)
    }

    fn sync(&mut self) {
        let report = self.client(|client| client.sync()).unwrap();
        assert_eq!(report.problem, None);
    }

    /// The first page shows a PDF, which goes when the page goes.
    fn write(&mut self, pages: &[(u128, &str)]) {
        let mut state = self.library.0.borrow_mut();
        let ids: Vec<Uuid> = pages.iter().map(|(id, _)| Uuid::from_u128(*id)).collect();
        let page = |(id, text): &(u128, &str)| {
            let mut page = json!({"text": text, "items": []});
            if *id == 10 {
                page["pdf"] = json!({"file": "pdf", "page": 0});
            }
            (Uuid::from_u128(*id), page)
        };
        let note = Note {
            manifest: json!({"title": "T", "created": 1, "word": null, "pages": ids}),
            pages: pages.iter().map(page).collect(),
            ..Note::default()
        };
        let old = state.notes.insert(NOTE, note.clone()).unwrap_or_default();
        let is_new = |id: &Uuid| old.pages.get(id) != note.pages.get(id);
        let changed: Vec<Uuid> = ids.iter().copied().filter(is_new).collect();
        state.files.remove(&(NOTE, "pdf".into()));
        if ids.contains(&Uuid::from_u128(10)) {
            let file = (NOTE, "pdf".into());
            state.files.insert(file, b"a file".to_vec());
        }
        state.save(NOTE, changed.into_iter().chain([MANIFEST]));
    }

    fn write_word(&mut self, file: &str, bytes: Vec<u8>) {
        let mut state = self.library.0.borrow_mut();
        state.files.insert((NOTE, file.into()), bytes);
        state.notes.get_mut(&NOTE).unwrap().manifest["word"] = file.into();
        state.save(NOTE, [MANIFEST]);
    }

    fn word_of(&self, note: Uuid) -> Vec<u8> {
        let state = self.library.0.borrow();
        let file = state.notes[&note].manifest["word"].as_str().unwrap();
        state.files[&(note, file.into())].clone()
    }

    /// Of every version, and whether it lost a conflict.
    fn versions(&mut self) -> Vec<(Vec<String>, bool)> {
        self.client(|client| {
            let history = client.history(NOTE, |_, _| ()).unwrap();
            let versions = history.versions();
            let mut texts = |version| {
                let old = client.look(&history, version).unwrap();
                assert_eq!((old.title(), old.missing), ("T", 0));
                let pages = old.pages.iter().map(|page| client.page(page).unwrap());
                pages.map(|page| text(&page)).collect()
            };
            versions.iter().map(|v| (texts(v), v.copy)).collect()
        })
    }

    fn bring_back(&mut self, n: usize) -> Uuid {
        self.client(|client| {
            let history = client.history(NOTE, |_, _| ()).unwrap();
            let old = client.look(&history, &history.versions()[n]).unwrap();
            client.bring_back(&old, "T (old)", 9).unwrap()
        })
    }

    fn move_to(&mut self, folder: Value) {
        let mut state = self.library.0.borrow_mut();
        state.notes.get_mut(&NOTE).unwrap().manifest["folder"] = folder;
        state.save(NOTE, [MANIFEST]);
    }

    fn folder(&self, note: Uuid) -> Value {
        self.library.0.borrow().notes[&note].manifest["folder"].clone()
    }

    fn texts(&self, note: Uuid) -> Vec<String> {
        texts(&self.library.0.borrow().notes[&note])
    }
}

#[test]
fn an_old_version_becomes_a_note_of_its_own() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let [mut first, mut second] = [true, false].map(|n| Computer::new(&server, n));
    first.write(&[(10, "one")]);
    assert_eq!(first.versions(), [], "nothing was sent yet");
    first.sync();
    assert_eq!(first.versions(), [], "there is only the present");
    first.write(&[(10, "two"), (11, "new")]);
    first.sync();
    first.write(&[(11, "new")]);
    first.sync();
    second.sync();
    let of = |texts: &[&str]| -> Vec<String> { texts.iter().map(|t| t.to_string()).collect() };
    let old = [(of(&["two", "new"]), false), (of(&["one"]), false)];
    assert_eq!(second.versions(), old);

    // The other computer never had this page, and its PDF is only in the history.
    let new = second.bring_back(1);
    assert_eq!(second.texts(new), ["one"]);
    assert_eq!(second.texts(NOTE), ["new"]);
    let file = (new, "pdf".to_string());
    assert_eq!(second.library.0.borrow().files[&file], b"a file");
    second.sync();
    first.sync();
    let note = first.library.0.borrow().notes[&new].clone();
    assert_eq!(
        (note.manifest["title"].as_str(), note.modified),
        (Some("T (old)"), 9)
    );
    assert_eq!(
        (texts(&note), first.texts(NOTE)),
        (of(&["one"]), of(&["new"]))
    );
    assert_eq!(first.library.0.borrow().files[&file], b"a file");

    // Both change the same thing: one of them is only in the history.
    first.write(&[(11, "ours")]);
    second.write(&[(11, "theirs")]);
    first.sync();
    second.sync();
    let present = second.texts(NOTE);
    let versions = second.versions();
    let copy = versions.iter().position(|v| v.1).unwrap();
    assert_ne!(versions[copy].0, present);
    let new = second.bring_back(copy);
    let both = [second.texts(new), present].concat().join(" ");
    assert!(both.contains("ours") && both.contains("theirs"), "{both}");

    // A deleted note has its last version there, too.
    let last = second.texts(NOTE);
    assert_eq!(second.client(|client| client.deleted()).unwrap(), []);
    second.library.0.borrow_mut().delete(NOTE);
    second.sync();
    let deleted = second.client(|client| client.deleted()).unwrap();
    assert_eq!((deleted[0].note, &*deleted[0].title), (NOTE, "T"));
    let versions = second.versions();
    let n = versions.iter().position(|v| !v.1).unwrap();
    assert_eq!(versions[n].0, last);
    let new = second.bring_back(n);
    second.sync();
    assert_eq!(second.texts(new), last);
    assert!(!second.library.0.borrow().notes.contains_key(&NOTE));
    // Until it is deleted for good.
    let secret = Secret::Password("horse");
    second.api.forget("ann", secret, &[NOTE]).unwrap();
    assert_eq!(second.client(|client| client.deleted()).unwrap(), []);
}

#[test]
fn an_old_version_comes_back_into_the_folder_of_today() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let [mut first, mut second] = [true, false].map(|n| Computer::new(&server, n));
    first.write(&[(11, "a")]);
    first.sync();
    for name in [json!("Math"), json!("Physics"), Value::Null] {
        first.move_to(name.clone());
        first.sync();
        second.sync();
        assert_eq!(second.folder(NOTE), name);
        let versions = second.versions().len();
        for n in 0..versions {
            let back = second.bring_back(n);
            assert_eq!(second.folder(back), name);
        }
    }
    // Both move it: nobody has to be told, and nothing goes to the history.
    first.move_to(json!("Math"));
    second.move_to(json!("Physics"));
    first.sync();
    let report = second.client(|client| client.sync()).unwrap();
    assert!(report.conflicts.is_empty());
    assert_eq!(second.folder(NOTE), "Math");
    assert!(second.versions().iter().all(|(_, copy)| !copy));
    // A deleted note comes back to where it was.
    second.library.0.borrow_mut().delete(NOTE);
    second.sync();
    let back = second.bring_back(0);
    assert_eq!(second.folder(back), "Math");
}

#[test]
fn a_note_has_a_page_after_both_sides_deleted_some() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut both = [true, false].map(|n| Computer::new(&server, n));
    both[0].write(&[(11, "a"), (12, "b")]);
    both.iter_mut().for_each(Computer::sync);
    both[0].write(&[(11, "a")]);
    both[1].write(&[(12, "b")]);
    [0, 1, 0].into_iter().for_each(|n| both[n].sync());
    for computer in &both {
        assert_eq!(computer.texts(NOTE), ["a", "b"]);
        assert!(!computer.library.0.borrow().has_work());
    }
}

/// More than one push may have.
#[test]
fn a_conflict_on_every_page_of_a_long_note_gets_into_the_history() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut both = [true, false].map(|n| Computer::new(&server, n));
    let disk = crate::common::disk::Disk::new(&folder.0.join("long.db"), &both[0].key, &[], false);
    both[0].library.0.borrow_mut().disk = Some(disk);
    let all = |text| (100..1300).map(|id| (id, text)).collect::<Vec<_>>();
    both[0].write(&all("ruled"));
    both.iter_mut().for_each(Computer::sync);
    both[0].write(&all("blank"));
    both[1].write(&all("grid"));
    both.iter_mut().for_each(Computer::sync);
    assert!(!both[1].library.0.borrow().has_work());
    let lost = (100..1300).filter(|id| {
        let page = both[1].api.history(NOTE, Uuid::from_u128(*id)).unwrap();
        page.iter().any(|revision| revision.copy)
    });
    assert_eq!(lost.count(), 1200);

    // Deleting more than 1000 pages also takes two pushes, even if the program stops right after
    // the first one finishes and the other computer writes meanwhile.
    both[0].write(&all("plain"));
    both.iter_mut().for_each(Computer::sync);
    both[0].write(&[(100, "kept")]);
    // Step 0 is `set_position` in `pull`, step 1 writes `pending`, step 2 finishes the first push.
    both[0].library.0.borrow_mut().crash_in = Some((2, true));
    assert!(both[0].client(|c| c.sync()).is_err());
    both[0].library.0.borrow_mut().crash_in = None;
    assert!(both[0].library.0.borrow().records[&NOTE].pending.is_none());
    assert!(both[0].library.0.borrow().has_work());
    both[1].sync();
    both[1].write(&[(100, "edited there")]);
    both[1].sync();
    both[0].sync();
    both[1].sync();
    assert!(!both[0].library.0.borrow().has_work());
    let active = both[0]
        .api
        .note(NOTE)
        .unwrap()
        .into_iter()
        .filter(|r| !r.body.is_empty())
        .count();
    assert_eq!(
        active, 2,
        "only the manifest and the one remaining page stay"
    );
}

#[test]
fn only_what_changed_in_a_large_word_file_is_sent() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut both = [true, false].map(|n| Computer::new(&server, n));
    let texts = ["one ".repeat(10_000), "two and more ".repeat(5_000)];
    let [old, new] = texts.map(|text| large_word_file(text, "abc"));
    both[0].write(&[(11, "a")]);
    both[0].write_word("old", old.clone());
    both.iter_mut().for_each(Computer::sync);
    assert!(both.iter().all(|c| c.api.http.bytes > old.len()));
    both[0].write_word("new", new.clone());
    for computer in &mut both {
        computer.api.http.bytes = 0;
        computer.sync();
        assert!(computer.word_of(NOTE) == new);
        // The text has 65 KB.
        let bytes = computer.api.http.bytes;
        assert!((65_000..70_000).contains(&bytes), "{bytes}");
    }
    // The pictures are here, and only the old text comes from the server.
    both[1].api.http.bytes = 0;
    let back = both[1].bring_back(0);
    assert!(both[1].word_of(back) == old);
    let bytes = both[1].api.http.bytes;
    assert!((40_000..50_000).contains(&bytes), "{bytes}");
    both[1].sync();
    both[0].sync();
    assert!(both[0].word_of(back) == old);
}
