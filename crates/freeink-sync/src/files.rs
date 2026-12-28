//! The files of a note on the server: PDFs, Word files and large pictures, in pieces.

use crate::Error;
use crate::crypto::{Key, PIECE};
use crate::wire::Hash;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Bytes. Smaller Word files go as a whole: older programs can read them, and versions of them
/// take little space.
const CUT_FROM: u64 = 1 << 20;
/// Bytes. A piece of its own costs two requests.
const LEAST: u64 = 32 * 1024;
const MOST_PIECES: usize = 1000;

/// Where the objects of a file are, and the key for them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRef {
    /// Empty if every part has its own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    pub size: u64,
    pub objects: Vec<Hash>,
    /// Of a large Word file: what each object holds. The next version of the file has the same
    /// objects for the parts that stay the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<FilePart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilePart {
    pub key: String,
    pub size: u64,
}

/// What one object of a file holds.
pub(crate) struct Piece {
    pub object: Hash,
    pub from: u64,
    pub size: usize,
    key: Key,
    place: Vec<u8>,
}

impl Piece {
    pub fn seal(&self, content: &[u8]) -> Vec<u8> {
        self.key.seal(&self.place, content)
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, Error> {
        let content = self.key.open(&self.place, sealed)?;
        match content.len() == self.size {
            true => Ok(content),
            false => Err(Error::Damaged("a file")),
        }
    }
}

fn place(n: usize, count: usize) -> Vec<u8> {
    let mut place = b"file".to_vec();
    place.extend((n as u32).to_be_bytes());
    place.extend((count as u32).to_be_bytes());
    place
}

/// The sizes of the pieces of a file that is not cut in any special way.
fn even(size: u64) -> impl Iterator<Item = u64> {
    let piece = PIECE as u64;
    (0..size.div_ceil(piece)).map(move |n| piece.min(size - n * piece))
}

impl FileRef {
    /// Where a file will be on the server. `read` gives so many bytes of it from a place on.
    pub(crate) fn new(
        account: &Key,
        size: u64,
        read: impl Fn(u64, usize) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        let mut to = Self {
            key: String::new(),
            size,
            objects: Vec::new(),
            parts: Vec::new(),
        };
        let mut from = 0;
        let cuts = cuts(size, &read)?;
        if cuts.len() > 1 {
            for size in cuts {
                let content = read(from, size as usize)?;
                let key = account.of_file(Hash::of(&content));
                to.objects.push(Hash::of(&key.seal(&place(0, 1), &content)));
                let key = key.to_text();
                to.parts.push(FilePart { key, size });
                from += size;
            }
            return Ok(to);
        }
        if size <= PIECE as u64 {
            let content = read(0, size as usize)?;
            let key = account.of_file(Hash::of(&content));
            if size > 0 {
                to.objects.push(Hash::of(&key.seal(&place(0, 1), &content)));
            }
            to.key = key.to_text();
            return Ok(to);
        }
        // The key comes from the whole content, so a longer file is read twice.
        let mut content = Sha256::new();
        for size in even(size) {
            content.update(read(from, size as usize)?);
            from += size;
        }
        let key = account.of_file(Hash(content.finalize().into()));
        let count = even(size).count();
        for (n, size) in even(size).enumerate() {
            let content = read((n * PIECE) as u64, size as usize)?;
            let object = key.seal(&place(n, count), &content);
            to.objects.push(Hash::of(&object));
        }
        to.key = key.to_text();
        Ok(to)
    }

