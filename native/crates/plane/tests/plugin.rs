//! The relay-plane binary as Relay runs it: through the plugin protocol,
//! with its manifest's grants (the shared Plane sign-in, Relay's settings
//! sections, the lock table) and the articles capability.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use common::*;
use relay_plugin::manifest::Manifest;
use relay_plugin::process::{Core, LockState, Plugin, RunDir, UnlockMethod};
use serde_json::{Value, json};

/// Relay's side: its keychain, settings, lock table, the Dev.to plugin
/// behind `articles` and a model.
#[derive(Default)]
struct FakeCore {
    keychain: Mutex<HashMap<String, String>>,
    config: Mutex<BTreeMap<String, Value>>,
    locks: Mutex<LockState>,
    unlocks: Mutex<Vec<String>>,
    vault: Mutex<HashMap<String, Vec<u8>>>,
    capability_calls: Mutex<Vec<String>>,
    prompts: Mutex<Vec<(String, Vec<String>)>>,
    logs: Mutex<Vec<String>>,
}

impl Core for FakeCore {
    fn vault_get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.vault.lock().unwrap().get(key).cloned())
    }
    fn vault_put(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.vault.lock().unwrap().insert(key.into(), value.to_vec());
        Ok(())
    }
    fn vault_delete(&self, key: &str) -> Result<(), String> {
        self.vault.lock().unwrap().remove(key);
        Ok(())
    }
    fn secret_get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.keychain.lock().unwrap().get(key).cloned())
    }
    fn secret_set(&self, key: &str, value: &str) -> Result<(), String> {
        self.keychain.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn ai_complete(&self, plugin: &str, _: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String> {
        assert_eq!(plugin, "relay.plane");
        self.prompts.lock().unwrap().push((prompt.into(), privacy_keys.to_vec()));
        Ok("# Launch notes\nTags: web\n\nIt shipped.".into())
    }
    fn log(&self, _: &str, level: &str, message: &str) {
        self.logs.lock().unwrap().push(format!("{level}: {message}"));
    }
    fn notify(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn call_capability(&self, plugin: &str, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String> {
        assert_eq!((plugin, capability), ("relay.plane", "articles"));
        self.capability_calls.lock().unwrap().push(method.into());
        match method {
            "List" => Ok(json!({"posts": []})),
            "CreateDraft" => Ok(json!({"id": "20261217-ab", "title": args[0]["title"]})),
            _ => Err(format!("articles.{method} not faked")),
        }
    }
    fn locked_state(&self) -> Result<LockState, String> {
        Ok(self.locks.lock().unwrap().clone())
    }
    fn locked_unlock(&self, _: &str, key: &str, _: &str) -> Result<(), String> {
        self.unlocks.lock().unwrap().push(key.into());
        self.locks.lock().unwrap().unlocked.insert(key.into(), now_ms() + UNLOCK_MS);
        Ok(())
    }
    fn locked_lock(&self, key: &str) -> Result<(), String> {
        let mut l = self.locks.lock().unwrap();
        if key.is_empty() { l.unlocked.clear() } else { l.unlocked.remove(key); }
        Ok(())
    }
    fn config_get(&self, section: &str) -> Result<Value, String> {
        Ok(self.config.lock().unwrap().get(section).cloned().unwrap_or(json!({})))
    }
    fn config_set(&self, section: &str, fields: Value) -> Result<(), String> {
        let mut c = self.config.lock().unwrap();
        let cur = c.entry(section.into()).or_insert(json!({}));
        for (k, v) in fields.as_object().cloned().unwrap_or_default() {
            cur[k] = v;
        }
        Ok(())
    }
}

fn manifest() -> Manifest {
    let m = Manifest::parse(include_str!("../../../plugins/relay.plane/manifest.json")).unwrap();
    assert_eq!(m.exec.as_deref(), Some("relay-plane"));
    assert!(!m.legacy_core);
    m.validate(true, "0.1.0").unwrap();
    m
}

fn project_ids(snap: &Value) -> Vec<String> {
    snap["projects"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn runs_as_a_plugin_with_its_grants() {
    let plane = fake();
    workspace(&plane);
    let core = Arc::new(FakeCore::default());
    {
        let token = json!({"access_token": "tok-live", "refresh_token": "", "expiry": "2999-01-01T00:00:00Z",
            "workspace": "acme", "installation_id": "inst1"});
        let mut k = core.keychain.lock().unwrap();
        k.insert("plane-oauth".into(), token.to_string());
        k.insert("plane-client-secret".into(), "csecret".into());
        let mut c = core.config.lock().unwrap();
        c.insert("plane".into(), json!({"baseUrl": plane.base, "clientId": "cid", "redirectPort": 0, "scope": "", "workspace": "", "appUrl": ""}));
        c.insert("agent".into(), json!({"name": "Robo", "label": "agent"}));
        c.insert("prompts".into(), json!({"ship-article": "Write it up.", "ship-social": "Post it."}));
        *core.locks.lock().unwrap() = LockState {
            lockable: vec!["project:ENG".into()],
            unlocked: BTreeMap::new(),
            auto_lock_minutes: 10,
            method: UnlockMethod { available: true, biometry: "touchid".into(), label: "Unlock with Touch ID".into() },
        };
    }
    let base = std::env::temp_dir().join(format!("rpl-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let run = RunDir::create(&base).unwrap();
    let exec = Path::new(env!("CARGO_BIN_EXE_relay-plane"));
    let m = manifest();
    let (plugin, events) = Plugin::start_with_env(exec, &m, "0.1.0", &run, core.clone(), &[]).unwrap();

    // A live sync with the shared sign-in; the locked project shows, empty.
    let snap = plugin.call_blocking("PlaneService.SyncNow", vec![]).unwrap();
    assert_eq!(snap["error"], "", "{snap}");
    assert_eq!(project_ids(&snap), ["p1", "p2"]);
    let eng = &snap["projects"][0];
    assert_eq!((eng["private"].as_bool(), eng["locked"].as_bool()), (Some(true), Some(true)));
    assert_eq!(eng["items"], json!([]));
    assert!(plane.seen().iter().filter(|s| s.url.starts_with("/api/")).all(|s| s.auth == "Bearer tok-live"));
    // The board reaches Relay as the plugin's event.
    let ev = events.recv_blocking().unwrap();
    assert_eq!(ev.0, "plane:snapshot");

    // Unlocking goes through Relay's lock table; the items come back.
    plugin.call_blocking("PlaneService.Unlock", vec![json!("project:ENG")]).unwrap();
    assert_eq!(*core.unlocks.lock().unwrap(), ["project:ENG"]);
    let snap = plugin.call_blocking("PlaneService.Snapshot", vec![]).unwrap();
    assert_eq!(snap["projects"][0]["items"][0]["name"], "Salary bands");

    // The display cache went to the plugin's own vault store.
    assert!(core.vault.lock().unwrap().contains_key("plugin/relay.plane/cache/meta"), "{:?}", core.vault.lock().unwrap().keys().collect::<Vec<_>>());

    // Ship: lockable work stays out even while unlocked; the draft is saved
    // through the articles capability.
    let q = json!({"since": "2026-12-01T00:00:00Z", "until": "2026-12-31T00:00:00Z", "projectIds": [], "repo": ""});
    let mat = plugin.call_blocking("ShipLogService.Material", vec![q.clone()]).unwrap();
    assert_eq!(mat["items"].as_array().unwrap().iter().map(|i| i["id"].clone()).collect::<Vec<_>>(), [json!("w2")]);
    let d = json!({"query": q, "itemIds": ["w2", "e1"], "commits": [], "notes": ""});
    let post = plugin.call_blocking("ShipLogService.Draft", vec![d]).unwrap();
    assert_eq!(post["title"], "Launch notes");
    let (prompt, keys) = core.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("Launch post") && !prompt.contains("Salary"), "{prompt}");
    assert_eq!(keys, ["project:WEB", "module:m1"]);
    assert_eq!(*core.capability_calls.lock().unwrap(), ["CreateDraft"]);

    // Other plugins see linkable items only.
    let items = plugin.call_blocking("plane-items.Items", vec![]).unwrap();
    assert!(items.as_array().unwrap().iter().all(|i| i["projectId"] == "p2"), "{items}");

    // Settings it may change go back through Relay.
    plugin.call_blocking("ShipLogService.SetRecentRepo", vec![json!("/tmp/x/")]).unwrap();
    assert_eq!(core.config.lock().unwrap()["shiplog"]["repo"], "/tmp/x");

    // Logs carry neither the token nor item or project names.
    let logs = core.logs.lock().unwrap().join("\n");
    for w in ["tok-live", "csecret", "Salary", "Launch post", "Engineering", "Write it up"] {
        assert!(!logs.contains(w), "{w} logged: {logs}");
    }
    assert!(plugin.call_blocking("PostService.List", vec![]).is_err());
    drop(plugin);
    let _ = std::fs::remove_dir_all(&base);
}
