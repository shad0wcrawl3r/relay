//! A fake Plane and a fake Relay for the tests.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use relay_plane::host::Host;
use relay_plugin::process::{LockState, UnlockMethod};
use serde_json::{Value, json};

/// One request the fake saw.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    /// Path and query.
    pub url: String,
    pub auth: String,
    pub body: String,
}

impl Seen {
    pub fn path(&self) -> &str {
        self.url.split('?').next().unwrap_or("")
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
pub struct State {
    pub seen: Vec<Seen>,
    /// Replies by "METHOD /path" (no query): status and body.
    pub routes: HashMap<String, (u16, Value)>,
    /// Replies used once, before routes: (key, status, body, Retry-After).
    pub once: Vec<(String, u16, Value, Option<String>)>,
    /// Access tokens the token endpoint hands out, in turn.
    pub minted: Vec<String>,
}

pub struct Fake {
    pub state: Arc<Mutex<State>>,
    pub base: String,
}

impl Fake {
    pub fn route(&self, key: &str, body: Value) {
        self.route_status(key, 200, body);
    }
    pub fn route_status(&self, key: &str, status: u16, body: Value) {
        self.state.lock().unwrap().routes.insert(key.to_string(), (status, body));
    }
    pub fn once(&self, key: &str, status: u16, body: Value) {
        self.state.lock().unwrap().once.push((key.to_string(), status, body, None));
    }
    pub fn seen(&self) -> Vec<Seen> {
        self.state.lock().unwrap().seen.clone()
    }
    /// Requests other than the token endpoint, as "METHOD /path".
    pub fn api_calls(&self) -> Vec<String> {
        self.seen().iter().filter(|s| !s.url.starts_with("/auth/o/")).map(|s| format!("{} {}", s.method, s.path())).collect()
    }
    pub fn clear(&self) {
        self.state.lock().unwrap().seen.clear();
    }
}

pub fn fake() -> Fake {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let state = Arc::new(Mutex::new(State::default()));
    let st = state.clone();
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            let auth = req.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.to_string()).unwrap_or_default();
            let method = req.method().to_string();
            let url = req.url().to_string();
            let key = format!("{method} {}", url.split('?').next().unwrap_or(""));
            let mut s = st.lock().unwrap();
            s.seen.push(Seen { method, url, auth, body });
            let mut retry = None;
            let (status, reply) = if let Some(i) = s.once.iter().position(|(k, ..)| *k == key) {
                let (_, st, b, r) = s.once.remove(i);
                retry = r;
                (st, b)
            } else if let Some(r) = s.routes.get(&key) {
                r.clone()
            } else if key == "POST /auth/o/token/" {
                let tok = if s.minted.is_empty() { "minted".to_string() } else { s.minted.remove(0) };
                (200, json!({"access_token": tok, "expires_in": 3600}))
            } else {
                (404, json!({"error": "not found"}))
            };
            drop(s);
            let mut resp = tiny_http::Response::from_string(reply.to_string()).with_status_code(status);
            if let Some(r) = retry {
                resp = resp.with_header(tiny_http::Header::from_bytes("Retry-After", r).unwrap());
            }
            let _ = req.respond(resp);
        }
    });
    Fake { state, base }
}

pub type Browser = Box<dyn FnMut(&str) + Send>;
pub type Provider = Box<dyn FnMut(&str, &str, &[Value]) -> Result<Value, String> + Send>;

/// What the fake Relay keeps and saw.
#[derive(Default)]
pub struct FakeRelay {
    pub config: Mutex<BTreeMap<String, Value>>,
    pub secrets: Mutex<HashMap<String, String>>,
    pub stored: Mutex<HashMap<String, Vec<u8>>>,
    /// None: Relay can't say (everything counts as locked).
    pub locks: Mutex<Option<LockState>>,
    pub unlocks: Mutex<Vec<(String, String)>>,
    pub events: Mutex<Vec<(String, Value)>>,
    pub logs: Mutex<Vec<String>>,
    pub opened: Mutex<Vec<String>>,
    /// Runs on open_url (the browser).
    pub on_open: Mutex<Option<Browser>>,
    /// Answers capability calls: (capability, method, args).
    pub capability: Mutex<Option<Provider>>,
    pub calls: Mutex<Vec<String>>,
    /// Words that must never reach the logs.
    pub secret_words: Mutex<Vec<String>>,
    pub prompts: Mutex<Vec<(String, Vec<String>)>>,
    pub systems: Mutex<Vec<String>>,
    pub ai_reply: Mutex<String>,
}

pub const UNLOCK_MS: i64 = 10 * 60 * 1000;

pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

