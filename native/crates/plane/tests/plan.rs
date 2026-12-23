//! The Buffer planning board (experimental) over the buffer-planning
//! capability, with a fake Buffer plugin.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use relay_plane::client::Client;
use relay_plane::service::PlaneService;
use serde_json::{Value, json};

fn draft(id: &str, tags: Value) -> Value {
    json!({"id": id, "title": format!("Card {id}"), "targetDate": "2026-12-24T12:00:00Z", "createdAt": "2026-12-01T00:00:00Z",
           "tags": tags, "draft": {"text": "Secret plan text", "aiAssisted": false, "hasAssets": false}, "posts": null})
}

/// What the fake Buffer plugin was asked: method and arguments, in order.
type Asked = Arc<Mutex<Vec<(String, Vec<Value>)>>>;

/// A fake Buffer plugin; returns what it was asked, in order.
fn setup() -> (Arc<FakeRelay>, Arc<PlaneService>, Asked) {
    let f = fake();
    workspace(&f);
    let relay = FakeRelay::new(&f.base);
    relay.put_token("tok", "2999-01-01T00:00:00Z");
    relay.config.lock().unwrap().insert("planning".into(), json!({"buffer": true, "bufferOrg": ""}));
    *relay.secret_words.lock().unwrap() = vec!["Secret plan".into(), "Card a1".into()];
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let tags = Arc::new(Mutex::new(vec![json!({"id": "t-todo", "name": "Relay: To do", "color": "#60646c"}), json!({"id": "l1", "name": "launch", "color": "#fff"})]));
    *relay.capability.lock().unwrap() = Some(Box::new(move |cap, method, args| {
        assert_eq!(cap, "buffer-planning");
        log.lock().unwrap().push((method.to_string(), args.to_vec()));
        match method {
            "Connected" => Ok(json!(true)),
            "Organizations" => Ok(json!([{"id": "o1", "name": "Acme"}, {"id": "o2", "name": "Other"}])),
            "ContentItems" => Ok(json!([
                draft("a1", json!([{"id": "l1", "name": "launch"}, {"id": "t-todo", "name": "Relay: To do"}])),
                {"id": "a2", "title": "", "tags": [], "draft": null, "posts": [{"id": "p", "status": "sent", "text": "Out now"}]}
            ])),
            "Tags" => Ok(json!(*tags.lock().unwrap())),
            "CreateTag" => {
                let t = json!({"id": "t-new", "name": args[1], "color": args[2]});
                tags.lock().unwrap().push(t.clone());
                Ok(t)
            }
            "CreateContentItem" => Ok(draft("n1", json!([]))),
            "EditContentItem" | "SetContentItemTags" => Ok(Value::Null),
            m => Err(format!("unexpected {m}")),
        }
    }));
    let svc = PlaneService::new(Arc::new(Client::new(relay.clone())), relay.clone());
    (relay, svc, asked)
}

fn methods(asked: &Asked) -> Vec<String> {
    asked.lock().unwrap().iter().map(|(m, _)| m.clone()).filter(|m| m != "Connected").collect()
}

#[test]
fn the_board_shows_beside_plane() {
    let (relay, svc, _asked) = setup();
    let snap = svc.handle("SyncNow", &[]).unwrap();
    assert_eq!(snap["bufferPlan"], true);
    assert_eq!(snap["bufferPlanError"], "");
    let board = snap["projects"].as_array().unwrap().iter().find(|p| p["id"] == "buffer-plan").unwrap();
    assert_eq!(board["name"], "Acme plan");
    assert_eq!(board["source"], "buffer");
    assert_eq!(board["labels"], json!([{"id": "l1", "name": "launch", "color": "#fff"}]));
    assert_eq!(board["items"][0]["stateId"], "buffer:todo");
    assert_eq!(board["items"][0]["labelIds"], json!(["l1"]));
    assert_eq!(board["items"][0]["targetDate"], "2026-12-24");
    assert_eq!(board["items"][1]["stateId"], "buffer:published");
    assert_eq!(board["items"][1]["name"], "Out now");
    let d = svc.handle("Detail", &[json!("buffer-plan"), json!("a1")]).unwrap();
    assert_eq!(d["descriptionHtml"], "<p>Secret plan text</p>");
    assert!(svc.handle("SetTask", &[json!("buffer-plan"), json!("a1"), json!(0), json!(true)]).is_err());
    assert!(svc.handle("Comment", &[json!("buffer-plan"), json!("a1"), json!("x")]).is_err());
    // Never in the display cache: it's Plane's.
    let cached: Vec<u8> = relay.stored.lock().unwrap().iter().filter(|(k, _)| *k != "cache/meta").flat_map(|(_, v)| v.clone()).collect();
    assert!(!String::from_utf8_lossy(&cached).contains("Secret plan"));
}

