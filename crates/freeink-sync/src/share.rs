//! Links to a copy of a note: how one is written and read, and how somebody without an account
//! opens it. `Client::share` makes them, `Api::links` and `Api::end_link` list and end them.
//!
//! What a link brings was made by a stranger, and so was perhaps its server. Everything else that
//! this crate reads comes from the user.

use crate::Error;
use crate::api::{Api, Http};
use crate::client::{page_ids, pull::set_page_ids};
use crate::content::{Part, give_ids, pdf_of, picture_ids, put_pictures};
use crate::crypto::Key;
use crate::files::FileRef;
use crate::wire::{LinkPart, MANIFEST, MAX_LINK, MAX_LINK_PAGES, Problem};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Bytes of a page when it is unpacked. One with 300 lines has half a megabyte. Parsed, it takes 20
/// times the memory.
const MAX_PAGE: u64 = 16 * 1024 * 1024;
/// Bytes of everything in a link when it is unpacked, with each picture as often as it is shown.
const MAX_OPENED: u64 = 1024 * 1024 * 1024;

/// How much may still come. The same for sharing and opening, so that whatever can be shared can be
/// opened.
pub(crate) struct Budget(u64);

impl Default for Budget {
    fn default() -> Self {
        Self(MAX_OPENED)
    }
}

impl Budget {
    pub fn too_large() -> Error {
        let message = "This note is too large for a link";
        Error::Refused(Problem::TooLarge, message.into(), Vec::new())
    }

    pub fn take(&mut self, bytes: u64) -> Result<(), Error> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(Self::too_large)?;
        Ok(())
    }

    pub fn part(&mut self, bytes: u64) -> Result<(), Error> {
        if bytes > MAX_PAGE {
            return Err(Self::too_large());
        }
        self.take(bytes)
    }

    /// All pictures of a page are in the memory at once. A few bytes can show one a thousand times.
    pub fn pictures(&mut self, part: &Part) -> Result<(), Error> {
        let sizes = picture_ids(&part.doc).filter_map(|id| Some(part.files.get(id)?.size));
        let all = sizes.fold(0, u64::saturating_add);
        if all > MAX_LINK {
            return Err(Self::too_large());
        }
        self.take(all)
    }
}

/// A link: `https://<server>/s#<id>.<key>`. **Whoever has it can read the note.** It must not get
/// into a log, or to a server: a browser keeps what is behind the `#` for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// Such as `https://notes.example.org`. The requests go there.
    pub server: String,
    pub link: Uuid,
    key: Key,
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (server, link) = (&self.server, self.link.simple());
        write!(f, "{server}/s#{link}.{}", self.key.to_text())
    }
}

impl Address {
    /// The text of a link of the user, from its id at any time. `server` as in `Address::server`,
    /// `account` is the account key.
    pub fn new(server: &str, link: Uuid, account: &Key) -> Result<Self, Error> {
        let server = server.trim_end_matches('/');
        if !is_server(server) {
            return Err(Error::Damaged("the address of the server"));
        }
        Ok(Self {
            server: server.into(),
            link,
            key: account.of_link(link),
        })
    }

    /// Reads what somebody pasted. There is one way to write a link, and nothing else is one.
    pub fn read(text: &str) -> Result<Self, Error> {
        let text = text.trim();
        let read = || {
            let (server, secret) = text.split_once("/s#")?;
            let (link, key) = secret.split_once('.')?;
            Some(Self {
                server: server.into(),
                link: Uuid::try_parse(link).ok()?,
                key: Key::from_text(key).ok()?,
            })
        };
        let good = |read: &Self| is_server(&read.server) && read.to_string() == text;
        let link = read().filter(good);
        link.ok_or(Error::Damaged("this link is not complete"))
    }
}