impl FakeRelay {
    pub fn new(base: &str) -> Arc<FakeRelay> {
        let r = FakeRelay::default();
        r.config.lock().unwrap().insert(
            "plane".into(),
            json!({"baseUrl": base, "clientId": "cid", "redirectPort": 0, "scope": "", "workspace": "", "appUrl": ""}),
        );
        r.config.lock().unwrap().insert("agent".into(), json!({"name": "Robo", "label": "agent"}));
        r.secrets.lock().unwrap().insert("plane-client-secret".into(), "csecret".into());
        *r.locks.lock().unwrap() = Some(LockState {
            lockable: vec![],
            unlocked: BTreeMap::new(),
            auto_lock_minutes: 10,
            method: UnlockMethod { available: true, biometry: "touchid".into(), label: "Unlock with Touch ID".into() },
        });
        Arc::new(r)
    }

    pub fn set_lockable(&self, keys: &[&str]) {
        self.locks.lock().unwrap().as_mut().unwrap().lockable = keys.iter().map(|k| k.to_string()).collect();
    }

    pub fn token(&self) -> Value {
        serde_json::from_str(self.secrets.lock().unwrap().get("plane-oauth").map(String::as_str).unwrap_or("null")).unwrap()
    }

    pub fn put_token(&self, access: &str, expiry: &str) {
        let t = json!({"access_token": access, "refresh_token": "", "expiry": expiry, "workspace": "acme", "installation_id": "inst1"});
        self.secrets.lock().unwrap().insert("plane-oauth".into(), t.to_string());
    }

    pub fn event_names(&self) -> Vec<String> {
        self.events.lock().unwrap().iter().map(|(n, _)| n.clone()).collect()
    }

    pub fn last_snapshot(&self) -> Value {
        self.events.lock().unwrap().iter().rev().find(|(n, _)| n == "plane:snapshot").map(|(_, v)| v.clone()).unwrap_or(Value::Null)
    }
}

impl Host for FakeRelay {
    fn config(&self, section: &str) -> Value {
        self.config.lock().unwrap().get(section).cloned().unwrap_or(json!({}))
    }
    fn set_config(&self, section: &str, fields: Value) -> Result<(), String> {
        let mut c = self.config.lock().unwrap();
        let cur = c.entry(section.to_string()).or_insert(json!({}));
        for (k, v) in fields.as_object().unwrap() {
            cur[k] = v.clone();
        }
        Ok(())
    }
    fn secret(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.secrets.lock().unwrap().get(name).cloned())
    }
    fn set_secret(&self, name: &str, value: &str) -> Result<(), String> {
        let mut s = self.secrets.lock().unwrap();
        if value.is_empty() {
            s.remove(name);
        } else {
            s.insert(name.into(), value.into());
        }
        Ok(())
    }
    fn load(&self, key: &str) -> Option<Vec<u8>> {
        self.stored.lock().unwrap().get(key).cloned()
    }
    fn store(&self, key: &str, value: Option<&[u8]>) -> Result<(), String> {
        assert!(value.is_none_or(|v| v.len() <= 1 << 20), "{key}: a plugin value is at most 1 MiB");
        let mut s = self.stored.lock().unwrap();
        match value {
            Some(v) => s.insert(key.into(), v.to_vec()),
            None => s.remove(key),
        };
        Ok(())
    }
    fn lock_state(&self) -> Result<LockState, String> {
        self.locks.lock().unwrap().clone().ok_or_else(|| "core unreachable".into())
    }
    fn unlock(&self, key: &str, name: &str) -> Result<(), String> {
        self.unlocks.lock().unwrap().push((key.into(), name.into()));
        if let Some(s) = self.locks.lock().unwrap().as_mut() {
            s.unlocked.insert(key.into(), now_ms() + UNLOCK_MS);
        }
        Ok(())
    }
    fn lock(&self, key: &str) -> Result<(), String> {
        if let Some(s) = self.locks.lock().unwrap().as_mut() {
            if key.is_empty() {
                s.unlocked.clear();
            } else {
                s.unlocked.remove(key);
            }
        }
        Ok(())
    }
    fn set_lockable(&self, key: &str, locked: bool) -> Result<(), String> {
        if let Some(s) = self.locks.lock().unwrap().as_mut() {
            s.lockable.retain(|k| k != key);
            if locked {
                s.lockable.push(key.into());
            }
        }
        Ok(())
    }
    fn emit(&self, event: &str, data: Value) {
        self.events.lock().unwrap().push((event.into(), data));
    }
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.opened.lock().unwrap().push(url.into());
        if let Some(f) = self.on_open.lock().unwrap().as_mut() {
            f(url);
        }
        Ok(())
    }
    fn log(&self, level: &str, message: &str) {
        for w in self.secret_words.lock().unwrap().iter() {
            assert!(!message.contains(w.as_str()), "{w:?} was logged: {message}");
        }
        self.logs.lock().unwrap().push(format!("{level} {message}"));
    }
    fn call(&self, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.calls.lock().unwrap().push(format!("{capability}.{method}"));
        match self.capability.lock().unwrap().as_mut() {
            Some(f) => f(capability, method, &args),
            None => Err(format!("no plugin provides {capability}")),
        }
    }
    fn ai(&self, system: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String> {
        self.systems.lock().unwrap().push(system.into());
        self.prompts.lock().unwrap().push((prompt.into(), privacy_keys.to_vec()));
        Ok(self.ai_reply.lock().unwrap().clone())
    }
}

