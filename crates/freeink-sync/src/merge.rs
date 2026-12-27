//! Brings two versions of a note together. Nothing that a user wrote may get lost: what cannot be
//! in the result is reported, and goes to the history.

use crate::content::{content_hash, give_ids, id, items_mut};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

/// How far a second version of a text is moved, so that both can be read.
const ASIDE: f64 = 24.0;

/// Whether two values mean the same. `1` and `1.0` do.
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && (a.iter()).all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
        }
        _ => a == b,
    }
}

/// The things of `first` in their order, then those that are only in `second`, each behind the one
/// that it follows there. Only what is to be kept.
pub fn weave<T: Clone + Eq + Hash>(first: &[T], second: &[T], keep: impl Fn(&T) -> bool) -> Vec<T> {
    let there: HashSet<&T> = first.iter().collect();
    // What comes behind each thing, and at the very beginning.
    let mut behind: HashMap<Option<&T>, Vec<&T>> = HashMap::new();
    let mut last = None;
    for thing in second {
        if there.contains(thing) {
            last = Some(thing);
        } else {
            behind.entry(last).or_default().push(thing);
        }
    }
    let mut all: Vec<&T> = behind.remove(&None).unwrap_or_default();
    for thing in first {
        all.push(thing);
        all.extend(behind.remove(&Some(thing)).unwrap_or_default());
    }
    all.into_iter().filter(|t| keep(t)).cloned().collect()
}

/// The order of things after both sides changed it. If only one side moved them, its order counts.
fn order<T: Clone + Eq + Hash>(
    base: &[T],
    local: &[T],
    remote: &[T],
    keep: impl Fn(&T) -> bool,
) -> Vec<T> {
    let of = |list: &[T], other: &[T]| {
        let other: HashSet<T> = other.iter().cloned().collect();
        let both = list.iter().filter(|t| other.contains(t));
        both.cloned().collect::<Vec<_>>()
    };
    let remote_moved = of(remote, base) != of(base, remote);
    let local_moved = of(local, base) != of(base, local);
    if local_moved && !remote_moved {
        weave(local, remote, keep)
    } else {
        weave(remote, local, keep)
    }
}

/// One of three versions, or `None` if both sides changed it in different ways.
fn pick<'a>(
    base: Option<&'a Value>,
    local: Option<&'a Value>,
    remote: Option<&'a Value>,
) -> Option<Option<&'a Value>> {
    let equal = |a: Option<&Value>, b: Option<&Value>| match (a, b) {
        (Some(a), Some(b)) => same(a, b),
        (None, None) => true,
        _ => false,
    };
    if equal(local, remote) || equal(local, base) {
        Some(remote)
    } else if equal(remote, base) {
        Some(local)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub doc: Value,
    /// Something of the local version is not in `doc`. That version belongs into the history.
    pub lost: bool,
    /// The local version of a page that could not be merged. It becomes a page of its own.
    pub extra: Option<Value>,
}

/// Merges the fields of two objects, but not those in `apart`. What both sides changed stays as it
/// is on the server.
fn fields(
    base: Option<&Value>,
    local: &Value,
    remote: &Value,
    apart: &[&str],
) -> (Map<String, Value>, bool) {
    let empty = Map::new();
    let of = |v: Option<&'_ Value>| v.and_then(Value::as_object).cloned().unwrap_or_default();
    let base = of(base);
    let local = local.as_object().unwrap_or(&empty);
    let remote = remote.as_object().unwrap_or(&empty);
    let mut out = Map::new();
    let mut lost = false;
    let only_local = local.keys().filter(|k| !remote.contains_key(*k));
    for key in remote.keys().chain(only_local) {
        if apart.contains(&key.as_str()) {
            continue;
        }
        let theirs = remote.get(key);
        let picked = pick(base.get(key), local.get(key), theirs);
        lost |= picked.is_none();
        if let Some(value) = picked.unwrap_or(theirs) {
            out.insert(key.clone(), value.clone());
        }
    }
    (out, lost)
}

