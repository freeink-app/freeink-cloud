//! Several devices of one user write offline, at the same time and over a bad connection. In the
//! end all of them have the same notes, and nothing is lost that a user did not remove.
//!
//! Every change leaves a stamp such as `s17.` in what it writes. Each stamp must be in a note, in
//! the history, or in something that a user replaced or deleted.
//!
//! `SEEDS=100..200 cargo test --release --test devices` tries other random numbers.

#[path = "../common/mod.rs"]
mod common;
mod history;
mod links;
mod writer;

use common::disk::Disk;
use common::library::{Note, Program, Shared};
use common::{Folder, Random, Server, config as config_of};
use freeink_cloud::config::Config;
use freeink_cloud::{backup, now, repair};
use freeink_sync::Error;
use freeink_sync::api::{Api, Http, Request, Secret};
use freeink_sync::client::{Client, Library, Report};
use freeink_sync::content::{Common, Part, pdf_of};
use freeink_sync::crypto::Key;
use freeink_sync::files::FileRef;
use freeink_sync::merge::same;
use freeink_sync::wire::{MANIFEST, Revision};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use uuid::Uuid;
use writer::{copies, line_of, stamps_in, write};

/// What all devices share: the server and the stamps.
struct World {
    server: RefCell<Server>,
    /// The recovery code.
    code: RefCell<String>,
    stamps: Cell<u64>,
    /// Those that a user removed.
    removed: RefCell<BTreeSet<String>>,
    links: RefCell<links::Links>,
    /// The one that is at work is not here.
    devices: RefCell<Vec<Option<Device>>>,
}

struct Device {
    world: Rc<World>,
    library: Shared,
    program: Program,
    api: Api<Network>,
    key: Key,
}

/// Loses, repeats and delays requests.
struct Network {
    world: Rc<World>,
    library: Shared,
    random: Random,
    /// In percent.
    faults: usize,
    late: Vec<(&'static str, String, Option<String>, Vec<u8>)>,
    program: Program,
    /// How many requests there were.
    count: usize,
}

impl Http for Network {
    fn send(&mut self, r: Request) -> Result<(u16, Vec<u8>), String> {
        self.count += 1;
        if self.faults > 0 && self.random.chance(8) {
            // The user goes on while the client waits for the server.
            write(&self.world, &self.library, &mut self.random, &self.program);
        }
        if self.faults > 0 && self.random.chance(4) {
            // Or another device is faster.
            let n = self.random.below(3);
            self.world.clone().with(n, |other| {
                other.write();
                let _ = other.sync();
            });
        }
        let server = self.world.server.borrow();
        if self.faults > 0 && self.random.chance(1) {
            // The device is so slow that what it heard of is thinned out meanwhile.
            server.cloud.thin_recent(now() + 2 * 60 * 60).unwrap();
        }
        let send = || server.send(r.method, &r.path, r.token, r.body.clone());
        let chance = self.random.below(100 * 5);
        match chance.checked_div(self.faults).unwrap_or(5) {
            0 => {
                let token = r.token.map(String::from);
                self.late.push((r.method, r.path, token, r.body));
                Err("the request is lost, or late".into())
            }
            1 => {
                send();
                Err("the answer is lost".into())
            }
            2 => {
                send();
                Ok(send())
            }
            3 if r.method == "PUT" => {
                let half = r.body[..r.body.len() / 2].to_vec();
                server.send(r.method, &r.path, r.token, half);
                Err("the connection broke".into())
            }
            4 if !self.late.is_empty() => {
                let late = self.late.swap_remove(self.random.below(self.late.len()));
                server.send(late.0, &late.1, late.2.as_deref(), late.3);
                Ok(send())
            }
            _ => Ok(send()),
        }
    }
}

impl World {
    /// Unless this one is already at work.
    fn with(&self, n: usize, work: impl FnOnce(&mut Device)) {
        let device = self.devices.borrow_mut()[n].take();
        if let Some(mut device) = device {
            work(&mut device);
            self.devices.borrow_mut()[n] = Some(device);
        }
    }