    pub(crate) fn pieces(&self) -> Result<Vec<Piece>, Error> {
        let count = self.objects.len();
        // Check the declared size before allocating anything based on it.
        if self.parts.is_empty() && self.size.div_ceil(PIECE as u64) != count as u64 {
            return Err(Error::Damaged("a file"));
        }
        let sizes: Vec<u64> = match self.parts.is_empty() {
            true => even(self.size).collect(),
            false => self.parts.iter().map(|p| p.size).collect(),
        };
        let total = sizes.iter().try_fold(0, |all: u64, s| all.checked_add(*s));
        let is_good = |s: &u64| (1..=PIECE as u64).contains(s);
        if sizes.len() != count || total != Some(self.size) || !sizes.iter().all(is_good) {
            return Err(Error::Damaged("a file"));
        }
        let mut from = 0;
        let pieces = sizes.into_iter().enumerate().map(|(n, size)| {
            let start = from;
            from += size;
            let (key, place) = match self.parts.get(n) {
                // As if it were a whole file.
                Some(part) => (&part.key, place(0, 1)),
                None => (&self.key, place(n, count)),
            };
            Ok(Piece {
                object: self.objects[n],
                from: start,
                size: size as usize,
                key: Key::from_text(key)?,
                place,
            })
        });
        pieces.collect()
    }
}

/// The sizes of the pieces of a large Word file, or nothing. It is a ZIP, where an entry that did
/// not change, such as a picture, has the same bytes in the next version, but at another place.
fn cuts(
    size: u64,
    read: &impl Fn(u64, usize) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u64>, Error> {
    if size <= CUT_FROM {
        return Ok(Vec::new());
    }
    // The end of a ZIP is a record of 22 bytes and a comment of at most 64 KB. It tells where the
    // list of entries is.
    let tail = size.min(22 + 0xFFFF);
    let tail = read(size - tail, tail as usize)?;
    let end = tail.windows(22).rposition(|w| w.starts_with(b"PK\x05\x06"));
    let Some(end) = end.map(|at| &tail[at..]) else {
        return Ok(Vec::new());
    };
    let (len, list) = (number(end, 12, 4), number(end, 16, 4));
    if list + len > size || len > PIECE as u64 {
        return Ok(Vec::new());
    }
    let entries = read(list, len as usize)?;
    let mut entries = &entries[..];
    let mut starts = BTreeSet::from([0, list]);
    while entries.len() >= 46 && entries.starts_with(b"PK\x01\x02") {
        starts.insert(number(entries, 42, 4).min(list));
        let more: u64 = [28, 30, 32].map(|at| number(entries, at, 2)).iter().sum();
        entries = entries.get(46 + more as usize..).unwrap_or_default();
    }
    let starts: Vec<u64> = starts.into_iter().collect();
    let mut least = LEAST;
    loop {
        // Small entries stay together with their neighbors.
        let large = starts.windows(2).filter(|e| e[1] - e[0] >= least);
        let mut all: BTreeSet<u64> = large.flatten().copied().collect();
        all.extend([0, size]);
        let all: Vec<u64> = all.into_iter().collect();
        let sizes: Vec<u64> = all.windows(2).flat_map(|e| even(e[1] - e[0])).collect();
        if sizes.len() <= MOST_PIECES || least > size {
            return Ok(sizes);
        }
        least *= 2;
    }
}

/// As a ZIP writes it, lowest byte first.
fn number(bytes: &[u8], at: usize, len: usize) -> u64 {
    let bytes = bytes[at..at + len].iter().rev();
    bytes.fold(0, |all, byte| all << 8 | u64::from(*byte))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// A ZIP as far as this module reads it.
    fn zip(entries: &[Vec<u8>]) -> Vec<u8> {
        let (mut file, mut list) = (Vec::new(), Vec::new());
        for content in entries {
            let mut line = [0; 46 + 3];
            line[..4].copy_from_slice(b"PK\x01\x02");
            line[28] = 3; // a name of three letters
            line[42..46].copy_from_slice(&(file.len() as u32).to_le_bytes());
            list.extend(line);
            file.extend(content);
        }
        let mut end = [0; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[12..16].copy_from_slice(&(list.len() as u32).to_le_bytes());
        end[16..20].copy_from_slice(&(file.len() as u32).to_le_bytes());
        [file, list, end.into()].concat()
    }

    fn noise(size: usize) -> Vec<u8> {
        let mut noise = vec![0; size];
        getrandom::fill(&mut noise).unwrap();
        noise
    }

    fn part(file: &[u8], from: u64, len: usize) -> Result<Vec<u8>, Error> {
        Ok(file[from as usize..from as usize + len].to_vec())
    }

    fn place_of(file: &[u8], key: &Key) -> FileRef {
        FileRef::new(key, file.len() as u64, |from, len| part(file, from, len)).unwrap()
    }

    fn there_and_back(file: &[u8], to: &FileRef) {
        let pieces = to.pieces().unwrap();
        let bytes = pieces.iter().flat_map(|piece| {
            let sealed = piece.seal(&part(file, piece.from, piece.size).unwrap());
            assert_eq!(Hash::of(&sealed), piece.object);
            piece.open(&sealed).unwrap()
        });
        assert!(bytes.eq(file.iter().copied()));
    }

    #[test]
    fn versions_of_a_word_file_share_their_pictures() {
        let key = Key::random();
        let pictures = [400_000, 20, 300_000, PIECE + 5].map(noise);
        let with = |text: usize| {
            let mut all = vec![noise(50), noise(text)];
            all.extend(pictures.clone());
            zip(&all)
        };
        let (old, new) = (with(40_000), with(40_123));
        let [old_to, new_to] = [&old, &new].map(|file| place_of(file, &key));
        there_and_back(&old, &old_to);
        there_and_back(&new, &new_to);
        let known: HashSet<Hash> = old_to.objects.iter().copied().collect();
        let pieces = new_to.pieces().unwrap();
        let sent = pieces.iter().filter(|p| !known.contains(&p.object));
        // The text, what is in front of it, and the list at the end.
        assert_eq!(
            sent.map(|p| p.size).sum::<usize>(),
            50 + 40_123 + 6 * 49 + 22
        );
        // The server must not be able to guess what is in it.
        let other = place_of(&old, &Key::random());
        assert!(other.objects.iter().all(|o| !known.contains(o)));
    }

    #[test]
    fn other_files_stay_as_older_programs_know_them() {
        let key = Key::random();
        let mut wrong = zip(&[noise(600_000), noise(600_000)]);
        let end = wrong.len() - 6;
        wrong[end..end + 4].fill(0xFF); // the list is behind the end
        let small = zip(&[noise(400_000), noise(400_000)]);
        for file in [small, noise(2_000_000), noise(PIECE + 1), wrong, vec![]] {
            let to = place_of(&file, &key);
            assert!(to.parts.is_empty());
            there_and_back(&file, &to);
        }
    }

    #[test]
    fn a_file_with_many_pictures_has_not_too_many_pieces() {
        let file = zip(&vec![noise(33_000); 1500]);
        let to = place_of(&file, &Key::random());
        assert!(to.objects.len() <= MOST_PIECES);
        there_and_back(&file, &to);
    }

    #[test]
    fn a_place_that_makes_no_sense_is_refused() {
        let file = zip(&[noise(600_000), noise(600_000)]);
        let good = place_of(&file, &Key::random());
        for change in [
            |to: &mut FileRef| to.size += 1,
            |to: &mut FileRef| to.objects.truncate(1),
            |to: &mut FileRef| to.parts[0].size = u64::MAX,
            |to: &mut FileRef| to.parts.clear(),
            |to: &mut FileRef| {
                to.parts.clear();
                to.size = u64::MAX;
            },
        ] {
            let mut to = good.clone();
            change(&mut to);
            assert!(to.pieces().is_err());
        }
    }
}