/// Merges two versions of a page. `base` is the one that both began with, if there was one.
pub fn pages(base: Option<&Value>, local: &Value, remote: &Value) -> Merged {
    let [mut remote, mut local] = [remote.clone(), local.clone()];
    let mut base = base.cloned();
    give_ids(&mut remote);
    give_ids(&mut local);
    if let Some(base) = &mut base {
        give_ids(base);
        same_ids(&mut remote, base);
        same_ids(&mut local, base);
    }
    same_ids(&mut local, &remote);
    let whole = |doc| Merged {
        doc,
        lost: false,
        extra: None,
    };
    if let Some(picked) = pick(base.as_ref(), Some(&local), Some(&remote)) {
        return whole(picked.expect("both are there").clone());
    }
    let pdf = |page: &Value| page.get("pdf").cloned().unwrap_or_default();
    if !same(&pdf(&local), &pdf(&remote)) {
        // The paper itself is another one, or has room in other places. The ink of one side would
        // lie on the wrong words of the other.
        return Merged {
            extra: Some(local),
            ..whole(remote)
        };
    }

    let (mut page, mut lost) = fields(base.as_ref(), &local, &remote, &["items"]);
    let nothing = Value::Null;
    let base = base.as_ref().unwrap_or(&nothing);
    let [b, l, r] = [base, &local, &remote].map(by_id);
    let mut merged: HashMap<String, Value> = HashMap::new();
    let mut second = HashMap::new();
    let cut: BTreeSet<&str> = [&b, &l, &r]
        .iter()
        .flat_map(|page| &page.order)
        .filter_map(|id| Some(id.split_once('/')?.0))
        .collect();
    let [bases, locals, remotes] = [&b, &l, &r].map(|page| page.pieces(&cut));
    for line in &cut {
        let (b, l, r) = (bases.get(line), locals.get(line), remotes.get(line));
        let picked = pick(b, l, r);
        // Pieces of one side beside those of the other would fill what was erased.
        lost |= picked.is_none() && l.is_some() && r.is_some();
        let pieces = picked.unwrap_or(r.or(l)).and_then(Value::as_object);
        let pieces = pieces.into_iter().flatten();
        merged.extend(pieces.map(|(id, piece)| (id.clone(), piece.clone())));
    }
    for id in l.order.iter().chain(&r.order) {
        if merged.contains_key(id) || cut.contains(line_of(id)) {
            continue;
        }
        let versions = (b.items.get(id), l.items.get(id), r.items.get(id));
        let item = match versions {
            (b, l, r) if pick(b.copied(), l.copied(), r.copied()).is_some() => {
                pick(b.copied(), l.copied(), r.copied()).flatten()
            }
            // Deleted on one side, and changed on the other.
            (_, one, None) | (_, None, one) => one.copied(),
            (b, Some(l), Some(r)) => {
                let (item, other, gone) = both(b.copied(), l, r);
                merged.insert(id.clone(), item);
                lost |= gone;
                second.extend(other.map(|other| (id.clone(), other)));
                continue;
            }
        };
        if let Some(item) = item {
            merged.insert(id.clone(), item.clone());
        }
    }
    let order = order(&b.order, &l.order, &r.order, |id| merged.contains_key(id));
    let mut items = Vec::new();
    for id in order {
        items.extend(merged.remove(&id));
        items.extend(second.remove(&id));
    }
    page.insert("items".into(), Value::Array(items));
    let mut doc = Value::Object(page);
    give_ids(&mut doc);
    Merged { lost, ..whole(doc) }
}

struct ById<'a> {
    order: Vec<String>,
    items: HashMap<String, &'a Value>,
}

/// An eraser cuts a line into pieces. The first one keeps the id, and the others are `id/1`,
/// `id/2` and so on.
fn line_of(id: &str) -> &str {
    id.split_once('/').map_or(id, |(line, _)| line)
}

impl ById<'_> {
    /// All pieces of each of these lines, as one thing to compare.
    fn pieces(&self, lines: &BTreeSet<&str>) -> HashMap<&str, Value> {
        let mut all = HashMap::new();
        for (id, piece) in &self.items {
            if lines.contains(line_of(id)) {
                let line = all.entry(line_of(id)).or_insert_with(|| json!({}));
                line[id] = (*piece).clone();
            }
        }
        all
    }
}

fn by_id(page: &Value) -> ById<'_> {
    let items = page.get("items").and_then(Value::as_array);
    let items = items.into_iter().flatten().map(|i| (id(i).to_string(), i));
    ById {
        order: items.clone().map(|(id, _)| id).collect(),
        items: items.collect(),
    }
}

