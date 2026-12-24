//! PlaneService against a fake Plane and a fake Relay.

mod common;

use std::sync::Arc;

use common::*;
use relay_plane::client::{Client, ERR_STALE};
use relay_plane::locks::ERR_LOCKED;
use relay_plane::service::PlaneService;
use serde_json::{Value, json};

fn setup() -> (Fake, Arc<FakeRelay>, Arc<PlaneService>) {
    let f = fake();
    workspace(&f);
    let relay = FakeRelay::new(&f.base);
    relay.put_token("tok", "2999-01-01T00:00:00Z");
    *relay.secret_words.lock().unwrap() = vec!["Salary".into(), "Landing page".into(), "done?".into(), "tok".into()];
    let svc = PlaneService::new(Arc::new(Client::new(relay.clone())), relay.clone());
    (f, relay, svc)
}

fn call(svc: &Arc<PlaneService>, method: &str, args: Vec<Value>) -> Result<Value, String> {
    svc.handle(method, &args)
}

fn names(snap: &Value, project: usize) -> Vec<String> {
    snap["projects"][project]["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap().to_string()).collect()
}

#[test]
fn sync_builds_the_snapshot() {
    let (f, relay, svc) = setup();
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["connected"], true);
    assert_eq!(snap["workspace"], "acme");
    assert_eq!(snap["error"], "");
    assert_eq!(snap["cached"], false);
    assert_eq!(snap["me"]["name"], "Ash");
    assert_ne!(snap["syncedAt"], "0001-01-01T00:00:00Z");
    let projects: Vec<&str> = snap["projects"].as_array().unwrap().iter().map(|p| p["identifier"].as_str().unwrap()).collect();
    assert_eq!(projects, ["ENG", "WEB"], "archived projects are left out");
    let web = &snap["projects"][1];
    let states: Vec<&str> = web["states"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(states, ["Todo", "Needs Review", "Done"], "by sequence");
    assert_eq!(names(&snap, 1), ["Landing page", "Launch post"], "archived items are left out");
    let w1 = &web["items"][0];
    assert_eq!(w1["key"], "WEB-7");
    assert_eq!(w1["stateId"], "p2-review");
    assert_eq!(w1["agent"], true, "the agent label");
    assert_eq!(w1["commentCount"], 2);
    assert_eq!(w1["lastCommentAt"], "2026-12-02T00:00:00Z");
    assert_eq!(w1["lastCommentByAgent"], true);
    assert_eq!(w1["cycleIds"], json!(["c1"]));
    assert_eq!(w1["createdBy"], "Ash");
    let w2 = &web["items"][1];
    assert_eq!(w2["moduleIds"], json!(["m1"]));
    assert_eq!(w2["priority"], "none");
    assert_eq!(w2["commentCount"], -1);
    assert_eq!(w2["completedAt"], "2026-12-10T09:00:00Z");
    assert_eq!(web["cycles"].as_array().unwrap().len(), 1, "past cycles are left out");
    assert_eq!(relay.last_snapshot(), snap);
    assert!(f.seen().iter().all(|s| s.auth == "Bearer tok"));
    // Thread summaries are kept until the item changes.
    f.clear();
    call(&svc, "SyncNow", vec![]).unwrap();
    assert!(!f.api_calls().iter().any(|c| c.contains("/comments/")), "{:?}", f.api_calls());
}

const MODULES: &str = "GET /api/v1/workspaces/acme/projects/p2/modules/";
const MODULE_ITEMS: &str = "GET /api/v1/workspaces/acme/projects/p2/modules/m1/module-issues/";

#[test]
fn a_module_failure_never_unlocks_a_locked_module() {
    for key in [MODULES, MODULE_ITEMS] {
        // With nothing good to keep, nothing of the project is shown.
        let (f, relay, svc) = setup();
        relay.set_lockable(&["module:m1"]);
        f.route_status(key, 502, json!({"error": "bad gateway"}));
        let snap = call(&svc, "SyncNow", vec![]).unwrap();
        assert_eq!(snap["projects"], json!([]), "{key}");
        assert!(snap["error"].as_str().unwrap().contains("502"), "{key}: {}", snap["error"]);

        // With a good board, it stays, still redacted.
        let (f, relay, svc) = setup();
        relay.set_lockable(&["module:m1"]);
        call(&svc, "SyncNow", vec![]).unwrap();
        f.route_status(key, 502, json!({"error": "bad gateway"}));
        let snap = serde_json::to_value(svc.sync(true)).unwrap();
        assert_ne!(snap["error"], "", "{key}");
        assert_eq!(names(&snap, 1), ["Landing page"], "{key}");
    }
}

#[test]
fn an_item_added_to_a_locked_module_is_never_shown() {
    let (f, relay, svc) = setup();
    relay.set_lockable(&["module:m1"]);
    let before = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(names(&before, 1), ["Landing page"]);

    // Landing page (w1) joins the locked module after that sync.
    f.route(MODULE_ITEMS, json!([{"issue": "w1"}, {"issue": "w2"}]));
    f.route("GET /api/v1/workspaces/acme/projects/p2/work-items/w1/", json!({"id": "w1", "name": "Landing page"}));
    assert_eq!(call(&svc, "Detail", vec![json!("p2"), json!("w1")]), Err(ERR_LOCKED.to_string()));

    let after = call(&svc, "SyncNow", vec![]).unwrap();
    assert!(names(&after, 1).is_empty(), "{:?}", names(&after, 1));
    assert_eq!(after["projects"][1]["hiddenItems"], 2);
}

#[test]
fn items_are_listed_before_module_membership() {
    let (f, relay, svc) = setup();
    relay.set_lockable(&["module:m1"]);
    call(&svc, "SyncNow", vec![]).unwrap();
    f.clear();
    call(&svc, "SyncNow", vec![]).unwrap();
    let calls = f.api_calls();
    let at = |end: &str| calls.iter().position(|c| c.ends_with(end)).unwrap_or_else(|| panic!("no {end}: {calls:?}"));
    assert!(at("/p2/work-items/") < at("/p2/modules/m1/module-issues/"), "{calls:?}");
}

#[test]
fn without_module_locks_a_module_failure_is_not_kept() {
    let (f, _relay, svc) = setup();
    f.once(MODULE_ITEMS, 502, json!({"error": "bad gateway"}));
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["error"], "");
    assert_eq!(snap["projects"][1]["modules"], json!([]), "not offered while its items are unknown");
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["projects"][1]["items"][1]["moduleIds"], json!(["m1"]));
}

