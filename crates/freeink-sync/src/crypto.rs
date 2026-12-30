//! Everything that is secret. The server never gets a key, only what is encrypted with one.

use crate::Error;
use crate::wire::{Hash, Kdf, Lock, MAX_OBJECT};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

/// XChaCha20-Poly1305. The first byte of everything encrypted, so that another one can follow.
const ALGORITHM: u8 = 1;
const NONCE: usize = 24;
const OVERHEAD: usize = 1 + NONCE + 16;
/// How much content fits into one object.
pub const PIECE: usize = MAX_OBJECT - OVERHEAD;

/// A server that asks for less wants to guess the password.
const LEAST_MEMORY_KIB: u32 = 64 * 1024;
const LEAST_PASSES: u32 = 3;
/// A server that asks for more wants to stop the computer.
const MOST_MEMORY_KIB: u32 = 1024 * 1024;
const MOST_PASSES: u32 = 20;

#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; 32]);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Key")
    }
}

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has random numbers");
    bytes
}

impl Key {
    pub fn random() -> Self {
        Self(random())
    }

    pub fn from_text(text: &str) -> Result<Self, Error> {
        let bytes = BASE64.decode(text).map_err(|_| Error::Damaged("a key"))?;
        Ok(Self(bytes.try_into().map_err(|_| Error::Damaged("a key"))?))
    }

    pub fn to_text(&self) -> String {
        BASE64.encode(self.0)
    }

    /// Another key. Whoever has it cannot get back to this one.
    fn derive(&self, label: &str, data: &[u8]) -> Self {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC takes any key");
        for part in [label.as_bytes(), &[0], data] {
            mac.update(part);
        }
        Self(mac.finalize().into_bytes().into())
    }

    /// Of an account key: the key for the pages and the manifest of a note.
    pub fn of_note(&self, note: Uuid) -> Self {
        self.derive("freeink note 1", note.as_bytes())
    }

    /// Of an account key: the key for a file with this content. The same file is uploaded once,
    /// also from another device, and nobody else can tell which file it is.
    pub fn of_file(&self, content: Hash) -> Self {
        self.derive("freeink file 1", &content.0)
    }

    /// Of an account key: the key of a link. Whoever has the link has this key, so it opens nothing
    /// but the copy that was made for the link.
    pub fn of_link(&self, link: Uuid) -> Self {
        self.derive("freeink link 1", link.as_bytes())
    }

    /// Of the key of a link: the revision for a part with this content, which is its JSON with
    /// `modified` = 0. A page that stays the same is not sent again, and an interrupted upload
    /// goes on.
    pub fn revision(&self, part: Uuid, content: &[u8]) -> Uuid {
        let data = [&part.as_bytes()[..], &Hash::of(content).0].concat();
        self.derive("freeink revision 1", &data).to_id()
    }

    fn to_id(&self) -> Uuid {
        uuid::Builder::from_custom_bytes(self.0[..16].try_into().expect("16 bytes")).into_uuid()
    }

    /// Of an account key: the id for a page that has none, for all pages with this content that
    /// came before it. The server sees ids, so it must not be able to guess the content.
    pub(crate) fn page_id(&self, content: [u8; 32], before: u64) -> Uuid {
        let data = [&content[..], &before.to_be_bytes()].concat();
        self.derive("freeink page 1", &data).to_id()
    }

    /// Encrypts at most `PIECE` bytes. `place` says where they belong, and must be the same to
    /// decrypt them. The same content for the same place gives the same bytes, so that an
    /// interrupted upload can go on.
    pub fn seal(&self, place: &[u8], content: &[u8]) -> Vec<u8> {
        let mut nonce_of = place.to_vec();
        nonce_of.extend(Hash::of(content).0);
        let nonce = self.derive("freeink nonce 1", &nonce_of).0;
        let nonce = &nonce[..NONCE];
        let message = Payload {
            msg: content,
            aad: place,
        };
        let cipher = XChaCha20Poly1305::new(&self.0.into());
        let sealed = cipher.encrypt(nonce.try_into().expect("24 bytes"), message);
        let mut out = vec![ALGORITHM];
        out.extend(nonce);
        out.extend(sealed.expect("the content is small enough"));
        out
    }