/// Gives items the ids that the same ones have in `other`: a file that was read again, or a copy of
/// a library, has made up new ones.
fn same_ids(page: &mut Value, other: &Value) {
    let theirs = by_id(other);
    let ours: HashSet<String> = by_id(page).order.into_iter().collect();
    let mut free: BTreeMap<[u8; 32], Vec<&String>> = BTreeMap::new();
    for id in theirs.order.iter().rev().filter(|id| !ours.contains(*id)) {
        free.entry(content_hash(theirs.items[id]))
            .or_default()
            .push(id);
    }
    if free.is_empty() {
        return;
    }
    for item in items_mut(page).into_iter().flatten() {
        if theirs.items.contains_key(id(item)) {
            continue;
        }
        let found = free.get_mut(&content_hash(item)).and_then(Vec::pop);
        if let (Some(id), Some(fields)) = (found, item.as_object_mut()) {
            fields.insert("id".into(), id.as_str().into());
        }
    }
}

/// Both sides changed the same item. Returns it, a second one to put beside it, and whether
/// something of the local one is lost.
fn both(base: Option<&Value>, local: &Value, remote: &Value) -> (Value, Option<Value>, bool) {
    let marks = |item: Option<&Value>| {
        let marks = item.and_then(|i| i.get("erasures")?.as_array());
        marks.cloned().unwrap_or_default()
    };
    let without_marks = |item: &Value| {
        let mut item = item.clone();
        item.as_object_mut().map(|fields| fields.remove("erasures"));
        item
    };
    if same(&without_marks(local), &without_marks(remote)) {
        // Both erased a part of it, or took that back.
        let [b, l, r] = [marks(base), marks(Some(local)), marks(Some(remote))];
        let has = |list: &[Value], mark: &Value| list.iter().any(|m| same(m, mark));
        let stay = r.iter().filter(|m| has(&l, m) || !has(&b, m));
        let new = l.iter().filter(|m| !has(&r, m) && !has(&b, m));
        let all: Vec<Value> = stay.chain(new).cloned().collect();
        let mut item = without_marks(remote);
        if let Some(fields) = item.as_object_mut().filter(|_| !all.is_empty()) {
            fields.insert("erasures".into(), Value::Array(all));
        }
        return (item, None, false);
    }
    let text = |item: &Value| item.get("text").cloned();
    let typed = |side: &Value| text(side).is_some() && text(side) != base.and_then(text);
    if typed(local) && typed(remote) && text(local) != text(remote) {
        let mut second = local.clone();
        if let Some(fields) = second.as_object_mut() {
            fields.remove("id"); // it gets one of its own
            for at in ["x", "y"] {
                let moved = fields.get(at).and_then(Value::as_f64).map(|v| v + ASIDE);
                fields.extend(moved.map(|v| (at.to_string(), v.into())));
            }
        }
        return (remote.clone(), Some(second), false);
    }
    if typed(local) != typed(remote) {
        // One typed and the other one perhaps moved it: that goes together.
        let text = text(if typed(local) { local } else { remote });
        let rest = |item: &Value| {
            let mut item = item.clone();
            item.as_object_mut().map(|fields| fields.remove("text"));
            item
        };
        let [b, l, r] = [base.map(rest), Some(rest(local)), Some(rest(remote))];
        let picked = pick(b.as_ref(), l.as_ref(), r.as_ref());
        let lost = picked.is_none();
        let mut item = picked.flatten().cloned().unwrap_or_else(|| rest(remote));
        if let Some((fields, text)) = item.as_object_mut().zip(text) {
            fields.insert("text".into(), text);
        }
        return (item, None, lost);
    }
    (remote.clone(), None, true)
}

