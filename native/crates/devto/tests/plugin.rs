//! The relay-devto binary as Relay runs it: through the plugin protocol,
//! with its grants (the posts folder, the Dev.to key from Relay's keychain
//! entry) and nothing else.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use relay_plugin::manifest::Manifest;
use relay_plugin::process::{Core, Plugin, RunDir};
use serde_json::json;

/// Relay's side: one keychain entry, and the log lines it got.
#[derive(Default)]
struct FakeCore {
    asked: Mutex<Vec<String>>,
    logs: Mutex<Vec<String>>,
}

impl Core for FakeCore {
    fn vault_get(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn vault_put(&self, _: &str, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn vault_delete(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn secret_get(&self, key: &str) -> Result<Option<String>, String> {
        self.asked.lock().unwrap().push(key.to_string());
        Ok((key == "devto-api-key").then(|| "test-key".to_string()))
    }
    fn secret_set(&self, _: &str, _: &str) -> Result<(), String> {
        Err("no".into())
    }
    fn ai_complete(&self, _: &str, _: &str, _: &str, _: &[String]) -> Result<String, String> {
        Err("no".into())
    }
    fn log(&self, _: &str, level: &str, message: &str) {
        self.logs.lock().unwrap().push(format!("{level}: {message}"));
    }
    fn notify(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn manifest() -> Manifest {
    let m = Manifest::parse(include_str!("../../../plugins/relay.devto/manifest.json")).unwrap();
    assert_eq!(m.exec.as_deref(), Some("relay-devto"));
    m
}

#[test]
fn runs_as_a_plugin_with_its_grants() {
    let forem = common::fake();
    let base = std::env::temp_dir().join(format!("rdv-{}", std::process::id()));
    let posts = base.join("posts");
    std::fs::create_dir_all(&posts).unwrap();
    let run = RunDir::create(&base).unwrap();
    let core = Arc::new(FakeCore::default());
    let exec = Path::new(env!("CARGO_BIN_EXE_relay-devto"));
    let m = manifest();
    m.validate(true, "0.1.0").unwrap();
    let env = [("RELAY_POSTS_DIR", posts.as_path()), ("RELAY_DEVTO_BASE", Path::new(&forem.base))];
    let (plugin, _events) = Plugin::start_with_env(exec, &m, "0.1.0", &run, core.clone(), &env).unwrap();

    // A post made through the plugin lands in the shared folder.
    let p = plugin.call_blocking("PostService.Create", vec![]).unwrap();
    let id = p["id"].as_str().unwrap().to_string();
    assert!(posts.join(format!("{id}.md")).is_file());
    let mut edited = p.clone();
    edited["body"] = json!("Hello from the plugin.\n");
    plugin.call_blocking("PostService.Save", vec![edited]).unwrap();

    // Sending reads Relay's own Dev.to key through the grant.
    let sent = plugin.call_blocking("PostService.Send", vec![json!(id), json!(false)]).unwrap();
    let dev = sent["post"]["devtoId"].as_i64().unwrap();
    assert_eq!(forem.get(dev).body_markdown, "Hello from the plugin.\n");
    assert!(core.asked.lock().unwrap().iter().all(|k| k == "devto-api-key"), "{:?}", core.asked.lock().unwrap());

    let list = plugin.call_blocking("PostService.Sync", vec![]).unwrap();
    assert_eq!(list["noKey"], false);
    assert!(list["posts"].as_array().unwrap().iter().any(|r| r["id"] == id && r["devtoId"] == dev));

    // Logs carry ids, not titles or text.
    let logs = core.logs.lock().unwrap().join("\n");
    assert!(logs.contains(&id) && !logs.contains("Hello from the plugin"), "{logs}");
    assert!(plugin.call_blocking("Nope.Method", vec![]).is_err());

    // Through the articles capability other plugins can read, not send.
    assert_eq!(plugin.call_blocking("articles.Get", vec![json!(id)]).unwrap()["devtoId"], dev);
    assert!(plugin.call_blocking("articles.Send", vec![json!(id), json!(false)]).unwrap_err().contains("doesn't serve"));
    drop(plugin);
    let _ = std::fs::remove_dir_all(&base);
}
