//! A client in a Web Worker: signs in, gets the notes, changes one and sends it.
#![cfg(target_arch = "wasm32")]

/// There is no `freeink.db` here to compare with.
mod disk {
    use super::library::Note;
    use freeink_sync::{client::Library, crypto::Key};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    type Files = BTreeMap<(Uuid, String), Vec<u8>>;

    pub struct Disk {
        pub library: Box<dyn Library>,
    }

    impl Disk {
        pub fn save(&self, _: Uuid, _: &Note, _: &Files) {}
        pub fn delete(&self, _: Uuid) {}
        pub fn update(&self) {}
        pub fn change_account(&mut self, _: &Key) {}
        pub fn check(&self, _: Uuid, _: Option<&Note>, _: &Files) {}
        pub fn ids(&self) -> Vec<Uuid> {
            Vec::new()
        }
    }
}
#[path = "../common/library.rs"]
#[allow(dead_code)]
mod library;

use freeink_sync::api::{Api, Http, Request};
use freeink_sync::client::Client;
use library::{Program, Shared};
use serde_json::json;

// What `worker.js` does.
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn random(to: *mut u8, len: usize);
    fn now() -> f64;
    fn tell(text: *const u8, len: usize);
    /// A text and its length each. Returns the length of the answer, or -1 without one.
    fn send(
        method: *const u8,
        method_len: usize,
        path: *const u8,
        path_len: usize,
        token: *const u8,
        token_len: usize,
        body: *const u8,
        body_len: usize,
    ) -> i32;
    fn status() -> u32;
    fn take(to: *mut u8);
}

#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    to: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    unsafe { random(to, len) };
    Ok(())
}

/// Waits for the answer, which only a worker may do.
struct Net;

impl Http for Net {
    fn send(&mut self, r: Request) -> Result<(u16, Vec<u8>), String> {
        let token = r.token.unwrap_or_default();
        let len = unsafe {
            send(
                r.method.as_ptr(),
                r.method.len(),
                r.path.as_ptr(),
                r.path.len(),
                token.as_ptr(),
                token.len(),
                r.body.as_ptr(),
                r.body.len(),
            )
        };
        let mut answer = vec![0; usize::try_from(len).map_err(|_| "no answer")?];
        unsafe { take(answer.as_mut_ptr()) };
        Ok((unsafe { status() } as u16, answer))
    }
}

fn say(text: &str) {
    unsafe { tell(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn run() {
    std::panic::set_hook(Box::new(|why| say(&format!("failed: {why}"))));
    let begin = unsafe { now() };
    let mut api = Api::new(Net, None);
    let access = api.sign_in("ann", "horse", "browser").unwrap();
    let signed_in = unsafe { now() };
    let mut library = Shared::default();
    let state = library.0.clone();
    let mut sync = || {
        let mut client = Client {
            library: &mut library,
            api: &mut api,
            reader: &Program::default(),
            key: &access.key,
            program: "1",
        };
        assert_eq!(client.sync().unwrap().problem, None);
    };
    sync();
    {
        let mut state = state.borrow_mut();
        let (&id, note) = state.notes.iter_mut().next().expect("the note is here");
        let (&page, doc) = note.pages.iter_mut().next().unwrap();
        let items = doc["items"].as_array_mut().unwrap();
        items.push(json!({"id": "2", "text": "from the browser"}));
        state.save(id, [page]);
    }
    sync();
    assert!(!state.borrow().has_work());
    let [enter, rest] = [signed_in - begin, unsafe { now() } - signed_in];
    let memory = core::arch::wasm32::memory_size(0) / 16;
    say(&format!(
        "ok: {enter:.0} ms to sign in, {rest:.0} ms for the note, {memory} MB of memory"
    ));
}