    fn each(&self, mut work: impl FnMut(&mut Device)) {
        let count = self.devices.borrow().len();
        (0..count).for_each(|n| self.with(n, &mut work));
    }

    fn stamp(&self) -> String {
        self.stamps.set(self.stamps.get() + 1);
        format!("s{}.", self.stamps.get())
    }

    fn remove(&self, what: &Value) {
        let stamps = stamps_in(&what.to_string());
        self.removed.borrow_mut().extend(stamps);
    }

    fn remove_file(&self, bytes: &[u8]) {
        self.remove(&String::from_utf8_lossy(bytes).into());
    }

    /// With the PDF that it shows.
    fn remove_page(&self, note: Uuid, page: &Value, files: &BTreeMap<(Uuid, String), Vec<u8>>) {
        self.remove(page);
        let pdf = pdf_of(page).and_then(|pdf| files.get(&(note, pdf.into())));
        pdf.into_iter().for_each(|bytes| self.remove_file(bytes));
    }
}

impl Device {
    fn client(&mut self) -> Client<'_, Shared, Network> {
        Client {
            library: &mut self.library,
            api: &mut self.api,
            reader: &self.program,
            key: &self.key,
            program: if self.program.old.get() { "1" } else { "2" },
        }
    }

    fn sync(&mut self) -> Result<Report, Error> {
        self.client().sync()
    }

    fn update(&mut self) {
        self.program.old.set(false);
        self.library.0.borrow_mut().update();
    }

    fn write(&mut self) {
        let network = &mut self.api.http;
        write(
            &self.world,
            &self.library,
            &mut network.random,
            &self.program,
        );
    }

    /// The content of some revisions on the server.
    fn history(&mut self, which: fn(&Revision) -> bool) -> String {
        let notes = self.library.recorded().unwrap();
        let of_notes = notes.into_iter().map(|note| self.history_of(note, which));
        of_notes.collect()
    }

    fn history_of(&mut self, note: Uuid, which: fn(&Revision) -> bool) -> String {
        let mut all = String::new();
        for part in self.api.note(note).unwrap() {
            let history = self.api.history(note, part.part).unwrap();
            for old in history.iter().filter(|r| which(r) && !r.body.is_empty()) {
                let objects = old.body.iter().map(|h| self.api.get(*h).unwrap());
                let objects: Vec<_> = objects.collect();
                let key = self.key.of_note(note);
                let part = Part::open(&objects, &key, note, old.part, old.rev).unwrap();
                all += &part.doc.to_string();
                for file in part.files.values() {
                    all += &String::from_utf8_lossy(&self.file(file));
                }
            }
        }
        all
    }

    fn file(&mut self, file: &FileRef) -> Vec<u8> {
        let all = file.objects.len();
        let pieces = file.objects.iter().enumerate().flat_map(|(n, object)| {
            let (key, n, all) = match file.parts.get(n) {
                Some(part) => (&part.key, 0, 1),
                None => (&file.key, n, all),
            };
            let place = [n, all].map(|n| (n as u32).to_be_bytes()).concat();
            let place = [b"file", &place[..]].concat();
            let sealed = self.api.get(*object).unwrap();
            Key::from_text(key).unwrap().open(&place, &sealed).unwrap()
        });
        pieces.collect()
    }

    /// The user wants the space of deleted notes back at once.
    fn forget_deleted(&mut self) {
        for note in self.library.recorded().unwrap() {
            let parts = self.api.note(note).unwrap_or_default();
            if !parts
                .iter()
                .any(|p| p.part == MANIFEST && p.body.is_empty())
            {
                continue;
            }
            let gone = self.history_of(note, |_| true);
            self.world.removed.borrow_mut().extend(stamps_in(&gone));
            let code = self.world.code.borrow().clone();
            (self.api.forget("ann", Secret::RecoveryCode(&code), &[note])).unwrap();
            assert!(self.history_of(note, |_| true).is_empty());
        }
    }
}