/// Merges two manifests. `changed_there` and `changed_here` tell whether a page was edited since:
/// then it stays, even if the other side deleted it.
pub fn manifests(
    base: Option<&Value>,
    local: &Value,
    remote: &Value,
    changed_here: impl Fn(&str) -> bool,
    changed_there: impl Fn(&str) -> bool,
) -> Merged {
    let mut remote = remote.clone();
    let mut local = local.clone();
    if base.is_none() {
        // Nobody can say that the other side took the file away.
        let word = |v: &Value| v.get("word").filter(|word| !word.is_null()).cloned();
        match (word(&local), word(&remote)) {
            (Some(word), None) => remote["word"] = word,
            (None, Some(word)) => local["word"] = word,
            _ => {}
        }
    }
    let (mut doc, lost) = fields(base, &local, &remote, &["folder", "pages"]);
    // If both sides moved the note, that of the server counts. This is no conflict: nothing that
    // somebody wrote is lost. No field is as good as `null`.
    let folder = |v: &Value| v.get("folder").filter(|folder| !folder.is_null()).cloned();
    let [ours, theirs] = [&local, &remote].map(folder);
    let only_here = ours != theirs && theirs == base.and_then(folder);
    let from = if only_here { &local } else { &remote };
    if let Some(folder) = from.get("folder") {
        doc.insert("folder".into(), folder.clone());
    }
    let list = |v: Option<&Value>| -> Vec<String> {
        let pages = v.and_then(|v| v.get("pages")?.as_array());
        let pages = pages.into_iter().flatten().filter_map(Value::as_str);
        pages.map(String::from).collect()
    };
    let [b, l, r] = [list(base), list(Some(&local)), list(Some(&remote))];
    let set = |list: &[String]| list.iter().cloned().collect::<HashSet<_>>();
    let [bs, ls, rs] = [set(&b), set(&l), set(&r)];
    let mut pages = order(&b, &l, &r, |p| match (ls.contains(p), rs.contains(p)) {
        (true, true) => true,
        (true, false) => !bs.contains(p) || changed_here(p),
        (false, _) => !bs.contains(p) || changed_there(p),
    });
    if pages.is_empty() {
        // Each side deleted what the other one kept, and a note has at least one page.
        let kept = b.iter().filter(|p| ls.contains(*p) || rs.contains(*p));
        pages = kept.cloned().collect();
    }
    doc.insert("pages".into(), pages.into());
    Merged {
        doc: Value::Object(doc),
        lost,
        extra: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(items: Value) -> Value {
        json!({"template": "ruled", "items": items})
    }

    /// Merges in both directions. Each side must give the same but where both changed one thing.
    fn merged(base: Value, local: Value, remote: Value) -> Vec<Value> {
        let [base, local, remote] = [base, local, remote].map(page);
        let one = pages(Some(&base), &local, &remote);
        let other = pages(Some(&base), &remote, &local);
        assert!(!one.lost && one.extra.is_none(), "{one:?}");
        let sorted = |merged: &Merged| {
            let mut items = merged.doc["items"].as_array().unwrap().clone();
            items.sort_by_key(|item| id(item).to_string());
            items
        };
        assert!(same(&sorted(&one).into(), &sorted(&other).into()));
        one.doc["items"].as_array().unwrap().clone()
    }

    fn ids(items: &[Value]) -> String {
        items.iter().map(id).collect()
    }

    #[test]
    fn both_sides_draw_delete_and_move() {
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|id| json!({"id": id, "text": id}));
        let a2 = json!({"id": "a", "x": 2});
        let base = json!([a, b]);
        assert_eq!(
            ids(&merged(base.clone(), json!([a, b, c]), json!([a, b, d]))),
            "abcd"
        );
        assert_eq!(
            ids(&merged(base.clone(), json!([b]), json!([a, b, d]))),
            "bd"
        );
        assert_eq!(
            ids(&merged(base.clone(), json!([b, a]), json!([a, b, d]))),
            "bda"
        );
        // Deleted here, changed there.
        assert_eq!(
            merged(base.clone(), json!([b]), json!([a2, b])),
            [a2.clone(), b.clone()]
        );
        assert_eq!(
            merged(base.clone(), json!([a2, b]), json!([a, b, c]))[0],
            a2
        );
        assert_eq!(merged(base.clone(), json!([]), json!([])), [] as [Value; 0]);
        // Without a common version nothing is deleted.
        let all = pages(None, &page(json!([a, b])), &page(json!([b, c]))).doc;
        assert_eq!(ids(all["items"].as_array().unwrap()), "abc");
    }

    #[test]
    fn new_ids_for_the_same_things_do_not_double_them() {
        let base = json!([{"id": "a", "x": 1}, {"id": "b", "x": 1}]);
        let again = json!([{"id": "p", "x": 1.0}, {"id": "q", "x": 1}, {"id": "n", "x": 5}]);
        assert_eq!(
            ids(&merged(base.clone(), base.clone(), again.clone())),
            "abn"
        );
        assert_eq!(
            ids(&merged(base, again, json!([{"id": "a", "x": 1}]))),
            "an"
        );
    }

    #[test]
    fn both_sides_change_one_thing() {
        let stroke = |marks: Value| page(json!([{"id": "a", "erasures": marks}]));
        let base = stroke(json!([1, 2]));
        let both = pages(
            Some(&base),
            &stroke(json!([1, 2, 3])),
            &stroke(json!([2, 4])),
        );
        assert_eq!((both.doc, both.lost), (stroke(json!([2, 4, 3])), false));

        // Both wrote another text: there are two.
        let text = |text: &str, color: &str| {
            page(json!([{"id": "a", "x": 1, "y": 1, "text": text, "color": color}]))
        };
        let base = text("", "red");
        let both = pages(Some(&base), &text("here", "red"), &text("there", "red"));
        assert!(!both.lost);
        assert_eq!(
            (&both.doc["items"][0]["text"], &both.doc["items"][1]["text"]),
            (&json!("there"), &json!("here"))
        );
        assert_eq!(both.doc["items"][1]["x"], json!(1.0 + ASIDE));
        assert_ne!(both.doc["items"][1]["id"], both.doc["items"][0]["id"]);
        // One typed, and the other one chose a color.
        let all = text("here", "blue");
        let one = pages(Some(&base), &text("here", "red"), &text("", "blue"));
        assert_eq!((&one.doc, one.lost), (&all, false));
        let one = pages(Some(&base), &text("", "blue"), &text("here", "red"));
        assert_eq!((&one.doc, one.lost), (&all, false));
        let one = pages(Some(&base), &text("here", "green"), &text("", "blue"));
        assert_eq!((&one.doc, one.lost), (&all, true));
        // Two colors: the one on the server stays, and the other goes to the history.
        let one = pages(Some(&base), &text("", "green"), &text("", "blue"));
        assert_eq!(
            (one.doc["items"][0]["color"].as_str(), one.lost),
            (Some("blue"), true)
        );
    }

    #[test]
    fn a_line_that_was_cut_stays_one_thing() {
        let piece = |id: &str, from: i32, to: i32| json!({"id": id, "points": [from, to]});
        let base = json!([piece("s", 100, 500), {"id": "t"}]);
        let a = json!([piece("s", 100, 198), piece("s/1", 202, 500), {"id": "t"}]);
        let b = json!([
            piece("s", 100, 398),
            piece("s/1", 402, 450),
            piece("s/2", 460, 500)
        ]);
        let blue = json!([{"id": "s", "points": [100, 500], "color": "blue"}, {"id": "t"}]);
        let both = |base: &Value, local: &Value, remote: &Value| {
            let [base, local, remote] = [base, local, remote].map(|items| page(items.clone()));
            let merged = pages(Some(&base), &local, &remote);
            (merged.doc["items"].clone(), merged.lost)
        };
        // The one on the server stays as a whole, and the other goes to the history.
        assert_eq!(both(&base, &a, &b), (b.clone(), true));
        assert_eq!(
            both(&base, &b, &a).0.as_array().unwrap()[..2],
            a.as_array().unwrap()[..2]
        );
        assert_eq!(both(&base, &a, &blue), (blue.clone(), true));
        assert_eq!(both(&base, &blue, &a), (a.clone(), true));
        // Only one side touched it.
        let drawn = json!([piece("s", 100, 500), {"id": "t"}, {"id": "u"}]);
        let all = json!([piece("s", 100, 198), piece("s/1", 202, 500), {"id": "t"}, {"id": "u"}]);
        assert_eq!(both(&base, &a, &drawn), (all.clone(), false));
        assert_eq!(both(&base, &drawn, &a), (all, false));
        // Taken back here, and nothing there. Or deleted here, and cut once more there.
        assert_eq!(both(&a, &base, &a), (base.clone(), false));
        assert_eq!(
            both(&a, &json!([{"id": "t"}]), &b),
            (json!(b.as_array().unwrap()), false)
        );
    }

    #[test]
    fn ink_never_lands_on_another_layout() {
        let pdf = |gaps: Value, items: Value| json!({"pdf": {"file": "f", "parts": gaps}, "items": items});
        let base = pdf(json!([]), json!([]));
        let local = pdf(json!([]), json!([{"id": "a", "x": 1}]));
        let remote = pdf(json!([5]), json!([{"id": "b", "x": 2}]));
        let both = pages(Some(&base), &local, &remote);
        assert_eq!(
            (both.doc, both.extra, both.lost),
            (remote, Some(local.clone()), false)
        );
        // Only one side touched the page.
        let room = pdf(json!([5]), json!([]));
        assert_eq!(pages(Some(&base), &base, &room).doc, room);
        assert_eq!(pages(Some(&base), &local, &base).doc, local);
    }

    #[test]
    fn a_word_file_stays_without_a_common_version() {
        let note = |word: Value| json!({"title": "t", "word": word, "pages": []});
        let merge = |local, remote| {
            let merged = manifests(None, &note(local), &note(remote), |_| false, |_| false);
            merged.doc["word"].clone()
        };
        assert_eq!(merge(json!("a"), Value::Null), "a");
        assert_eq!(merge(Value::Null, json!("a")), "a");
        assert_eq!(merge(json!("a"), json!("b")), "b"); // and the client keeps a second note
    }

    #[test]
    fn a_folder_is_no_reason_for_a_conflict() {
        // "" is a note without the field, and "-" one with `null`.
        let note = |folder: &str| match folder {
            "" => json!({"title": "t", "pages": []}),
            "-" => json!({"title": "t", "folder": null, "pages": []}),
            _ => json!({"title": "t", "folder": folder, "pages": []}),
        };
        for (base, local, remote, expected) in [
            (Some("a"), "b", "a", "b"),
            (Some("a"), "a", "b", "b"),
            (Some("a"), "b", "c", "c"),
            (Some("a"), "-", "a", "-"),
            (Some("a"), "a", "", ""),
            (Some("a"), "-", "", ""),
            (Some("a"), "-", "b", "b"),
            (Some(""), "b", "-", "b"),
            (Some("-"), "b", "", "b"),
            (Some(""), "", "-", "-"),
            (None, "a", "", "a"),
            (None, "-", "a", "a"),
            (None, "a", "b", "b"),
        ] {
            let base = base.map(note);
            let (local, remote) = (note(local), note(remote));
            let merged = manifests(base.as_ref(), &local, &remote, |_| false, |_| false);
            assert_eq!((merged.doc, merged.lost), (note(expected), false));
        }
    }

    #[test]
    fn manifests_keep_pages_that_were_changed() {
        let note = |title: &str, pages: &str| {
            let pages: Vec<String> = pages.chars().map(String::from).collect();
            json!({"title": title, "word": null, "new": 1, "pages": pages})
        };
        let merge = |local: Value, remote: Value, here: &str, there: &str| {
            let base = note("t", "abc");
            let merged = manifests(
                Some(&base),
                &local,
                &remote,
                |p| here.contains(p),
                |p| there.contains(p),
            );
            let pages = merged.doc["pages"].as_array().unwrap().iter();
            let pages: String = pages.map(|p| p.as_str().unwrap()).collect();
            (
                merged.doc["title"].as_str().unwrap().to_string(),
                pages,
                merged.lost,
            )
        };
        let is = |title: &str, pages: &str, lost| (title.to_string(), pages.to_string(), lost);
        assert_eq!(
            merge(note("t", "abxc"), note("u", "ab"), "", ""),
            is("u", "abx", false)
        );
        assert_eq!(
            merge(note("t", "abc"), note("t", "ab"), "c", ""),
            is("t", "abc", false)
        );
        assert_eq!(
            merge(note("t", "bc"), note("t", "abc"), "", "a"),
            is("t", "abc", false)
        );
        assert_eq!(
            merge(note("t", "cab"), note("t", "abcd"), "", ""),
            is("t", "cdab", false)
        );
        // Together they deleted all of them.
        assert_eq!(
            merge(note("t", "b"), note("t", "a"), "", ""),
            is("t", "ab", false)
        );
        assert_eq!(
            merge(note("l", "abc"), note("r", "abc"), "", ""),
            is("r", "abc", true)
        );
    }
}