/// A small workspace: ENG (one item, locked in some tests) and WEB (states
/// out of order, a label, a module, cycles, an item in review).
pub fn workspace(f: &Fake) {
    let ws = "/api/v1/workspaces/acme";
    f.route("GET /api/v1/users/me/", json!({"id": "u1", "display_name": "Ash"}));
    f.route(&format!("GET {ws}/members/"), json!([{"id": "u1", "display_name": "Ash"}, {"id": "bot", "display_name": "", "first_name": "Robo", "is_bot": true}]));
    f.route(
        &format!("GET {ws}/projects/"),
        json!({"results": [
            {"id": "p1", "name": "Engineering", "identifier": "ENG"},
            {"id": "p2", "name": "Web", "identifier": "WEB"},
            {"id": "p3", "name": "Old", "identifier": "OLD", "archived_at": "2026-01-01T00:00:00Z"}
        ], "next_page_results": false, "next_cursor": ""}),
    );
    for p in ["p1", "p2"] {
        f.route(&format!("GET {ws}/projects/{p}/states/"), json!([
            {"id": format!("{p}-done"), "name": "Done", "group": "completed", "sequence": 3.0},
            {"id": format!("{p}-todo"), "name": "Todo", "group": "unstarted", "sequence": 1.0, "default": true},
            {"id": format!("{p}-review"), "name": "Needs Review", "group": "started", "sequence": 2.0}
        ]));
        f.route(&format!("GET {ws}/projects/{p}/labels/"), json!([{"id": format!("{p}-agent"), "name": "Agent", "color": "#fff"}]));
    }
    f.route(&format!("GET {ws}/projects/p1/modules/"), json!([]));
    f.route(&format!("GET {ws}/projects/p1/cycles/"), json!([]));
    f.route(&format!("GET {ws}/projects/p1/work-items/"), json!([
        {"id": "e1", "name": "Salary bands", "sequence_id": 1, "state": "p1-todo", "created_by": "u1"}
    ]));
    f.route(&format!("GET {ws}/projects/p2/modules/"), json!([{"id": "m1", "name": "Launch", "status": "planned"}]));
    f.route(&format!("GET {ws}/projects/p2/modules/m1/module-issues/"), json!([{"id": "row", "issue": "w2"}]));
    f.route(&format!("GET {ws}/projects/p2/cycles/"), json!([
        {"id": "c-old", "name": "Past", "start_date": "2020-01-01", "end_date": "2020-01-14"},
        {"id": "c1", "name": "Now", "start_date": "2026-01-01", "end_date": "2999-01-01"}
    ]));
    f.route(&format!("GET {ws}/projects/p2/cycles/c1/cycle-issues/"), json!([{"issue": {"id": "w1"}}]));
    f.route(&format!("GET {ws}/projects/p2/work-items/"), json!({"results": [
        {"id": "w1", "name": "Landing page", "sequence_id": 7, "state": {"id": "p2-review"}, "priority": "high",
         "labels": ["p2-agent"], "updated_at": "2026-12-01T00:00:00Z", "created_by_detail": {"id": "u1", "display_name": "Ash"}},
        {"id": "w2", "name": "Launch post", "sequence_id": 8, "state": "p2-done", "priority": null, "labels": [],
         "completed_at": "2026-12-10T09:00:00Z", "target_date": "2026-12-12"},
        {"id": "w3", "name": "Gone", "sequence_id": 9, "state": "p2-todo", "archived_at": "2026-02-01T00:00:00Z"}
    ], "next_page_results": false}));
    f.route(&format!("GET {ws}/projects/p2/work-items/w1/comments/"), json!([
        {"id": "k2", "comment_html": "<p>done?</p>", "created_at": "2026-12-02T00:00:00Z", "actor": "bot"},
        {"id": "k1", "comment_html": "<p>hi</p>", "created_at": "2026-12-01T00:00:00Z", "actor": "u1"}
    ]));
}