struct Plan {
    seed: u64,
    rounds: usize,
    faults: usize,
    /// The server is set back to a backup in the middle.
    restore: bool,
}

fn run(plan: Plan) {
    let seed = plan.seed;
    let folder = Folder::new();
    let at = |name: &str| folder.0.join(name);
    let mut random = Random(seed);
    let world = Rc::new(World {
        server: RefCell::new(Server::with(config_of(&at("first")))),
        code: RefCell::default(),
        stamps: Cell::new(0),
        removed: RefCell::default(),
        links: RefCell::default(),
        devices: RefCell::default(),
    });
    let network = |random: &mut Random, library: &Shared, program: &Program| Network {
        world: world.clone(),
        library: library.clone(),
        random: Random(random.below(usize::MAX) as u64),
        faults: 0,
        late: Vec::new(),
        count: 0,
        program: program.clone(),
    };
    for n in 0..3 {
        let (library, program) = (Shared::default(), Program::default());
        program.old.set(n == 2);
        let mut api = Api::new(network(&mut random, &library, &program), None);
        let password = "correct horse";
        let access = match n {
            0 => {
                let (access, code) = api.register("ann", password, None, "one").unwrap();
                world.code.replace(code);
                access
            }
            _ => api.sign_in("Ann", password, "more").unwrap(),
        };
        let device = Device {
            world: world.clone(),
            library,
            program,
            api,
            key: access.key,
        };
        world.devices.borrow_mut().push(Some(device));
    }

    let mut before = Vec::new();
    if seed.is_multiple_of(3) {
        let devices = world.devices.borrow();
        let libraries = devices.iter().flatten().take(2);
        let libraries: Vec<_> = libraries
            .map(|d| (d.library.clone(), d.key.clone()))
            .collect();
        before = copies(&world, &mut random, &libraries);
    }
    for (n, device) in world.devices.borrow().iter().flatten().enumerate() {
        let notes = before.get(n..=n).unwrap_or_default();
        // One of them is a FreeInk that does not know about the cloud.
        let disk = Disk::new(&at(&format!("{n}.db")), &device.key, notes, n == 1);
        device.library.0.borrow_mut().disk = Some(disk);
    }

    // What a restored server cannot get back.
    let mut lost = BTreeSet::new();
    for round in 0..plan.rounds {
        world.with(random.below(3), |device| {
            (0..random.below(6)).for_each(|_| device.write());
            if random.chance(20) {
                let steps = (random.below(12), random.chance(50));
                device.library.0.borrow_mut().crash_in = Some(steps);
            }
            device.api.http.faults = if random.chance(70) { plan.faults } else { 0 };
            let looks_back = random.chance(5);
            let synced = device.sync().and_then(|report| {
                assert_eq!(report.problem, None, "seed {seed}");
                match looks_back {
                    true => device.bring_something_back(),
                    false => Ok(()),
                }
            });
            match synced {
                Ok(()) | Err(Error::Offline(_) | Error::Library(_)) => {}
                Err(e) => panic!("seed {seed}: {e:?}"),
            }
            device.library.0.borrow_mut().crash_in = None;
            if random.chance(40) {
                device.use_links();
            }
        });
        links::look(&world, seed);
        if random.chance(10) {
            // Two hours later, so only few old versions are left.
            let later = now() + 2 * 60 * 60;
            world.server.borrow().cloud.upkeep(later).unwrap();
        }
        if random.chance(10) {
            world.with(random.below(3), |device| {
                device.api.http.faults = 0;
                device.forget_deleted();
            });
        }
        if round == plan.rounds / 2 && seed.is_multiple_of(2) {
            world.with(2, Device::update);
        }
        let to = at("backup").to_string_lossy().to_string();
        if plan.restore && round == plan.rounds / 3 {
            backup::backup(&world.server.borrow().cloud.config, &to).unwrap();
        }
        if plan.restore && round == plan.rounds * 2 / 3 {
            world.each(|device| device.api.http.faults = 0);
            world.with(0, |device| {
                let _ = device.sync();
                lost = stamps_in(&device.history(|_| true));
            });
            world.each(|device| {
                let here = device.library.0.borrow();
                let here = here
                    .notes
                    .values()
                    .map(|n| format!("{} {:?}", n.manifest, n.pages));
                let here = stamps_in(&here.collect::<String>());
                lost.retain(|stamp| !here.contains(stamp));
            });
            let new = config_of(&at("second"));
            assert_eq!(backup::restore(&new, &to, None).unwrap(), 0);
            world.server.replace(Server::with(new));
            links::forget_all(&world);
            world.each(|device| {
                device.api.http.late.clear();
                device.api.token = None;
                device.api.sign_in("ann", "correct horse", "again").unwrap();
            });
        }
    }

    // The connection is good again, and nobody writes.
    let last = |device: &mut Device| {
        device.api.http.faults = 0;
        let report = device.sync().unwrap();
        assert_eq!(
            (report.problem, report.damaged.len()),
            (None, 0),
            "seed {seed}"
        );
    };
    (0..3).for_each(|_| world.each(last));
    compare(&world, seed);
    // The old program is updated, and shows what it could not read.
    world.each(Device::update);
    world.each(last);
    compare(&world, seed);
    // Looking for changes costs one request when there are none.
    world.each(last);
    world.each(|device| {
        device.api.http.count = 0;
        last(device);
        assert_eq!(device.api.http.count, 1, "seed {seed}");
    });

    world.with(0, |device| device.check_links(seed));
    world.with(0, |device| {
        // What lost a conflict is in a copy. The history has more than that, but nobody would look
        // for it there.
        let mut there = match plan.restore {
            true => device.history(|_| true),
            false => device.history(|revision| revision.copy),
        };
        let state = device.library.0.borrow();
        for note in state.notes.values() {
            there += &format!("{} {:?}", note.manifest, note.pages);
        }
        for bytes in state.files.values() {
            there += &String::from_utf8_lossy(bytes);
        }
        let (there, removed) = (stamps_in(&there), world.removed.borrow());
        let all = (1..=world.stamps.get()).map(|n| format!("s{n}."));
        let known = |s: &String| there.contains(s) || removed.contains(s) || lost.contains(s);
        let missing: Vec<String> = all.filter(|s| !known(s)).collect();
        assert!(missing.is_empty(), "seed {seed}: lost {missing:?}");
    });
    let config = world.server.borrow().cloud.config.clone();
    assert_eq!(repair::check(&config, None).unwrap(), []);
    if !plan.restore && seed.is_multiple_of(4) {
        move_away(&world, config_of(&at("other")), &mut random, seed);
    }
    world.each(|device| {
        let state = device.library.0.borrow();
        state.disk.iter().for_each(Disk::turn_off);
        state.check();
    });
    // The world and its devices hold each other, so the server would stay open until the program ends.
    world.devices.take();
    assert_eq!(Rc::strong_count(&world), 1);
}