/// `https`, or `http` for a server on this computer, a host, perhaps a port and a path.
fn is_server(address: &str) -> bool {
    let is_word = |text: &str, also: &str| {
        let mut letters = text.chars();
        !text.is_empty() && letters.all(|c| c.is_ascii_alphanumeric() || also.contains(c))
    };
    let Some((kind, rest)) = address.split_once("://") else {
        return false;
    };
    let mut path = rest.split('/');
    let host = path.next().unwrap_or_default();
    // An IPv6 address has colons of its own.
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.ends_with(']') => (name, Some(port)),
        _ => (host, None),
    };
    let is_host = match name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        Some(ip) => ip.parse::<std::net::Ipv6Addr>().is_ok(),
        None => is_word(name, ".-"),
    };
    let is_here = ["localhost", "127.0.0.1", "[::1]"].contains(&name);
    (kind == "https" || kind == "http" && is_here)
        && is_host
        && port.is_none_or(|port| port.parse::<u16>().is_ok_and(|n| n.to_string() == port))
        && path.all(|word| is_word(word, ".-_~") && word != "." && word != "..")
}

/// What `open` brings, in this order.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// A copy begins: its `title`, when it was `created`, the ids of its `pages` in their order,
    /// and the id of its `word` file or `null`. **If there was one before in the same call, forget
    /// it**: the owner sent another copy meanwhile.
    Begin { manifest: Value },
    /// A page with its pictures, without its `id`. Perhaps this program does not know all of it.
    Page { page: Uuid, doc: Value },
    /// The next bytes of a PDF or Word file, up to `size`. An empty file has one piece.
    File {
        file: String,
        size: u64,
        from: u64,
        bytes: Vec<u8>,
    },
}

/// Opens a link, without an account. `http` sends to `address.server`, and `take` gets the note
/// piece by piece. An error of it ends this. Refused as `NotFound` if nothing is there (any more):
/// the server does not say why.
///
/// Notes, pages and files of the user cannot be named by a stranger: pages and files get new ids
/// here. The note needs one, too. Its `folder` is left out.
///
/// This makes sure that everything is what the owner of the link has sent, and not too much: 2000
/// pages, 16 MB for a page, 200 MB for the pictures of a page and 1 GB for everything. **The program
/// still has to**
///
/// - stop reading an answer after `wire::MAX_OBJECT` bytes, follow no redirect and give up when the
///   server is silent,
/// - ask before it opens a link that it got from elsewhere, and show which server that is,
/// - look for enough space on the disk, and write the note only when all of it has arrived,
/// - check every value as in a file from a stranger: numbers, the length of the title, how many
///   items there are. `content::shown` tells whether it can show a page, and if
///   `content::Common::new` has something in `read`, the page has more than the user will see,
/// - load no picture whose `src` is not `data:` with a type that it knows,
/// - treat pictures, PDFs and Word files as data that may want to do harm.
pub fn open<H: Http>(
    http: H,
    address: &Address,
    mut take: impl FnMut(Piece) -> Result<(), Error>,
) -> Result<(), Error> {
    // Never with a token: this may be the server of somebody else.
    let mut opened = Opened {
        api: Api::new(http, None),
        address,
        has_begun: false,
    };
    match opened.copy(&mut take) {
        // An object went away: the link has ended, or shows another copy now.
        Err(Error::Refused(Problem::NotFound, ..)) if opened.has_begun => opened.copy(&mut take),
        done => done,
    }
}

struct Opened<'a, H> {
    api: Api<H>,
    address: &'a Address,
    has_begun: bool,
}

