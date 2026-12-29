//! What is inside the encrypted parts of a note, and how much of it this program understands.

use crate::Error;
use crate::crypto::{Key, PIECE};
use crate::files::FileRef;
use crate::merge::{same, weave};
use crate::wire::Hash;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use uuid::Uuid;

/// Raise it when an older client would misread a part, not for a new field or kind of item.
const FORMAT: u32 = 2;
/// Of all parts that programs from before `FileRef::parts` can read, too.
const FIRST_FORMAT: u32 = 1;
/// The largest page or manifest. A damaged one must not fill the memory.
const MAX_PART: u64 = 512 * 1024 * 1024;
/// Smaller pictures stay in their page: a file of its own costs two requests.
const PICTURE: usize = 32 * 1024;

/// A page or manifest with what belongs to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    format: u32,
    /// When a user changed it, by the clock of the device. Only to be shown.
    pub modified: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, FileRef>,
    pub doc: Value,
}

/// What a program makes of a page: the same page as it would save it again, or `None` if it cannot
/// read it. This is how fields and items of newer programs are found, and kept.
pub trait Reader {
    /// The page has no items here.
    fn page(&self, page: &Value) -> Option<Value>;
    fn item(&self, item: &Value) -> Option<Value>;
}

fn place(note: Uuid, part: Uuid, rev: Uuid, n: usize, count: usize) -> Vec<u8> {
    let mut place = b"part".to_vec();
    for id in [note, part, rev] {
        place.extend(id.as_bytes());
    }
    place.extend((n as u32).to_be_bytes());
    place.extend((count as u32).to_be_bytes());
    place
}

impl Part {
    pub fn new(doc: Value, files: BTreeMap<String, FileRef>, modified: i64) -> Self {
        let is_first = files.values().all(|file| file.parts.is_empty());
        Self {
            format: if is_first { FIRST_FORMAT } else { FORMAT },
            modified,
            files,
            doc,
        }
    }

    /// The objects of this part, usually one. `key` is that of the note.
    pub fn seal(&self, key: &Key, note: Uuid, part: Uuid, rev: Uuid) -> Vec<Vec<u8>> {
        seal(&self.to_json(), key, note, part, rev)
    }

    pub(crate) fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a part is JSON")
    }

    pub fn open(
        objects: &[Vec<u8>],
        key: &Key,
        note: Uuid,
        part: Uuid,
        rev: Uuid,
    ) -> Result<Self, Error> {
        Self::open_within(MAX_PART, objects, key, note, part, rev).map(|(part, _)| part)
    }

    /// Of not more than `most` bytes when unpacked, for a part from a stranger. Tells how many
    /// there were.
    pub fn open_within(
        most: u64,
        objects: &[Vec<u8>],
        key: &Key,
        note: Uuid,
        part: Uuid,
        rev: Uuid,
    ) -> Result<(Self, u64), Error> {
        let mut packed = Vec::new();
        for (n, object) in objects.iter().enumerate() {
            packed.extend(key.open(&place(note, part, rev, n, objects.len()), object)?);
        }
        let mut json = Vec::new();
        let unpacked = DeflateDecoder::new(&*packed).take(most + 1);
        let size = { unpacked }.read_to_end(&mut json);
        if !size.is_ok_and(|size| size as u64 <= most) {
            return Err(Error::Damaged("a page"));
        }
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let read = |_| Error::Damaged("a page");
        if serde_json::from_slice::<Format>(&json)
            .map_err(read)?
            .format
            > FORMAT
        {
            return Err(Error::TooNew);
        }
        let part = serde_json::from_slice(&json).map_err(read)?;
        Ok((part, json.len() as u64))
    }
}

/// `json` is a part.
pub(crate) fn seal(json: &[u8], key: &Key, note: Uuid, part: Uuid, rev: Uuid) -> Vec<Vec<u8>> {
    let mut packed = DeflateEncoder::new(Vec::new(), Compression::default());
    packed.write_all(json).expect("the memory takes it");
    let packed = packed.finish().expect("the memory takes it");
    let pieces: Vec<_> = packed.chunks(PIECE).collect();
    let place = |n| place(note, part, rev, n, pieces.len());
    let sealed = pieces.iter().enumerate();
    sealed
        .map(|(n, piece)| key.seal(&place(n), piece))
        .collect()
}

