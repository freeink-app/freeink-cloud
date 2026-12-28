//! The page of the administrator.

mod common;

use common::user::{User, json, refused};
use common::{Folder, Server, config};
use freeink_cloud::Cloud;
use freeink_sync::wire::Problem;
use serde_json::{Value, json};
use uuid::Uuid;

fn ask(admin: &Server, path: &str, password: &str, body: &Value) -> (u16, Value) {
    let method = if path == "/state" { "GET" } else { "POST" };
    let (status, answer) = admin.send(method, path, Some(password), json(body));
    (status, serde_json::from_slice(&answer).unwrap())
}

#[test]
fn the_admin_page_needs_its_own_password() {
    let folder = Folder::new();
    let server = Server::of(Cloud::open(config(&folder.0)).unwrap());
    let admin = server.admin();
    let ann = User::new(&server, "ann");
    let token = ann.api.token.clone().unwrap();
    // The page itself is open. It has nothing but questions.
    assert_eq!(admin.send("GET", "/", None, "").0, 200);

    let nothing = json!({});
    assert_eq!(ask(&admin, "/state", "", &nothing).0, 401, "none is set");
    let old = server.cloud.new_admin_password().unwrap();
    let password = server.cloud.new_admin_password().unwrap();
    for path in ["/state", "/invite", "/uninvite", "/quota", "/delete"] {
        for wrong in ["", &token, &old] {
            let ask = json!({"user": "ann", "name": "", "mb": 1});
            let (status, answer) = self::ask(&admin, path, wrong, &ask);
            assert!([401, 429].contains(&status), "{path}: {answer}");
        }
    }
    assert_eq!(ask(&admin, "/state", &password, &nothing).0, 200);

    // Nothing of it is at the address for everybody, and its password opens nothing there.
    for path in ["/", "/state", "/page.js"] {
        assert_eq!(server.send("GET", path, Some(&password), "").0, 404);
    }
    let changes = server.send("GET", "/v1/changes", Some(&password), "");
    assert_eq!(changes.0, 401);

    let guess = |_| ask(&admin, "/state", "guess", &nothing).0 == 429;
    assert!((0..100).any(guess), "one address guesses for ever");
    // That does not keep out who knows it.
    assert_eq!(ask(&admin, "/state", &password, &nothing).0, 200);
}

#[test]
fn the_admin_page_does_what_the_commands_do() {
    let folder = Folder::new();
    let server = Server::new(&folder);
    let admin = server.admin();
    let password = server.cloud.new_admin_password().unwrap();
    let ask = |path, body: Value| {
        let (status, answer) = ask(&admin, path, &password, &body);
        assert_eq!(status, 200, "{path}: {answer}");
        answer
    };
    let mut ann = User::new(&server, "ann");
    User::new(&server, "bob");
    ann.write(Uuid::from_u128(1), Uuid::from_u128(2), "secret");

    let state = ask("/state", json!({}));
    let first = &state["accounts"][0];
    assert_eq!(
        (&first["user"], &first["devices"]),
        (&json!("ann"), &json!(1))
    );
    assert!(first["bytes"].as_u64().unwrap() > 0);
    assert_eq!(state["accounts"][1]["bytes"], 0);
    assert_eq!(state["problems"].as_array().unwrap().len(), 1, "no backup");
    let requests = state["requests"].as_array().unwrap();
    let is_push = |r: &&Value| r[0] == "POST /v1/push" && r[1] == 200 && r[2] == 1;
    assert_eq!(requests.iter().filter(is_push).count(), 1, "{state}");

    let code = ask("/invite", json!({}))["Ok"]
        .as_str()
        .unwrap()
        .to_string();
    let invites = ask("/state", json!({}))["invites"].clone();
    assert!(!invites.to_string().contains(&code));
    let name = &invites[0][0];
    assert_eq!(ask("/uninvite", json!({"name": name}))["Ok"], true);
    assert_eq!(ask("/uninvite", json!({"name": name}))["Ok"], false);

    assert_eq!(ask("/quota", json!({"user": "ann", "mb": 7}))["Ok"], true);
    let no = ask("/quota", json!({"user": "ann", "mb": u32::MAX}));
    let why = no["Err"].as_str().unwrap();
    assert!(why.contains("the disk has"), "{why}");
    assert_eq!(ask("/quota", json!({"user": "eve", "mb": 7}))["Ok"], false);

    assert_eq!(ask("/delete", json!({"user": "ann"}))["Ok"], true);
    assert_eq!(ask("/delete", json!({"user": "ann"}))["Ok"], false);
    let state = ask("/state", json!({}));
    assert_eq!(state["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(state["accounts"][0]["user"], "bob");
    refused(ann.api.changes(0), Problem::SignIn);
}
