//! `freeink-sync` in a real browser. Needs the target wasm32-unknown-unknown and Chrome:
//!
//! CHROME=google-chrome cargo test --test browser -- --ignored --nocapture

mod common;

use axum::Router;
use axum::http::header::CONTENT_TYPE;
use axum::routing::{get, post};
use common::library::{Note, Program, Shared};
use common::{Folder, Server};
use freeink_sync::client::Client;
use freeink_sync::wire::MANIFEST;
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::channel;
use std::time::Duration;
use uuid::Uuid;

#[test]
#[ignore = "needs a browser"]
fn a_browser_changes_a_note() {
    let folder = Folder::new();
    let built = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let mut build = Command::new(env!("CARGO"));
    build.args(["build", "--release", "--package", "browser-test"]);
    build.args(["--target", "wasm32-unknown-unknown", "--target-dir"]);
    build.arg(built);
    build.env("RUSTFLAGS", "--cfg getrandom_backend=\"custom\"");
    assert!(build.status().unwrap().success());
    let wasm = built.join("wasm32-unknown-unknown/release/browser_test.wasm");
    let wasm = std::fs::read(wasm).unwrap();
    println!("{} KB of WebAssembly", wasm.len() / 1024);

    let server = Server::new(&folder);
    let mut api = server.api();
    let (access, _) = api.register("ann", "horse", None, "laptop").unwrap();
    let mut library = Shared::default();
    let [note, page] = [1, 2].map(Uuid::from_u128);
    let new = Note {
        manifest: json!({"title": "Ink", "created": 0, "word": null, "pages": [page]}),
        pages: [(page, json!({"items": [{"id": "1", "text": "from here"}]}))].into(),
        ..Note::default()
    };
    library.0.borrow_mut().notes.insert(note, new);
    library.0.borrow_mut().save(note, [page, MANIFEST]);
    let mut sync = |library: &mut Shared| {
        let mut client = Client {
            library,
            api: &mut api,
            reader: &Program::default(),
            key: &access.key,
            program: "1",
        };
        assert_eq!(client.sync().unwrap().problem, None);
    };
    sync(&mut library);

    let (tell, told) = channel();
    let file = |kind: &'static str, body: Vec<u8>| {
        get(move || async move { ([(CONTENT_TYPE, kind)], body) })
    };
    let page_of_test = include_bytes!("browser/page.html").to_vec();
    let worker = include_bytes!("browser/worker.js").to_vec();
    let web = Router::new()
        .route("/test", file("text/html", page_of_test))
        .route("/worker.js", file("text/javascript", worker))
        .route("/client.wasm", file("application/wasm", wasm))
        .route(
            "/done",
            post(move |text: String| async move { drop(tell.send(text)) }),
        );
    let address = server.listen(web);
    let mut browser = Command::new(std::env::var("CHROME").expect("CHROME is a program"));
    browser.args(["--headless=new", "--no-sandbox", "--no-first-run"]);
    browser.arg(format!(
        "--user-data-dir={}",
        folder.0.join("chrome").display()
    ));
    let mut browser = browser
        .arg(format!("http://{address}/test"))
        .spawn()
        .unwrap();
    let text = told.recv_timeout(Duration::from_secs(60));
    let _ = browser.kill();
    let _ = browser.wait();
    let text = text.expect("the browser answers");
    println!("{text}");
    assert!(text.starts_with("ok"), "{text}");

    sync(&mut library);
    let state = library.0.borrow();
    let items = &state.notes[&note].pages[&page]["items"];
    assert_eq!(items[0]["text"], "from here");
    assert_eq!(items[1]["text"], "from the browser");
}
