//! A user who does something at random, and leaves a stamp in it.

use crate::World;
use crate::common::Random;
use crate::common::library::{Note, Program, Shared, page_ids};
use base64::{Engine, engine::general_purpose::STANDARD};
use freeink_sync::content::{Reader, give_ids, page_ids as page_ids_of};
use freeink_sync::crypto::Key;
use freeink_sync::wire::MANIFEST;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn stamps_in(text: &str) -> BTreeSet<String> {
    let mut stamps = BTreeSet::new();
    for picture in text.split("base64,").skip(1) {
        let picture = STANDARD.decode(picture.split('"').next().unwrap());
        // One that is a file of its own has only its name here.
        let picture = picture.unwrap_or_default();
        stamps.extend(stamps_in(&String::from_utf8_lossy(&picture)));
    }
    for part in text.split('s').skip(1) {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() && part[digits.len()..].starts_with('.') {
            stamps.insert(format!("s{digits}."));
        }
    }
    stamps
}

fn new_item(world: &World, random: &mut Random, old: bool) -> Value {
    let id = random.id().to_string();
    let at = random.below(500) as f64;
    match random.below(if old { 4 } else { 6 }) {
        0 => json!({"id": id, "type": "text", "x": at, "y": at, "text": world.stamp()}),
        1 => {
            // Large enough to leave its page.
            let picture = world.stamp() + &"picture ".repeat(6000);
            let src = format!("data:image/png;base64,{}", STANDARD.encode(picture));
            json!({"id": id, "type": "image", "x": at, "src": src, "alt": world.stamp()})
        }
        4 => json!({"id": id, "type": "sticker", "name": world.stamp()}),
        5 => json!({"id": id, "type": "stroke", "color": world.stamp(), "glow": world.stamp()}),
        _ => json!({"id": id, "type": "stroke", "from": 0, "to": 500, "color": world.stamp()}),
    }
}

