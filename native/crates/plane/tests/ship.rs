//! ShipLogService against a fake Plane, a fake Relay and a real git
//! repository in a temp dir.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use common::*;
use relay_plane::client::Client;
use relay_plane::host::Host;
use relay_plane::service::PlaneService;
use relay_plane::ship::{ARTICLE_FORMAT, ShipLogService};
use serde_json::{Value, json};

struct Setup {
    f: Fake,
    relay: Arc<FakeRelay>,
    ship: ShipLogService,
    /// What CreateDraft was given.
    created: Arc<Mutex<Vec<Value>>>,
}

fn setup() -> Setup {
    let f = fake();
    workspace(&f);
    // A finished ENG item, which is lockable in these tests.
    f.route("GET /api/v1/workspaces/acme/projects/p1/work-items/", json!([
        {"id": "e1", "name": "Salary bands", "sequence_id": 1, "state": "p1-done", "completed_at": "2026-12-05T00:00:00Z"}
    ]));
    let relay = FakeRelay::new(&f.base);
    relay.put_token("tok", "2999-01-01T00:00:00Z");
    relay.set_lockable(&["project:ENG"]);
    relay.config.lock().unwrap().insert("prompts".into(), json!({"ship-article": "Write it up.", "ship-social": "Post in {limit}."}));
    *relay.secret_words.lock().unwrap() =
        vec!["Salary".into(), "Launch post".into(), "Add offline cache".into(), "tok".into(), "Write it up".into()];
    let created: Arc<Mutex<Vec<Value>>> = Arc::default();
    let c = created.clone();
    *relay.capability.lock().unwrap() = Some(Box::new(move |cap, method, args| {
        assert_eq!(cap, "articles");
        match method {
            "CreateDraft" => {
                c.lock().unwrap().push(args[0].clone());
                Ok(json!({"id": "20261217-aa", "title": args[0]["title"]}))
            }
            "List" => Ok(json!({"posts": [{"id": "x", "planeItems": [{"projectId": "p2", "itemId": "w9"}]}]})),
            m => Err(format!("unexpected {m}")),
        }
    }));
    let plane = PlaneService::new(Arc::new(Client::new(relay.clone())), relay.clone());
    plane.sync(false);
    let ship = ShipLogService::new(plane, relay.clone());
    Setup { f, relay, ship, created }
}

fn git(dir: &Path, args: &[&str], date: &str) {
    let ok = Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .unwrap();
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
}

fn repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("relay-ship-{}-{}", std::process::id(), jiff::Timestamp::now().as_nanosecond()));
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"], "2026-12-01T00:00:00Z");
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "Add offline cache"], "2026-12-04T10:00:00Z");
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "Fix search"], "2026-12-06T10:00:00Z");
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "Too late"], "2027-01-06T10:00:00Z");
    dir
}

fn query(repo: &Path) -> Value {
    json!({"since": "2026-12-01T00:00:00Z", "until": "2026-12-31T00:00:00Z", "projectIds": [], "repo": repo})
}