impl<H: Http> Opened<'_, H> {
    fn copy(&mut self, take: &mut impl FnMut(Piece) -> Result<(), Error>) -> Result<(), Error> {
        let shared = self.api.shared(self.address.link)?;
        self.has_begun = true;
        let damaged = Error::Damaged("the note of this link");
        let mut parts = HashMap::new();
        for part in &shared.parts {
            if parts.insert(part.part, part).is_some() {
                return Err(damaged);
            }
        }
        let mut budget = Budget::default();
        let manifest = parts.get(&MANIFEST).ok_or(damaged.clone())?;
        let manifest = self.part(manifest, &mut budget)?;
        let named = manifest.doc.get("pages").and_then(Value::as_array);
        let pages = page_ids(&manifest.doc);
        let is_good = (1..=MAX_LINK_PAGES).contains(&pages.len())
            && named.is_some_and(|named| named.len() == pages.len())
            && pages.iter().collect::<HashSet<_>>().len() == pages.len();
        if !is_good {
            return Err(damaged);
        }

        let mut files = Files::default();
        let mut doc = manifest.doc;
        if let Some(fields) = doc.as_object_mut() {
            fields.remove("folder");
        }
        let ids: Vec<Uuid> = pages.iter().map(|_| Uuid::new_v4()).collect();
        set_page_ids(&mut doc, &ids);
        if let Some(word) = doc.get_mut("word").filter(|word| !word.is_null()) {
            files.rename(word, &manifest.files, &mut budget)?;
        }
        take(Piece::Begin { manifest: doc })?;
        for (old, page) in pages.iter().zip(ids) {
            let part = parts.get(old).ok_or(damaged.clone())?;
            let mut part = self.part(part, &mut budget)?;
            budget.pictures(&part)?;
            self.bring_pictures(&mut part)?;
            if pdf_of(&part.doc).is_some() {
                let file = &mut part.doc["pdf"]["file"];
                files.rename(file, &part.files, &mut budget)?;
            }
            give_ids(&mut part.doc);
            take(Piece::Page {
                page,
                doc: part.doc,
            })?;
        }
        for (file, from) in files.all {
            let size = from.size;
            for piece in from.pieces()? {
                take(Piece::File {
                    file: file.clone(),
                    size,
                    from: piece.from,
                    bytes: piece.open(&self.object(piece.object)?)?,
                })?;
            }
            if size == 0 {
                take(Piece::File {
                    file,
                    size,
                    from: 0,
                    bytes: Vec::new(),
                })?;
            }
        }
        Ok(())
    }

    fn object(&mut self, hash: crate::wire::Hash) -> Result<Vec<u8>, Error> {
        self.api.shared_object(self.address.link, hash)
    }

    fn part(&mut self, part: &LinkPart, budget: &mut Budget) -> Result<Part, Error> {
        // Packing makes nothing larger, but for some bytes.
        if part.body.len() as u64 > MAX_PAGE.div_ceil(crate::crypto::PIECE as u64) + 1 {
            return Err(Budget::too_large());
        }
        let mut objects = Vec::new();
        for hash in &part.body {
            objects.push(self.object(*hash)?);
        }
        let Address { link, key, .. } = self.address;
        let (opened, size) =
            Part::open_within(MAX_PAGE, &objects, key, *link, part.part, part.rev)?;
        budget.part(size)?;
        Ok(opened)
    }

    fn bring_pictures(&mut self, part: &mut Part) -> Result<(), Error> {
        let ids: HashSet<String> = picture_ids(&part.doc).map(String::from).collect();
        let mut pictures = HashMap::new();
        for id in ids {
            let from = part.files.get(&id);
            let from = from.ok_or(Error::Damaged("a picture is missing"))?;
            let mut picture = Vec::new();
            for piece in from.pieces()? {
                picture.extend(piece.open(&self.object(piece.object)?)?);
            }
            pictures.insert(id, picture);
        }
        let read = |id: &str| pictures.get(id).cloned().ok_or(Error::Damaged("a picture"));
        put_pictures(&mut part.doc, read)
    }
}

/// The PDFs and Word files of a note.
#[derive(Default)]
struct Files {
    new_ids: BTreeMap<String, String>,
    all: Vec<(String, FileRef)>,
}

impl Files {
    /// Gives a file another id: the user may have one with this id, and its content counts as known.
    fn rename(
        &mut self,
        file: &mut Value,
        refs: &BTreeMap<String, FileRef>,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        let old = file.as_str().ok_or(Error::Damaged("the id of a file"))?;
        if !self.new_ids.contains_key(old) {
            let from = refs.get(old).ok_or(Error::Damaged("a file is missing"))?;
            budget.take(from.size)?;
            let new = Uuid::new_v4().to_string();
            self.all.push((new.clone(), from.clone()));
            self.new_ids.insert(old.into(), new);
        }
        *file = self.new_ids[old].clone().into();
        Ok(())
    }
}