/// The user takes the account to another server: turns the cloud off on every device, and on again
/// there. Only the history stays behind.
fn move_away(world: &World, config: Config, random: &mut Random, seed: u64) {
    let shown = |device: &Device| {
        let state = device.library.0.borrow();
        let notes = state.notes.values();
        let text: String = notes
            .map(|n| format!("{} {:?}", n.manifest, n.pages))
            .collect();
        (
            state.notes.keys().copied().collect::<Vec<_>>(),
            stamps_in(&text),
        )
    };
    let before = shown(world.devices.borrow()[0].as_ref().unwrap());
    world.removed.borrow_mut().clear();
    world.server.replace(Server::with(config));
    let writes = random.chance(50);
    let mut is_first = true;
    world.each(|device| {
        device.api.http.late.clear();
        device.api.token = None;
        let access = match std::mem::take(&mut is_first) {
            true => device.api.register("ann", "horse", None, "one").unwrap().0,
            false => device.api.sign_in("ann", "horse", "more").unwrap(),
        };
        device.library.0.borrow_mut().change_account(&access.key);
        device.key = access.key;
        if writes {
            device.write();
        }
    });
    let sync = |device: &mut Device| assert_eq!(device.sync().unwrap().problem, None);
    (0..3).for_each(|_| world.each(sync));
    compare(world, seed);
    world.with(0, |device| {
        let mut after = shown(device);
        if writes {
            after
                .1
                .extend(stamps_in(&device.history(|revision| revision.copy)));
            after.1.append(&mut world.removed.borrow_mut());
            let missing: Vec<_> = before.1.difference(&after.1).collect();
            assert!(
                missing.is_empty(),
                "seed {seed}: lost {missing:?} on the way"
            );
        } else {
            assert_eq!(after, before, "seed {seed}");
        }
    });
}