#[test]
fn material_leaves_out_lockable_projects_and_modules() {
    let s = setup();
    let dir = repo();
    let m = s.ship.handle("Material", &[query(&dir)]).unwrap();
    let ids: Vec<&str> = m["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["w2"]);
    assert_eq!(m["items"][0]["key"], "WEB-8");
    assert_eq!(m["items"][0]["projectName"], "Web");
    assert_eq!(m["skipped"], 1);
    let subjects: Vec<&str> = m["commits"].as_array().unwrap().iter().map(|c| c["subject"].as_str().unwrap()).collect();
    assert_eq!(subjects, ["Add offline cache", "Fix search"], "oldest first, in the window");
    assert_eq!(m["commits"][0]["date"], "2026-12-04");
    assert_eq!(m["repoError"], "");
    let projects = s.ship.handle("Projects", &[]).unwrap();
    assert_eq!(projects, json!([{"id": "p2", "name": "Web", "source": ""}]));

    // A lockable module's items go too, unlocked or not.
    s.relay.set_lockable(&["project:ENG", "module:m1"]);
    s.relay.unlock("module:m1", "").unwrap();
    let m = s.ship.handle("Material", &[query(&dir)]).unwrap();
    assert_eq!(m["items"], json!([]));

    // A folder outside git: the items still load.
    let plain = std::env::temp_dir();
    let m = s.ship.handle("Material", &[query(&plain)]).unwrap();
    assert_eq!(m["repoError"], "that folder isn't in a git repository");
    let m = s.ship.handle("Material", &[query(Path::new("/nope/nowhere"))]).unwrap();
    assert_eq!(m["repoError"], "that folder doesn't exist");
    let bad = json!({"since": "2026-12-31T00:00:00Z", "until": "2026-12-01T00:00:00Z"});
    assert_eq!(s.ship.handle("Material", &[bad]).unwrap_err(), "pick a start date before the end date");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn draft_sends_only_what_was_kept_and_saves_a_linked_post() {
    let s = setup();
    let dir = repo();
    let m = s.ship.handle("Material", &[query(&dir)]).unwrap();
    let first = m["commits"][0]["hash"].clone();
    *s.relay.ai_reply.lock().unwrap() = "# Offline sync\nTags: Rust, devlog, sqlite\n\nI made it work offline.".into();
    // e1 is in a lockable project: asking for it by ID doesn't bring it in.
    let d = json!({"query": query(&dir), "itemIds": ["w2", "e1"], "commits": [first], "notes": "Next: sync"});
    let post = s.ship.handle("Draft", &[d]).unwrap();
    assert_eq!(post["id"], "20261217-aa");

    let (prompt, keys) = s.relay.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("- Launch post (Web, done 2026-12-10)"), "{prompt}");
    assert!(prompt.contains("- 2026-12-04 Add offline cache") && !prompt.contains("Fix search"));
    assert!(prompt.contains("<author_notes>\nNext: sync\n</author_notes>"));
    assert!(!prompt.contains("Salary"));
    assert_eq!(keys, ["project:WEB", "module:m1"], "the privacy gate sees the item's project and modules");
    assert_eq!(s.relay.systems.lock().unwrap()[0], format!("Write it up.\n\n{ARTICLE_FORMAT}"));

    let created = s.created.lock().unwrap()[0].clone();
    assert_eq!(created["title"], "Offline sync");
    assert_eq!(created["tags"], json!(["rust", "sqlite"]));
    assert_eq!(created["ai"], "assisted");
    assert_eq!(created["body"], "I made it work offline.\n");
    assert_eq!(created["planeItems"], json!([{"projectId": "p2", "itemId": "w2"}]));
    assert!(s.relay.logs.lock().unwrap().iter().any(|l| l == "info ship drafted: 1 items, 1 commits"));

    // Nothing kept.
    let empty = json!({"query": query(&dir), "itemIds": ["e1"], "commits": [], "notes": " "});
    assert_eq!(s.ship.handle("Draft", &[empty]).unwrap_err(), "keep at least one item or commit, or add notes");
    assert_eq!(s.relay.prompts.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn draft_social_fits_the_limit() {
    let s = setup();
    *s.relay.ai_reply.lock().unwrap() = "  Shipped offline sync.  ".into();
    let d = json!({"query": query(Path::new("")), "itemIds": ["w2"], "commits": [], "notes": ""});
    assert_eq!(s.ship.handle("DraftSocial", &[d, json!(300)]).unwrap(), "Shipped offline sync.");
    assert_eq!(s.relay.systems.lock().unwrap()[0], "Post in 255.");
    let (user, keys) = s.relay.prompts.lock().unwrap()[0].clone();
    assert!(user.starts_with("The notes are below.") && user.contains("Launch post"));
    assert_eq!(keys, ["project:WEB", "module:m1"]);
    assert!(s.created.lock().unwrap().is_empty(), "nothing is saved");
}

#[test]
fn without_prompts_nothing_is_sent() {
    let s = setup();
    s.relay.config.lock().unwrap().remove("prompts");
    let d = json!({"query": query(Path::new("")), "itemIds": ["w2"], "commits": [], "notes": ""});
    assert!(s.ship.handle("Draft", &[d]).is_err());
    assert!(s.relay.prompts.lock().unwrap().is_empty());
}

#[test]
fn recent_repo_round_trips() {
    let s = setup();
    assert_eq!(s.ship.handle("RecentRepo", &[]).unwrap(), "");
    s.ship.handle("SetRecentRepo", &[json!("/home/me/code/relay/")]).unwrap();
    assert_eq!(s.relay.config.lock().unwrap()["shiplog"]["repo"], "/home/me/code/relay");
    assert_eq!(s.ship.handle("RecentRepo", &[]).unwrap(), "/home/me/code/relay");
    assert!(s.ship.handle("ChooseRepo", &[]).is_err(), "the app's dialog picks it");
}

#[test]
fn ready_to_write_lists_fresh_unlinked_work() {
    let s = setup();
    let day_ago = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24)).to_string();
    s.f.route("GET /api/v1/workspaces/acme/projects/p2/work-items/", json!([
        {"id": "w2", "name": "Launch post", "sequence_id": 8, "state": "p2-done", "completed_at": day_ago},
        {"id": "w9", "name": "Linked", "sequence_id": 9, "state": "p2-done", "completed_at": day_ago}
    ]));
    let plane = PlaneService::new(Arc::new(Client::new(s.relay.clone())), s.relay.clone());
    plane.sync(true);
    let ship = ShipLogService::new(plane, s.relay.clone());
    let out = ship.handle("ReadyToWrite", &[]).unwrap();
    let ids: Vec<&str> = out.as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["w2"], "w9 has a post; ENG is lockable");
}