#[test]
fn modules_turned_off_read_as_none() {
    let (f, relay, svc) = setup();
    relay.set_lockable(&["module:m1"]);
    f.route_status(MODULES, 400, json!({"error": "Modules are not enabled for this project"}));
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["error"], "");
    assert_eq!(snap["projects"][1]["modules"], json!([]));
}

#[test]
fn signed_out_is_an_empty_snapshot() {
    let (f, relay, svc) = setup();
    relay.secrets.lock().unwrap().remove("plane-oauth");
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["connected"], false);
    assert_eq!(snap["projects"], json!([]));
    assert!(f.seen().is_empty());
}

#[test]
fn a_failed_sync_keeps_the_last_good_board() {
    let (f, _relay, svc) = setup();
    call(&svc, "SyncNow", vec![]).unwrap();
    f.once("GET /api/v1/workspaces/acme/projects/", 500, json!({"detail": "boom"}));
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert!(snap["error"].as_str().unwrap().starts_with("plane: 500"), "{}", snap["error"]);
    assert_eq!(snap["projects"].as_array().unwrap().len(), 2);
}

#[test]
fn a_failed_sync_says_neither_a_private_name_nor_plane_s_reply() {
    for (lockable, want) in [(vec!["project:ENG"], "plane: 500"), (vec![], "ENG: plane: 500")] {
        let (f, relay, svc) = setup();
        relay.set_lockable(&lockable);
        f.once("GET /api/v1/workspaces/acme/projects/p1/work-items/", 500, json!({"detail": "Salary bands exploded"}));
        let snap = call(&svc, "SyncNow", vec![]).unwrap();
        assert_eq!(snap["error"], want);
        let logs = relay.logs.lock().unwrap().join("\n");
        assert!(logs.contains(want) && !logs.contains("Salary"), "{logs}");
    }
}