/// All devices have the same, as far as their program knows it.
fn compare(world: &World, seed: u64) {
    let devices = world.devices.borrow();
    let devices: Vec<&Device> = devices.iter().flatten().collect();
    assert_eq!(devices.len(), 3);
    let first = devices[0].library.0.borrow();
    for (n, device) in devices.iter().enumerate() {
        let at = format!("seed {seed}: device {n}");
        let state = device.library.0.borrow();
        assert!(!state.has_work(), "{at} has more to send");
        assert_eq!(state.position, first.position, "{at}");
        let ids = |notes: &BTreeMap<Uuid, Note>| notes.keys().copied().collect::<Vec<_>>();
        assert_eq!(ids(&state.notes), ids(&first.notes), "{at}");
        for (id, note) in &state.notes {
            let other = &first.notes[id];
            // An old program does not show the folder, but does not forget it either.
            let ours = match device.program.old.get() {
                true => state.doc(*id, MANIFEST).unwrap(),
                false => note.manifest.clone(),
            };
            let [ours, theirs] = [ours, other.manifest.clone()].map(|mut manifest| {
                let folder = manifest["folder"].take(); // no field is as good as `null`
                manifest["folder"] = folder;
                manifest
            });
            assert!(same(&ours, &theirs), "{at}\n{ours}\n{theirs}");
            for (page, doc) in &note.pages {
                // An old program has everything, and shows what it knows.
                let all = &state.synced[&(*id, *page)].doc;
                let there = &other.pages[page];
                let [ours, all, there] = [doc, all, there].map(|page| view(page, &device.program));
                assert!(same(&ours, &all), "{at}\n{}\n{}", short(&ours), short(&all));
                assert!(
                    same(&all, &there),
                    "{at}\n{}\n{}",
                    short(&all),
                    short(&there)
                );
                check_ink(doc, &at);
                assert!(pdf_of(doc).is_none_or(|pdf| state.files.contains_key(&(*id, pdf.into()))));
            }
            let word = note.manifest["word"].as_str();
            assert!(word.is_none_or(|word| state.files.contains_key(&(*id, word.into()))));
        }
    }
}

/// What was erased does not come back, and ink stays on its page.
fn check_ink(page: &Value, at: &str) {
    let mut lines: BTreeMap<&str, Vec<(u64, u64)>> = BTreeMap::new();
    for item in page["items"].as_array().unwrap() {
        if let (Some(from), Some(to)) = (item["from"].as_u64(), item["to"].as_u64()) {
            lines.entry(line_of(item)).or_default().push((from, to));
        }
        assert!(
            item.get("on").is_none_or(|on| *on == page["tag"]),
            "{at}: two pages in one"
        );
    }
    for (line, mut pieces) in lines {
        pieces.sort();
        let apart = pieces.windows(2).all(|two| two[0].1 < two[1].0);
        assert!(apart, "{at}: erased ink of {line} is back: {pieces:?}");
    }
}