fn new_page(world: &World, random: &mut Random, old: bool) -> Value {
    let items: Vec<Value> = (0..random.below(4))
        .map(|_| new_item(world, random, old))
        .collect();
    json!({"width": 800, "paper": world.stamp(), "items": items})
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

/// An eraser goes across a line, as in FreeInk: the first piece keeps the id.
fn cut(world: &World, random: &mut Random, items: &mut Vec<Value>, n: usize) {
    let (from, to) = (
        items[n]["from"].as_u64().unwrap(),
        items[n]["to"].as_u64().unwrap(),
    );
    let at = from + 1 + random.below((to - from) as usize) as u64;
    if at + 1 >= to {
        return;
    }
    let line = line_of(&items[n]).to_string();
    let numbers = items.iter().filter(|item| line_of(item) == line);
    let numbers = numbers.filter_map(|item| item["id"].as_str()?.split('/').nth(1)?.parse().ok());
    let next = numbers.max().unwrap_or(0u64) + 1;
    let mut piece = items[n].clone();
    piece["id"] = format!("{line}/{next}").into();
    piece["from"] = (at + 1).into();
    piece["cut"] = world.stamp().into();
    items[n]["to"] = (at - 1).into();
    items.insert(n + 1, piece);
}

pub fn line_of(item: &Value) -> &str {
    item["id"].as_str().unwrap().split('/').next().unwrap()
}

/// Two copies of a note that were changed before their first contact with the server. Returns them
/// with their pages as they were, without ids.
pub fn copies(
    world: &World,
    random: &mut Random,
    libraries: &[(Shared, Key)],
) -> Vec<(Uuid, Note, Vec<Value>)> {
    let page = |random: &mut Random| {
        let tag = world.stamp();
        let items = (0..3).map(|_| json!({"type": "sticker", "name": world.stamp(), "on": tag}));
        let items: Vec<Value> = items.collect();
        json!({"tag": tag, "width": random.below(3), "items": items})
    };
    let (id, title) = (random.id(), world.stamp());
    let before: Vec<Value> = (0..4).map(|_| page(random)).collect();
    let copies = libraries.iter().map(|(library, key)| {
        let mut pages = before.clone();
        for _ in 0..random.below(3) {
            pages.insert(random.below(pages.len()), page(random));
        }
        let changed = &mut pages[random.below(4)];
        let new = json!({"type": "sticker", "name": world.stamp(), "on": changed["tag"]});
        changed["items"].as_array_mut().unwrap().push(new);
        let ids = page_ids_of(pages.iter().cloned(), key);
        let manifest = json!({"title": title, "created": 5, "word": null, "pages": ids});
        let mut with_ids = pages.clone();
        with_ids.iter_mut().for_each(give_ids);
        let note = Note {
            manifest,
            pages: ids.iter().copied().zip(with_ids).collect(),
            ..Note::default()
        };
        let mut state = library.0.borrow_mut();
        state.notes.insert(id, note.clone());
        state.save(id, ids.into_iter().chain([MANIFEST]));
        (id, note, pages)
    });
    copies.collect()
}

/// Puts another value in the place of one that the user saw.
fn replace(world: &World, at: &mut Value) {
    world.remove(at);
    *at = world.stamp().into();
}

/// The user does something.
pub fn write(world: &World, library: &Shared, random: &mut Random, program: &Program) {
    let old = program.old.get();
    let mut state = library.0.borrow_mut();
    let notes: Vec<Uuid> = state.notes.keys().copied().collect();
    if notes.is_empty() || random.chance(8) {
        let pages: Vec<(Uuid, Value)> = (0..1 + random.below(3))
            .map(|_| (random.id(), new_page(world, random, old)))
            .collect();
        let ids: Vec<Uuid> = pages.iter().map(|p| p.0).collect();
        let note = Note {
            manifest: json!({"title": world.stamp(), "created": 5, "word": null, "pages": ids}),
            pages: pages.into_iter().collect(),
            ..Note::default()
        };
        let id = random.id();
        state.notes.insert(id, note);
        state.save(id, ids.into_iter().chain([MANIFEST]));
        return;
    }
    let id = *random.pick(&notes).unwrap();
    if old {
        let manifest = &mut state.notes.get_mut(&id).unwrap().manifest;
        manifest.as_object_mut().unwrap().remove("folder");
    }
    if !old && random.chance(10) {
        let folder = random.pick(&[Some("Math"), Some("Physics"), None]);
        state.notes.get_mut(&id).unwrap().manifest["folder"] = json!(folder.unwrap());
        state.save(id, [MANIFEST]);
        return;
    }
    if random.chance(3) {
        let note = &state.notes[&id];
        world.remove(&note.manifest);
        let pages = note.pages.values();
        pages.for_each(|page| world.remove_page(id, page, &state.files));
        // Also what an old program did not show.
        let synced = state.synced.iter().filter(|((note, _), _)| *note == id);
        synced.for_each(|(_, both)| world.remove(&both.doc));
        if let Some(word) = note.manifest["word"].as_str() {
            world.remove_file(&state.files[&(id, word.into())]);
        }
        state.delete(id);
        return;
    }
    if random.chance(5) {
        let word = random.id().to_string();
        let bytes = match random.chance(6) {
            true => {
                let text = world.stamp() + &" ".repeat(random.below(100_000));
                large_word_file(text, random.pick(&["aa", "ab", "cba"]).unwrap())
            }
            false => world.stamp().into_bytes(),
        };
        state.files.insert((id, word.clone()), bytes);
        let before = &mut state.notes.get_mut(&id).unwrap().manifest["word"];
        let before = std::mem::replace(before, word.into());
        if let Some(before) = before.as_str() {
            // The program deletes the old file, which may not be sent yet.
            let before = state.files.remove(&(id, before.into())).unwrap();
            world.remove_file(&before);
        }
        state.save(id, [MANIFEST]);
        return;
    }
    if random.chance(5) {
        let (page, file) = (random.id(), random.id().to_string());
        let bytes = world.stamp().into_bytes();
        state.files.insert((id, file.clone()), bytes);
        let pdf = json!({"file": file, "page": 0, "gaps": []});
        let note = state.notes.get_mut(&id).unwrap();
        note.pages.insert(page, json!({"pdf": pdf, "items": []}));
        note.manifest["pages"]
            .as_array_mut()
            .unwrap()
            .push(json!(page));
        state.save(id, [page, MANIFEST]);
        return;
    }
    let ids = page_ids(&state.notes[&id].manifest);
    let Some(&page) = random.pick(&ids).filter(|_| !random.chance(15)) else {
        let note = state.notes.get_mut(&id).unwrap();
        let pages = note.manifest["pages"].as_array_mut().unwrap();
        let mut parts = vec![MANIFEST];
        match random.below(4) {
            0 if pages.len() > 1 => {
                let gone: Uuid = pages
                    .remove(random.below(ids.len()))
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap();
                let page = note.pages.remove(&gone).unwrap();
                world.remove_page(id, &page, &state.files);
                if let Some(synced) = state.synced.get(&(id, gone)) {
                    world.remove(&synced.doc);
                }
            }
            1 if pages.len() > 1 => pages.swap(0, random.below(ids.len())),
            2 => replace(world, &mut note.manifest["title"]),
            _ => {
                let new = random.id();
                pages.insert(random.below(ids.len() + 1), json!(new));
                note.pages.insert(new, new_page(world, random, old));
                parts.push(new);
            }
        }
        state.save(id, parts);
        return;
    };
    let synced = state.synced.get(&(id, page)).map(|both| both.doc.clone());
    let synced = synced.unwrap_or_default();
    let doc = state
        .notes
        .get_mut(&id)
        .unwrap()
        .pages
        .get_mut(&page)
        .unwrap();
    if old {
        // It writes only what it knows.
        let items = doc["items"].as_array().unwrap().iter();
        let items: Vec<Value> = items.map(|item| program.item(item).unwrap()).collect();
        doc.as_object_mut().unwrap().remove("mood");
        doc["items"] = items.into();
    } else if random.chance(5) {
        // Right after an update, the program does not show yet which one is there.
        world.remove(&synced["mood"]);
        replace(world, &mut doc["mood"]);
    }
    if doc.get("pdf").is_some() && random.chance(30) {
        let gap = json!({"at": random.below(500), "name": world.stamp()});
        doc["pdf"]["gaps"].as_array_mut().unwrap().push(gap);
    }
    let items = doc["items"].as_array_mut().unwrap();
    let count = items.len();
    match random.below(10) {
        0 if count > 0 => {
            let gone = items.remove(random.below(count));
            world.remove(&gone);
            let before = synced["items"].as_array().into_iter().flatten();
            let before = before.filter(|item| item["id"] == gone["id"]);
            before.for_each(|item| world.remove(item));
        }
        1 if count > 1 => items.swap(0, random.below(count)),
        2..5 if count > 0 => {
            let n = random.below(count);
            if items[n].get("to").is_some() && random.chance(60) {
                cut(world, random, items, n);
                state.save(id, [page]);
                return;
            }
            let item = &mut items[n];
            match item["type"].as_str().unwrap() {
                "text" if random.chance(70) => replace(world, &mut item["text"]),
                "stroke" if random.chance(50) => {
                    let mark = json!({"r": 3, "name": world.stamp()});
                    match item.get_mut("erasures").and_then(Value::as_array_mut) {
                        Some(marks) => marks.push(mark),
                        None => item["erasures"] = json!([mark]),
                    }
                }
                _ => replace(world, &mut item["color"]),
            }
        }
        _ => items.push(new_item(world, random, old)),
    }
    state.save(id, [page]);
}