#[test]
fn moving_a_card_retags_it() {
    let (_relay, svc, asked) = setup();
    svc.handle("SyncNow", &[]).unwrap();
    asked.lock().unwrap().clear();
    svc.handle("Update", &[json!("buffer-plan"), json!("a1"), json!({"stateId": "buffer:ready", "targetDate": ""})]).unwrap();
    let calls = asked.lock().unwrap().clone();
    let m: Vec<&str> = calls.iter().map(|(m, _)| m.as_str()).filter(|m| *m != "Connected").collect();
    assert_eq!(&m[..3], ["EditContentItem", "CreateTag", "SetContentItemTags"]);
    let get = |name: &str| calls.iter().find(|(m, _)| m == name).unwrap().1.clone();
    assert_eq!(get("EditContentItem")[0], json!({"id": "a1", "targetDate": ""}));
    assert_eq!(get("CreateTag")[1], "Relay: Ready");
    assert_eq!(get("SetContentItemTags")[1], json!(["l1", "t-new"]), "labels kept, the column tag replaced");
    assert!(methods(&asked).ends_with(&["Organizations".to_string(), "ContentItems".into(), "Tags".into()]), "reloaded after");

    let err = svc.handle("Update", &[json!("buffer-plan"), json!("a1"), json!({"stateId": "buffer:scheduled"})]).unwrap_err();
    assert!(err.starts_with("Scheduled and Published follow"), "{err}");
    let err = svc.handle("Update", &[json!("buffer-plan"), json!("a1"), json!({"priority": "high"})]).unwrap_err();
    assert_eq!(err, "Buffer cards don't have priorities");
}

#[test]
fn new_cards_start_in_a_column() {
    let (_relay, svc, asked) = setup();
    svc.handle("SyncNow", &[]).unwrap();
    asked.lock().unwrap().clear();
    let it = svc.handle("Create", &[json!({"projectId": "buffer-plan", "name": "Plan", "stateId": "buffer:todo", "descriptionHtml": "<p>A &amp; B</p>"})]).unwrap();
    assert_eq!(it["id"], "n1");
    let calls = asked.lock().unwrap().clone();
    let new = &calls.iter().find(|(m, _)| m == "CreateContentItem").unwrap().1[0];
    assert_eq!(new, &json!({"organizationId": "o1", "title": "Plan", "text": "A & B", "tagIds": ["t-todo"]}));
    let err = svc.handle("Create", &[json!({"projectId": "buffer-plan", "name": "x", "stateId": "buffer:published"})]).unwrap_err();
    assert_eq!(err, "new Buffer cards start in Idea, Todo, In Progress or Ready");
}

#[test]
fn off_or_signed_out_means_no_board() {
    let (relay, svc, _asked) = setup();
    svc.handle("SetBufferPlanning", &[json!(false), json!("")]).unwrap();
    assert_eq!(svc.handle("BufferPlanning", &[]).unwrap(), json!({"enabled": false, "orgId": ""}));
    let snap = svc.handle("Snapshot", &[]).unwrap();
    assert_eq!(snap["bufferPlan"], false);
    let err = svc.handle("Create", &[json!({"projectId": "buffer-plan", "name": "x"})]).unwrap_err();
    assert_eq!(err, "planning in Buffer is off; turn it on in Settings → Publishing");
    // An organization that's gone is an error on the board, not a crash.
    let r = svc.handle("SetBufferPlanning", &[json!(true), json!("o9")]).unwrap();
    assert_eq!(r, json!({"enabled": true, "orgId": "o9"}));
    let snap = relay.last_snapshot();
    assert!(snap["bufferPlanError"].as_str().unwrap().contains("isn't on this account any more"));
    // No Buffer plugin to ask: no board.
    *relay.capability.lock().unwrap() = None;
    let snap = svc.handle("Snapshot", &[]).unwrap();
    assert_eq!(snap["bufferPlan"], false);
}