#[test]
fn locked_projects_never_reach_the_ui() {
    let (f, relay, svc) = setup();
    relay.set_lockable(&["project:ENG", "module:m1"]);
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    let eng = &snap["projects"][0];
    assert_eq!((eng["private"].as_bool(), eng["locked"].as_bool()), (Some(true), Some(true)));
    assert_eq!(eng["items"], json!([]));
    assert_eq!(names(&snap, 1), ["Landing page"], "the locked module's item is held back");
    assert_eq!(snap["projects"][1]["hiddenItems"], 1);
    assert!(!snap.to_string().contains("Salary"));

    // Refused without asking Plane.
    f.clear();
    for (m, args) in [
        ("Detail", vec![json!("p1"), json!("e1")]),
        ("Update", vec![json!("p1"), json!("e1"), json!({"name": "x"})]),
        ("SetTask", vec![json!("p1"), json!("e1"), json!(0), json!(true)]),
        ("Comment", vec![json!("p1"), json!("e1"), json!("<p>x</p>")]),
        ("Create", vec![json!({"projectId": "p1", "name": "x"})]),
        ("Detail", vec![json!("p2"), json!("w2")]),
    ] {
        assert_eq!(call(&svc, m, args).unwrap_err(), ERR_LOCKED, "{m}");
    }
    assert!(f.seen().is_empty());

    // Unlocking shows it, named for the OS prompt.
    call(&svc, "Unlock", vec![json!("project:ENG")]).unwrap();
    assert_eq!(*relay.unlocks.lock().unwrap(), [("project:ENG".to_string(), "Engineering".to_string())]);
    let snap = relay.last_snapshot();
    assert_eq!(names(&snap, 0), ["Salary bands"]);
    assert_eq!(snap["projects"][0]["private"], true);
    f.route("GET /api/v1/workspaces/acme/projects/p1/work-items/e1/", json!({"id": "e1", "name": "Salary bands", "sequence_id": 1, "description_html": "<p>x</p>"}));
    f.route("GET /api/v1/workspaces/acme/projects/p1/work-items/e1/comments/", json!([]));
    f.route("GET /api/v1/workspaces/acme/projects/p1/work-items/e1/activities/", json!([]));
    let d = call(&svc, "Detail", vec![json!("p1"), json!("e1")]).unwrap();
    assert_eq!(d["key"], "ENG-1");
    assert_eq!(d["descriptionHtml"], "<p>x</p>");

    // The unlock expires: the watch sends the board without it.
    relay.locks.lock().unwrap().as_mut().unwrap().unlocked.insert("project:ENG".into(), now_ms() - 1);
    let before = relay.event_names().len();
    svc.watch_locks();
    assert_eq!(relay.event_names().len(), before + 1);
    assert_eq!(relay.last_snapshot()["projects"][0]["items"], json!([]));
    svc.watch_locks();
    assert_eq!(relay.event_names().len(), before + 1, "only once per change");

    // Lock relocks at once.
    call(&svc, "Unlock", vec![json!("project:ENG")]).unwrap();
    call(&svc, "Lock", vec![json!("")]).unwrap();
    assert_eq!(relay.last_snapshot()["projects"][0]["items"], json!([]));
}

#[test]
fn without_relay_s_locks_everything_is_locked() {
    let (_f, relay, svc) = setup();
    call(&svc, "SyncNow", vec![]).unwrap();
    *relay.locks.lock().unwrap() = None;
    let snap = call(&svc, "Snapshot", vec![]).unwrap();
    assert!(snap["projects"].as_array().unwrap().iter().all(|p| p["locked"] == true && p["items"] == json!([])));
    assert!(call(&svc, "Detail", vec![json!("p2"), json!("w1")]).is_err());
    assert_eq!(call(&svc, "UnlockMethod", vec![]).unwrap()["available"], false);
}