fn view(page: &Value, program: &Program) -> Value {
    let both = Common::new(page.clone(), program);
    both.read.unwrap_or(both.doc)
}

/// Without the bytes of pictures.
fn short(page: &Value) -> String {
    let text = page.to_string();
    let parts = text.split("base64,").enumerate();
    let parts = parts.map(|(n, part)| match n {
        0 => part,
        _ => part.split_once('"').map_or("", |(_, rest)| rest),
    });
    parts.collect::<Vec<_>>().join("…")
}

/// Several at once: most of the time goes into waiting for the disk.
fn run_all(seeds: std::ops::Range<u64>, plan: impl Fn(u64) -> Plan + Sync) {
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= seeds.end {
                        return;
                    }
                    // The name is in the message of a panic.
                    let plan = plan(seed);
                    let thread = std::thread::Builder::new().name(format!("seed {}", plan.seed));
                    let done = thread.spawn_scoped(scope, || run(plan)).unwrap().join();
                    done.unwrap_or_else(|why| std::panic::resume_unwind(why));
                }
            });
        }
    });
}

fn seeds(usual: std::ops::Range<u64>) -> std::ops::Range<u64> {
    let Ok(text) = std::env::var("SEEDS") else {
        return usual;
    };
    let (from, to) = text.split_once("..").expect("SEEDS=from..to");
    from.parse().unwrap()..to.parse().unwrap()
}

#[test]
fn devices_come_together_and_lose_nothing() {
    run_all(seeds(0..12), |seed| Plan {
        seed,
        rounds: 40,
        faults: 10,
        restore: false,
    });
}

#[test]
fn a_restored_server_gets_back_what_the_devices_have() {
    run_all(seeds(0..8), |seed| Plan {
        seed: seed + 1_000_000,
        rounds: 30,
        faults: 5,
        restore: true,
    });
}

#[test]
fn a_note_that_is_gone_has_nothing_more_to_send() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let mut api = [server.api(), server.api()];
    let key = api[0].register("ann", "horse", None, "one").unwrap().0.key;
    api[1].sign_in("ann", "horse", "two").unwrap();
    let mut libraries = [Shared::default(), Shared::default()];
    let [first, second] = libraries.clone();
    let mut sync = |n: usize| {
        let mut client = Client {
            library: &mut libraries[n],
            api: &mut api[n],
            reader: &Program::default(),
            key: &key,
            program: "2",
        };
        client.sync()
    };
    let [note, page] = [1, 2].map(Uuid::from_u128);
    let write = |text: &str| {
        let mut state = first.0.borrow_mut();
        let manifest = json!({"title": "", "created": 1, "word": null, "pages": [page]});
        let item = json!({"type": "text", "id": "a", "text": text});
        let pages = [(page, json!({"tag": "p", "items": [item]}))].into();
        let new = Note {
            manifest,
            pages,
            ..Note::default()
        };
        state.notes.insert(note, new);
        state.save(note, [MANIFEST, page]);
    };
    write("old");
    sync(0).unwrap();
    sync(1).unwrap();
    assert!(second.0.borrow().notes.contains_key(&note));

    // The program ends when it is about to send a page. Then both delete the note.
    write("new");
    first.0.borrow_mut().crash_in = Some((1, true));
    sync(0).unwrap_err();
    assert!(first.0.borrow().records[&note].pending.is_some());
    second.0.borrow_mut().delete(note);
    sync(1).unwrap();
    first.0.borrow_mut().delete(note);
    assert_eq!(sync(0).unwrap().problem, None);
    assert!(!first.0.borrow().has_work());
}
