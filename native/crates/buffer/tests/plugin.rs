//! The relay-buffer binary as Relay runs it: through the plugin protocol,
//! with its grants (the shared Buffer sign-in) and the articles capability.

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use common::*;
use relay_plugin::manifest::Manifest;
use relay_plugin::process::{Core, Plugin, RunDir};
use serde_json::{Value, json};

/// Relay's side: its keychain, and the Dev.to plugin behind `articles`.
#[derive(Default)]
struct FakeCore {
    keychain: Mutex<HashMap<String, String>>,
    capability_calls: Mutex<Vec<String>>,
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
        Ok(self.keychain.lock().unwrap().get(key).cloned())
    }
    fn secret_set(&self, key: &str, value: &str) -> Result<(), String> {
        let mut k = self.keychain.lock().unwrap();
        if value.is_empty() {
            k.remove(key);
        } else {
            k.insert(key.into(), value.into());
        }
        Ok(())
    }
    fn ai_complete(&self, _: &str, _: &str, _: &str, _: &[String]) -> Result<String, String> {
        Err("no".into())
    }
    fn log(&self, _: &str, level: &str, message: &str) {
        self.logs
            .lock()
            .unwrap()
            .push(format!("{level}: {message}"));
    }
    fn notify(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn call_capability(
        &self,
        plugin: &str,
        capability: &str,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        assert_eq!((plugin, capability), ("relay.buffer", "articles"));
        self.capability_calls.lock().unwrap().push(method.into());
        match method {
            "PublishedURL" => Ok(json!("https://dev.to/me/an-article-1234")),
            "RecordPromotion" => Ok(json!({"id": args[0], "promotions": [args[1]]})),
            _ => Err(format!("articles.{method} not faked")),
        }
    }
}

#[test]
fn runs_as_a_plugin_with_its_grants() {
    let buffer = fake();
    // A sign-in close to expiry: the plugin refreshes it and writes the
    // rotated token back to Relay's entry.
    let core = Arc::new(FakeCore::default());
    core.keychain.lock().unwrap().insert(
        "buffer-oauth-dev".into(),
        serde_json::to_string(&token("old", "r1", 10)).unwrap(),
    );
    {
        let mut s = buffer.state.lock().unwrap();
        s.token_replies.push((
            200,
            json!({"access_token": "new", "refresh_token": "r2", "expires_in": 3600}),
        ));
        s.api_replies
            .push(ok_data(json!({"createPost": {"post": {"id": "b9"}}})));
    }
    let base = std::env::temp_dir().join(format!("rbf-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let run = RunDir::create(&base).unwrap();
    let m = Manifest::parse(include_str!("../../../plugins/relay.buffer/manifest.json")).unwrap();
    assert_eq!(m.exec.as_deref(), Some("relay-buffer"));
    m.validate(true, "0.1.0").unwrap();
    let exec = Path::new(env!("CARGO_BIN_EXE_relay-buffer"));
    let env = [("RELAY_BUFFER_BASE", Path::new(&buffer.base))];
    let (plugin, _events) =
        Plugin::start_with_env(exec, &m, "0.1.0", &run, core.clone(), &env).unwrap();

    let promo =
        json!({"postId": "p1", "channelId": "c1", "text": "Hello readers", "timing": "queue"});
    let p = plugin
        .call_blocking("BufferService.Promote", vec![promo])
        .unwrap();
    assert_eq!(p["promotions"][0]["bufferId"], "b9");
    assert_eq!(
        *core.capability_calls.lock().unwrap(),
        ["PublishedURL", "RecordPromotion"]
    );
    {
        let s = buffer.state.lock().unwrap();
        assert_eq!(s.api[0].0, "new");
        assert!(
            s.api[0].1["query"]
                .as_str()
                .unwrap()
                .contains("https://dev.to/me/an-article-1234")
        );
    }
    let saved: Value =
        serde_json::from_str(&core.keychain.lock().unwrap()["buffer-oauth-dev"]).unwrap();
    assert_eq!(saved["refresh_token"], "r2");

    let logs = core.logs.lock().unwrap().join("\n");
    assert!(
        logs.contains("b9") && !logs.contains("Hello readers"),
        "{logs}"
    );

    plugin
        .call_blocking("BufferService.Disconnect", vec![])
        .unwrap();
    assert!(
        !core
            .keychain
            .lock()
            .unwrap()
            .contains_key("buffer-oauth-dev")
    );
    assert_eq!(
        plugin
            .call_blocking("BufferService.Status", vec![])
            .unwrap(),
        json!({"connected": false, "account": ""})
    );
    assert!(plugin.call_blocking("PostService.List", vec![]).is_err());
    drop(plugin);
    let _ = std::fs::remove_dir_all(&base);
}