    pub fn open(&self, place: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Error> {
        let damaged = Error::Damaged("an encrypted object");
        if sealed.first().is_some_and(|&a| a != ALGORITHM) {
            return Err(Error::TooNew);
        }
        if sealed.len() < OVERHEAD {
            return Err(damaged);
        }
        let (nonce, sealed) = sealed[1..].split_at(NONCE);
        let message = Payload {
            msg: sealed,
            aad: place,
        };
        let cipher = XChaCha20Poly1305::new(&self.0.into());
        cipher
            .decrypt(nonce.try_into().expect("24 bytes"), message)
            .map_err(|_| damaged)
    }

    fn lock(&self, account: &Key) -> Lock {
        let sealed = self
            .derive("freeink lock 1", b"")
            .seal(b"account key", &account.0);
        Lock {
            auth: self.auth(),
            key: BASE64.encode(sealed),
        }
    }

    /// What the server gets to know the user.
    pub fn auth(&self) -> String {
        self.derive("freeink sign in 1", b"").to_text()
    }

    /// The account key that `lock` put away.
    pub fn unlock(&self, locked: &str) -> Result<Key, Error> {
        let sealed = BASE64
            .decode(locked)
            .map_err(|_| Error::Damaged("the account key"))?;
        let key = self
            .derive("freeink lock 1", b"")
            .open(b"account key", &sealed)?;
        let key = key
            .try_into()
            .map_err(|_| Error::Damaged("the account key"))?;
        Ok(Key(key))
    }
}

pub fn new_kdf() -> Kdf {
    Kdf {
        salt: BASE64.encode(random::<16>()),
        memory_kib: LEAST_MEMORY_KIB,
        passes: LEAST_PASSES,
    }
}

/// The same settings with another salt. A server uses it to answer for users that do not exist.
pub fn kdf_with(salt: &[u8], kdf: Kdf) -> Kdf {
    Kdf {
        salt: BASE64.encode(salt),
        ..kdf
    }
}

/// The key of a password. Takes a moment and 64 MB, so that guessing takes long.
pub fn password_key(password: &str, kdf: &Kdf) -> Result<Key, Error> {
    let bounds = (LEAST_MEMORY_KIB..=MOST_MEMORY_KIB).contains(&kdf.memory_kib)
        && (LEAST_PASSES..=MOST_PASSES).contains(&kdf.passes);
    let salt = BASE64
        .decode(&kdf.salt)
        .ok()
        .filter(|s| s.len() == 16 && bounds);
    let salt = salt.ok_or(Error::Damaged("the settings for the password"))?;
    let params = Params::new(kdf.memory_kib, kdf.passes, 1, Some(32));
    let params = params.map_err(|_| Error::Damaged("the settings for the password"))?;
    // macOS and Windows may type "ế" as different letters.
    let password: String = password.nfkc().collect();
    let mut key = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &salt, &mut key)
        .map_err(|_| Error::Damaged("the password"))?;
    Ok(Key(key))
}

pub fn password_lock(password: &str, account: &Key) -> Result<(Kdf, Lock), Error> {
    let kdf = new_kdf();
    let lock = password_key(password, &kdf)?.lock(account);
    Ok((kdf, lock))
}

/// Without letters that look like another one.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A code to write down, such as `7QK2-…`, with 160 random bits.
pub fn new_recovery_code() -> String {
    let letters = random::<32>().map(|b| LETTERS[usize::from(b % 32)] as char);
    let groups: Vec<String> = letters.chunks(4).map(|g| g.iter().collect()).collect();
    groups.join("-")
}

/// Forgives small letters, missing dashes and letters that look alike.
pub fn recovery_key(code: &str) -> Result<Key, Error> {
    let code: String = (code.chars())
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    if code.len() != 32 || !code.bytes().all(|b| LETTERS.contains(&b)) {
        return Err(Error::Damaged("the recovery code"));
    }
    Ok(Key(Hash::of(code.as_bytes()).0).derive("freeink recovery 1", b""))
}

pub fn recovery_lock(code: &str, account: &Key) -> Result<Lock, Error> {
    Ok(recovery_key(code)?.lock(account))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_key_and_place_open_an_object() {
        let (key, note) = (Key::random(), Uuid::from_u128(7));
        let sealed = key.of_note(note).seal(b"page 1", b"ink");
        assert_eq!(key.of_note(note).open(b"page 1", &sealed).unwrap(), b"ink");
        // The same again, so an upload can go on, but never for other content or another place.
        assert_eq!(key.of_note(note).seal(b"page 1", b"ink"), sealed);
        let nonce = |sealed: &[u8]| sealed[1..=NONCE].to_vec();
        assert_ne!(
            nonce(&key.of_note(note).seal(b"page 1", b"ink!")),
            nonce(&sealed)
        );
        assert_ne!(
            nonce(&key.of_note(note).seal(b"page 2", b"ink")),
            nonce(&sealed)
        );

        assert!(key.of_note(note).open(b"page 2", &sealed).is_err());
        assert!(key.of_note(Uuid::nil()).open(b"page 1", &sealed).is_err());
        assert!(
            Key::random()
                .of_note(note)
                .open(b"page 1", &sealed)
                .is_err()
        );
        for n in 0..sealed.len() {
            let mut damaged = sealed.clone();
            damaged[n] ^= 1;
            assert!(key.of_note(note).open(b"page 1", &damaged).is_err());
            assert!(key.of_note(note).open(b"page 1", &sealed[..n]).is_err());
        }
        let newer = [&[ALGORITHM + 1], &sealed[1..]].concat();
        assert_eq!(
            key.of_note(note).open(b"page 1", &newer),
            Err(Error::TooNew)
        );
    }

    #[test]
    fn password_and_recovery_code_open_the_account() {
        let account = Key::random();
        let (kdf, lock) = password_lock("mật khẩu", &account).unwrap();
        // The same letters, as another system types them.
        let same = password_key("mật khẩu", &kdf).unwrap();
        assert_eq!(
            (same.auth(), same.unlock(&lock.key).unwrap()),
            (lock.auth.clone(), account.clone())
        );
        let other = password_key("mat khau", &kdf).unwrap();
        assert_ne!(other.auth(), lock.auth);
        assert!(other.unlock(&lock.key).is_err());

        let code = new_recovery_code();
        let lock = recovery_lock(&code, &account).unwrap();
        let typed = recovery_key(&code.to_lowercase().replace('-', " ").replace('0', "o"));
        assert_eq!(typed.unwrap().unlock(&lock.key).unwrap(), account);
        assert!(recovery_key(&code[1..]).is_err());

        // A server cannot ask for keys that are easy to guess, or for all the memory.
        for (memory_kib, passes) in [(1024, 3), (64 * 1024, 1), (u32::MAX, 3), (64 * 1024, 1000)] {
            let kdf = Kdf {
                memory_kib,
                passes,
                ..kdf.clone()
            };
            assert!(password_key("mật khẩu", &kdf).is_err());
        }
    }
}