#[test]
fn unlock_method_and_lockable_keys() {
    let (_f, relay, svc) = setup();
    assert_eq!(call(&svc, "UnlockMethod", vec![]).unwrap(), json!({"available": true, "biometry": "touchid", "label": "Unlock with Touch ID"}));
    // Not lockable: nothing to do.
    call(&svc, "Unlock", vec![json!("project:WEB")]).unwrap();
    assert!(relay.unlocks.lock().unwrap().is_empty());
    call(&svc, "SetLockable", vec![json!("project:WEB"), json!(true)]).unwrap();
    assert!(relay.locks.lock().unwrap().as_ref().unwrap().lockable.contains(&"project:WEB".to_string()));
    assert!(call(&svc, "SetLockable", vec![json!("plugin/x"), json!(true)]).unwrap_err().starts_with("not a lockable key"));
}

#[test]
fn writes_go_to_plane() {
    let (f, _relay, svc) = setup();
    call(&svc, "SyncNow", vec![]).unwrap();
    let ws = "/api/v1/workspaces/acme/projects/p2/work-items";
    f.route(&format!("PATCH {ws}/w1/"), json!({}));
    f.route(&format!("POST {ws}/"), json!({"id": "w9", "name": "New", "sequence_id": 10, "state": "p2-todo"}));
    f.route(&format!("POST {ws}/w1/comments/"), json!({}));
    f.clear();
    call(&svc, "Update", vec![json!("p2"), json!("w1"), json!({"stateId": "p2-done", "targetDate": "", "labelIds": []})]).unwrap();
    let it = call(&svc, "Create", vec![json!({"projectId": "p2", "name": "New", "stateId": "p2-todo", "descriptionHtml": "<p>d</p>"})]).unwrap();
    assert_eq!((it["key"].as_str(), it["projectId"].as_str()), (Some("WEB-10"), Some("p2")));
    call(&svc, "Comment", vec![json!("p2"), json!("w1"), json!("<p>ok</p>")]).unwrap();
    let seen = f.seen();
    assert_eq!(seen[0].json(), json!({"state": "p2-done", "target_date": null, "labels": []}));
    assert_eq!(seen[1].json(), json!({"name": "New", "state": "p2-todo", "description_html": "<p>d</p>"}));
    assert_eq!(seen[2].json(), json!({"comment_html": "<p>ok</p>"}));
    assert_eq!(f.api_calls(), [format!("PATCH {ws}/w1/"), format!("POST {ws}/"), format!("POST {ws}/w1/comments/")]);
}

#[test]
fn set_task_flips_only_that_item() {
    let (f, _relay, svc) = setup();
    call(&svc, "SyncNow", vec![]).unwrap();
    let html = r#"<p>@<span data-mention="u1">Ash</span></p><ul data-type="taskList"><li data-checked="false" data-type="taskItem"><p>a</p></li><li data-checked="false" data-type="taskItem"><p>b</p></li></ul>"#;
    let item = "/api/v1/workspaces/acme/projects/p2/work-items/w1/";
    f.route(&format!("GET {item}"), json!({"id": "w1", "description_html": html}));
    f.route(&format!("PATCH {item}"), json!({}));
    f.clear();
    call(&svc, "SetTask", vec![json!("p2"), json!("w1"), json!(1), json!(true)]).unwrap();
    let seen = f.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "GET", "re-read from Plane first");
    let want = html.replacen(
        r#"<li data-checked="false" data-type="taskItem"><p>b"#,
        r#"<li data-checked="true" data-type="taskItem"><p>b"#,
        1,
    );
    assert_eq!(seen[1].json(), json!({"description_html": want}));
    let err = call(&svc, "SetTask", vec![json!("p2"), json!("w1"), json!(5), json!(true)]).unwrap_err();
    assert!(err.contains("isn't in the description"), "{err}");
}