fn items(page: &Value) -> &[Value] {
    page.get("items")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(crate) fn items_mut(page: &mut Value) -> Option<&mut Vec<Value>> {
    page.get_mut("items")?.as_array_mut()
}

pub(crate) fn id(item: &Value) -> &str {
    item.get("id").and_then(Value::as_str).unwrap_or_default()
}

/// The content of an item without its id, for comparing and for making an id of it. Numbers count
/// as they are, not as they are written: older programs wrote `1`, newer ones write `1.0`.
pub fn content_hash(item: &Value) -> [u8; 32] {
    fn add(value: &Value, top: bool, to: &mut Sha256) {
        let mut text = |tag: u8, text: &str| {
            to.update([tag]);
            to.update((text.len() as u64).to_be_bytes());
            to.update(text);
        };
        match value {
            Value::Null => to.update(b"0"),
            Value::Bool(b) => to.update(if *b { b"t" } else { b"f" }),
            Value::String(s) => text(b's', s),
            Value::Number(n) => {
                to.update(b"n");
                // Adding zero makes 0 of -0.
                to.update((n.as_f64().unwrap_or(f64::NAN) + 0.0).to_be_bytes());
            }
            Value::Array(list) => {
                to.update(b"[");
                to.update((list.len() as u64).to_be_bytes());
                list.iter().for_each(|v| add(v, false, to));
            }
            Value::Object(fields) => {
                let mut fields: Vec<_> =
                    fields.iter().filter(|(k, _)| !top || *k != "id").collect();
                fields.sort_by_key(|(k, _)| *k);
                to.update(b"{");
                to.update((fields.len() as u64).to_be_bytes());
                for (key, value) in fields {
                    to.update((key.len() as u64).to_be_bytes());
                    to.update(key);
                    add(value, false, to);
                }
            }
        }
    }
    let mut hash = Sha256::new();
    add(item, true, &mut hash);
    hash.finalize().into()
}

/// Gives an id to every item that has none, or the one of another item. It is made of the content,
/// so two copies of a library get the same ones.
pub fn give_ids(page: &mut Value) {
    let mut taken: HashSet<String> = HashSet::new();
    for item in items_mut(page).into_iter().flatten() {
        if !id(item).is_empty() && taken.insert(id(item).into()) {
            continue;
        }
        let hash = content_hash(item);
        let base: String = hash[..12].iter().map(|b| format!("{b:02x}")).collect();
        let ids = (1..).map(|n| match n {
            1 => format!("c-{base}"),
            n => format!("c-{base}-{n}"),
        });
        let mut ids = ids.filter(|id| !taken.contains(id));
        let new = ids.next().expect("there is always another number");
        taken.insert(new.clone());
        if let Some(fields) = item.as_object_mut() {
            fields.insert("id".into(), new.into());
        }
    }
}

/// Ids for the pages of a note that was never sent, in their order. `key` is that of the account.
/// Two copies of a library get the same id for the same page, wherever it is in the note. A page
/// that was changed in one of them is another page: it is there twice then, but ink never gets
/// from one page to another.
pub fn page_ids(pages: impl IntoIterator<Item = Value>, key: &Key) -> Vec<Uuid> {
    let mut count: BTreeMap<[u8; 32], u64> = BTreeMap::new();
    let ids = pages.into_iter().map(|mut page| {
        // Ids of items may be made up anew whenever a note is opened.
        for item in items_mut(&mut page).into_iter().flatten() {
            item.as_object_mut().map(|fields| fields.remove("id"));
        }
        let content = content_hash(&page);
        let before = count.entry(content).or_default();
        *before += 1;
        key.page_id(content, *before - 1)
    });
    ids.collect()
}

/// The page without its items.
fn bare(page: &Value) -> Value {
    let fields = page.as_object().into_iter().flatten();
    let fields = fields.filter(|(key, _)| *key != "items");
    Value::Object(fields.map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// What this program shows of a page: all but the items that it does not know. `None` if it cannot
/// show the page at all.
pub fn shown(page: &Value, reader: &dyn Reader) -> Option<Value> {
    reader.page(&bare(page))?;
    let mut page = page.clone();
    if let Some(items) = items_mut(&mut page) {
        items.retain(|item| reader.item(item).is_some());
    }
    Some(page)
}

/// A part that both sides have.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Common<T = Value> {
    pub doc: T,
    /// What the program made of it, if that is less. A newer one may read more, so this must stay
    /// with what the program saves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<T>,
}

impl Common {
    /// As JSON, which takes much less memory.
    pub fn to_text(&self) -> Common<String> {
        Common {
            doc: self.doc.to_string(),
            read: self.read.as_ref().map(Value::to_string),
        }
    }

    pub fn new(doc: Value, reader: &dyn Reader) -> Self {
        let read = read(&doc, reader).filter(|read| is_less(read, &doc));
        Self { doc, read }
    }

    /// Puts back what the program did not know when it saved `now`.
    pub fn with_unknown(&self, now: &Value, reader: &dyn Reader) -> Value {
        let before = &self.doc;
        let read = match &self.read {
            Some(read) => Some(read.clone()),
            None => read(before, reader),
        };
        let read = read.unwrap_or_else(|| before.clone());
        let mut page = carry(&bare(before), &bare(&read), &bare(now));
        let [was, had] = [before, &read].map(|page| -> BTreeMap<&str, &Value> {
            items(page).iter().map(|item| (id(item), item)).collect()
        });
        let kept = items(now).iter().map(|item| {
            let item = match (was.get(id(item)), had.get(id(item))) {
                (Some(old), Some(read)) if same(read, item) => (*old).clone(),
                (Some(old), Some(read)) => carry(old, read, item),
                _ => item.clone(),
            };
            (id(&item).to_string(), item)
        });
        let mut all: BTreeMap<String, Value> = kept.collect();
        for (id, item) in was.iter().filter(|(id, _)| !had.contains_key(*id)) {
            all.entry(id.to_string()).or_insert_with(|| (*item).clone());
        }
        let order = |page| {
            items(page)
                .iter()
                .map(|i| id(i).to_string())
                .collect::<Vec<_>>()
        };
        let order = weave(&order(now), &order(before), |id| all.contains_key(id));
        let items = order.iter().filter_map(|id| all.remove(id)).collect();
        if let Some(fields) = page.as_object_mut() {
            fields.insert("items".into(), Value::Array(items));
        }
        page
    }
}

/// The page as the program would save it again.
fn read(page: &Value, reader: &dyn Reader) -> Option<Value> {
    let mut read = reader.page(&bare(page))?;
    let items = items(page).iter().filter_map(|item| {
        let mut read = reader.item(item)?;
        read.as_object_mut()?
            .insert("id".into(), item.get("id")?.clone());
        Some(read)
    });
    let items = items.collect();
    read.as_object_mut()?
        .insert("items".into(), Value::Array(items));
    Some(read)
}

/// Whether something of `all` is not in `read`.
fn is_less(read: &Value, all: &Value) -> bool {
    match (read, all) {
        (Value::Object(read), Value::Object(all)) => {
            (all.iter()).any(|(key, value)| read.get(key).is_none_or(|read| is_less(read, value)))
        }
        (Value::Array(read), Value::Array(all)) => {
            read.len() != all.len() || read.iter().zip(all).any(|(read, all)| is_less(read, all))
        }
        _ => false,
    }
}

/// `now`, with the fields of `before` that were not `read`.
fn carry(before: &Value, read: &Value, now: &Value) -> Value {
    match (before, read, now) {
        (Value::Object(before), Value::Object(read), Value::Object(now)) => {
            let mut out: Map<String, Value> = now.clone();
            for (key, old) in before {
                match (read.get(key), now.get(key)) {
                    (None, None) => _ = out.insert(key.clone(), old.clone()),
                    (Some(read), Some(new)) => _ = out.insert(key.clone(), carry(old, read, new)),
                    _ => {}
                }
            }
            Value::Object(out)
        }
        // Another number of points is another line.
        (Value::Array(before), Value::Array(read), Value::Array(now))
            if before.len() == read.len() && read.len() == now.len() =>
        {
            let all = before.iter().zip(read).zip(now);
            Value::Array(all.map(|((b, r), n)| carry(b, r, n)).collect())
        }
        _ => now.clone(),
    }
}

/// The id of the PDF that a page shows.
pub fn pdf_of(page: &Value) -> Option<&str> {
    page.get("pdf")?.get("file")?.as_str()
}

/// Takes the large pictures out of a page, so that a new line beside one does not send it again.
/// Returns them by id.
pub fn take_pictures(page: &mut Value) -> BTreeMap<String, Vec<u8>> {
    let mut pictures = BTreeMap::new();
    for item in items_mut(page).into_iter().flatten() {
        let Some(Value::String(src)) = item.get_mut("src") else {
            continue;
        };
        let Some((kind, data)) = src.split_once(";base64,") else {
            continue;
        };
        // Only if the very same text can be made of the bytes again.
        let bytes = BASE64.decode(data).ok().filter(|b| b.len() >= PICTURE);
        if let Some(bytes) = bytes {
            let id = format!("picture-{}", Hash::of(&bytes));
            *src = format!("{kind};base64,@{id}");
            pictures.insert(id, bytes);
        }
    }
    pictures
}

/// The ids of the pictures that `take_pictures` took out.
pub fn picture_ids(page: &Value) -> impl Iterator<Item = &str> {
    let sources = items(page).iter().filter_map(|i| i.get("src")?.as_str());
    sources.filter_map(|src| Some(src.split_once(";base64,@")?.1))
}

/// Puts the pictures back.
pub fn put_pictures(
    page: &mut Value,
    mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    for item in items_mut(page).into_iter().flatten() {
        let Some(Value::String(src)) = item.get_mut("src") else {
            continue;
        };
        if let Some((kind, id)) = src.split_once(";base64,@") {
            *src = format!("{kind};base64,{}", BASE64.encode(read(id)?));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Knows neither stickers nor the field `new`, and writes a default that was not there.
    struct Old;

    impl Reader for Old {
        fn page(&self, page: &Value) -> Option<Value> {
            let mut page = page.clone();
            page.as_object_mut()?.remove("new");
            Some(page)
        }

        fn item(&self, item: &Value) -> Option<Value> {
            let mut item = item.clone();
            let fields = item.as_object_mut().filter(|i| i["kind"] != "sticker")?;
            fields.remove("new");
            fields.entry("width").or_insert(json!(1.0));
            if let Some(points) = fields.get_mut("points") {
                for point in points.as_array_mut()? {
                    point.as_object_mut()?.remove("new");
                }
            }
            Some(item)
        }
    }

    #[test]
    fn numbers_stay_exactly_the_same() {
        // Without `float_roundtrip` every tenth one changes in its last digit, and two devices
        // would never agree on a page.
        let mut state = 1u64;
        for _ in 0..10_000 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let number = (state >> 11) as f64 / 1e13;
            let read: Value = serde_json::from_str(&json!(number).to_string()).unwrap();
            assert_eq!(read, json!(number));
        }
    }

    #[test]
    fn what_an_old_program_does_not_know_survives_its_changes() {
        let page = json!({"new": 1, "template": "ruled", "items": [
            {"id": "a", "kind": "stroke", "color": "red", "new": {"x": 1}},
            {"id": "s", "kind": "sticker"},
            {"id": "b", "kind": "stroke", "color": "red", "points": [{"x": 1, "new": 2}]},
            {"id": "c", "kind": "stroke", "color": "red", "new": 3},
        ]});
        let common = Common::new(page.clone(), &Old);
        let mut seen = shown(&page, &Old).unwrap();
        assert_eq!(seen["items"].as_array().unwrap().len(), 3);
        assert_eq!(
            common.with_unknown(&common.read.clone().unwrap(), &Old),
            page
        );

        // It recolors one, deletes one, adds one and saves only what it knows.
        seen = common.read.clone().unwrap();
        seen["template"] = json!("blank");
        seen["items"][1]["color"] = json!("blue");
        seen["items"].as_array_mut().unwrap().remove(2);
        seen["items"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "d", "kind": "stroke"}));
        let expected = json!({"new": 1, "template": "blank", "items": [
            {"id": "a", "kind": "stroke", "color": "red", "new": {"x": 1}},
            {"id": "s", "kind": "sticker"},
            {"id": "b", "kind": "stroke", "color": "blue", "width": 1.0,
                "points": [{"x": 1, "new": 2}]},
            {"id": "d", "kind": "stroke"},
        ]});
        assert_eq!(common.with_unknown(&seen, &Old), expected);
    }

    #[test]
    fn parts_can_be_packed_and_opened() {
        let ids = [1, 2, 3].map(Uuid::from_u128);
        let [note, page, rev] = ids;
        let part = Part::new(
            json!({"items": [{"x": 0.1, "id": "ế"}]}),
            BTreeMap::new(),
            5,
        );
        let key = Key::random();
        let sealed = part.seal(&key, note, page, rev);
        assert_eq!(Part::open(&sealed, &key, note, page, rev).unwrap(), part);
        // The server cannot give an older revision or another page.
        assert!(Part::open(&sealed, &key, note, page, note).is_err());
        assert!(Part::open(&sealed, &key, note, rev, rev).is_err());
        assert!(Part::open(&[], &key, note, page, rev).is_err());
        let newer = Part {
            format: FORMAT + 1,
            ..part
        };
        let sealed = newer.seal(&key, note, page, rev);
        assert_eq!(
            Part::open(&sealed, &key, note, page, rev),
            Err(Error::TooNew)
        );
    }

    #[test]
    fn a_page_of_many_pieces_must_be_complete() {
        // It cannot be compressed.
        let mut noise = vec![0; PIECE + 1000];
        getrandom::fill(&mut noise).unwrap();
        let noise = BASE64.encode(noise);
        let part = Part::new(json!(noise), BTreeMap::new(), 0);
        let (key, id) = (Key::random(), Uuid::nil());
        let mut sealed = part.seal(&key, id, id, id);
        assert!(sealed.len() > 1 && sealed.iter().all(|s| s.len() <= crate::wire::MAX_OBJECT));
        assert_eq!(Part::open(&sealed, &key, id, id, id).unwrap(), part);
        sealed.swap(0, 1);
        assert!(Part::open(&sealed, &key, id, id, id).is_err());
        sealed.swap(0, 1);
        sealed.pop();
        assert!(Part::open(&sealed, &key, id, id, id).is_err());
    }

    #[test]
    fn copies_of_a_library_give_the_same_ids() {
        let page = json!({"items": [{"x": 1}, {"x": 1.0}, {"x": 2}, {"id": "a"}, {"id": "a"}]});
        let mut first = page.clone();
        give_ids(&mut first);
        let ids: Vec<&str> = items(&first).iter().map(id).collect();
        assert_eq!(ids[1], format!("{}-2", ids[0]));
        assert_eq!(ids[3], "a");
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 5);
        // Whatever the order of the fields and the way in which numbers are written.
        let mut second = page;
        second["items"][0]["x"] = json!(1.0);
        give_ids(&mut second);
        assert_eq!(items(&second).iter().map(id).collect::<Vec<_>>(), ids);
    }

    #[test]
    fn pages_get_the_same_ids_wherever_they_are() {
        let page = |id: &str, x: i32| json!({"items": [{"id": id, "x": x}]});
        let key = Key::random();
        let first = page_ids([page("n", 0), page("a", 1), page("b", 2)], &key);
        let second = page_ids([page("p", 1), page("q", 2)], &key);
        assert_eq!(first[1..], second);
        // Two with the same content are two pages.
        let blank = json!({"items": []});
        let blanks = page_ids([blank.clone(), page("a", 1), blank.clone()], &key);
        assert_ne!(blanks[0], blanks[2]);
        assert_eq!(
            page_ids([blank.clone(), blank.clone()], &key),
            [blanks[0], blanks[2]]
        );
        // The server knows what a blank page looks like, but not the key.
        assert_ne!(page_ids([blank], &Key::random())[0], blanks[0]);
    }

    #[test]
    fn large_pictures_leave_their_page_and_come_back() {
        let picture = |len: usize| {
            let bytes: Vec<u8> = (0..len).map(|n| n as u8).collect();
            format!("data:image/png;base64,{}", BASE64.encode(bytes))
        };
        let strange = picture(PICTURE + 2).replace('=', "");
        let page = json!({"items": [
            {"src": picture(PICTURE)}, {"src": picture(100)}, {"src": strange}, {"src": 5}, {},
        ]});
        let mut small = page.clone();
        let taken = take_pictures(&mut small);
        assert_eq!((taken.len(), picture_ids(&small).count()), (1, 1));
        assert!(small["items"][0]["src"].as_str().unwrap().len() < 200);
        put_pictures(&mut small, |id| Ok(taken[id].clone())).unwrap();
        assert_eq!(small, page);
    }
}