#[test]
fn the_cache_shows_at_launch_and_refuses_writes() {
    let (f, relay, svc) = setup();
    call(&svc, "SyncNow", vec![]).unwrap();
    assert!(relay.stored.lock().unwrap().contains_key("cache/meta"));
    drop(svc);

    // The next launch, before its first sync.
    let svc = PlaneService::new(Arc::new(Client::new(relay.clone())), relay.clone());
    assert!(svc.client.load_cached());
    let snap = call(&svc, "Snapshot", vec![]).unwrap();
    assert_eq!(snap["cached"], true);
    assert_eq!(names(&snap, 1), ["Landing page", "Launch post"]);
    f.clear();
    assert_eq!(call(&svc, "Update", vec![json!("p2"), json!("w1"), json!({"name": "x"})]).unwrap_err(), ERR_STALE);
    assert_eq!(call(&svc, "Comment", vec![json!("p2"), json!("w1"), json!("x")]).unwrap_err(), ERR_STALE);
    assert_eq!(call(&svc, "Create", vec![json!({"projectId": "p2", "name": "x"})]).unwrap_err(), ERR_STALE);
    assert_eq!(call(&svc, "SetTask", vec![json!("p2"), json!("w1"), json!(0), json!(true)]).unwrap_err(), ERR_STALE);
    assert!(f.seen().is_empty());
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["cached"], false);

    // Another workspace's cache isn't shown.
    relay.put_token("tok", "2999-01-01T00:00:00Z");
    let mut t = relay.token();
    t["workspace"] = json!("other");
    relay.secrets.lock().unwrap().insert("plane-oauth".into(), t.to_string());
    let svc = PlaneService::new(Arc::new(Client::new(relay.clone())), relay.clone());
    assert!(!svc.client.load_cached());

    // Signing out drops it.
    call(&svc, "Disconnect", vec![]).unwrap();
    assert!(relay.stored.lock().unwrap().is_empty());
    assert!(!relay.secrets.lock().unwrap().contains_key("plane-oauth"));
    assert_eq!(relay.last_snapshot()["connected"], false);
}

#[test]
fn a_large_cache_is_kept_in_parts() {
    let (f, relay, svc) = setup();
    let items: Vec<Value> = (0..2500).map(|i| json!({"id": format!("big{i}"), "name": "x".repeat(400), "sequence_id": i, "state": "p1-todo"})).collect();
    f.route("GET /api/v1/workspaces/acme/projects/p1/work-items/", Value::Array(items));
    call(&svc, "SyncNow", vec![]).unwrap();
    let parts = relay.stored.lock().unwrap().keys().filter(|k| k.starts_with("cache/") && *k != "cache/meta").count();
    assert!(parts >= 2, "{parts} parts");
    let svc = PlaneService::new(Arc::new(Client::new(relay.clone())), relay.clone());
    assert!(svc.client.load_cached());
    assert_eq!(svc.client.last().projects[0].items.len(), 2500);
    // A smaller board later leaves no stale parts behind.
    f.route("GET /api/v1/workspaces/acme/projects/p1/work-items/", json!([]));
    call(&svc, "SyncNow", vec![]).unwrap();
    let keys: Vec<String> = relay.stored.lock().unwrap().keys().cloned().collect();
    assert_eq!(keys.len(), 2, "{keys:?}");
}

#[test]
fn project_settings() {
    let (_f, relay, svc) = setup();
    call(&svc, "SyncNow", vec![]).unwrap();
    call(&svc, "SetProjectOrder", vec![json!(["WEB", "ENG"])]).unwrap();
    call(&svc, "SetProjectColor", vec![json!("WEB"), json!("rose")]).unwrap();
    call(&svc, "SetCaptureProject", vec![json!("ENG")]).unwrap();
    assert!(call(&svc, "SetProjectColor", vec![json!("WEB"), json!("neon")]).is_err());
    let snap = relay.last_snapshot();
    assert_eq!(snap["projects"][0]["identifier"], "WEB");
    assert_eq!(snap["projects"][0]["color"], "rose");
    assert_eq!(snap["captureProject"], "p1");
    call(&svc, "SetProjectColor", vec![json!("web"), json!("")]).unwrap();
    assert_eq!(relay.config.lock().unwrap()["projects"]["colors"], json!({}));
}

#[test]
fn rate_limits_wait_and_retry() {
    let (f, _relay, svc) = setup();
    f.state.lock().unwrap().once.push(("GET /api/v1/workspaces/acme/projects/".into(), 429, json!({}), Some("0".into())));
    let snap = call(&svc, "SyncNow", vec![]).unwrap();
    assert_eq!(snap["error"], "");
    assert_eq!(snap["projects"].as_array().unwrap().len(), 2);
}
