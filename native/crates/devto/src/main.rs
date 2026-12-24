//! relay-devto: the Dev.to plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol.

use std::path::PathBuf;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use relay_devto::forem::Forem;
use relay_devto::posts::Store;
use relay_devto::service::PostService;
use relay_plugin::sdk::{self, Ctx};

/// Relay's own keychain entry for the Dev.to key, which this built-in
/// plugin may read (its `secret:devto-api-key` grant).
const KEY: &str = "relay:devto-api-key";

/// Emits `devto:milestone` for articles that passed a new view count, and
/// remembers it in the vault (IDs and numbers only).
fn milestones(c: &Ctx, seen: &Mutex<Option<Option<BTreeMap<i64, i64>>>>, list: &serde_json::Value) {
    const VAULT: &str = "milestones-synced";
    // Earlier versions' key (events::restore).
    const OLD: &str = "milestones";
    let mut g = seen.lock().unwrap_or_else(|e| e.into_inner());
    let load = |key| c.vault_get(key).ok().flatten();
    let state = g.get_or_insert_with(|| relay_devto::events::restore(load(VAULT).as_deref(), load(OLD).as_deref()));
    let before = state.clone();
    let events = relay_devto::events::milestones(state, list);
    if *state != before
        && let Ok(b) = serde_json::to_vec(state)
    {
        let _ = c.vault_put(VAULT, &b);
    }
    for e in events {
        let _ = c.emit("devto:milestone", e);
    }
}

fn main() {
    // The posts folder, shared with the Wails app (the `posts_dir` grant).
    let dir = std::env::var_os("RELAY_POSTS_DIR").map(PathBuf::from).unwrap_or_else(|| {
        eprintln!("relay-devto: RELAY_POSTS_DIR isn't set");
        std::process::exit(2);
    });
    let store = Store::new(dir).unwrap_or_else(|e| {
        eprintln!("relay-devto: posts folder: {e}");
        std::process::exit(2);
    });
    // The service's key and log need the context, which arrives with the first call.
    let ctx: Arc<OnceLock<Ctx>> = Arc::default();
    let (c1, c2) = (ctx.clone(), ctx.clone());
    let key = Box::new(move || c1.get().and_then(|c| c.secret_get(KEY).ok().flatten()).unwrap_or_default());
    let log = Box::new(move |level: &str, msg: &str| {
        if let Some(c) = c2.get() {
            let level = if level == "notice" { "info" } else { level };
            let _ = c.log(level, msg);
        }
    });
    // Debug builds can point at a fake Forem (tests); release builds can't,
    // so nothing can send the user's key elsewhere.
    #[cfg(debug_assertions)]
    let forem = std::env::var("RELAY_DEVTO_BASE").map(Forem::new).unwrap_or_default();
    #[cfg(not(debug_assertions))]
    let forem = Forem::default();
    let posts = PostService::new(store, forem, key, log);
    // Milestones already announced (events::milestones), loaded on first use.
    let seen: Mutex<Option<Option<BTreeMap<i64, i64>>>> = Mutex::default();
    sdk::serve(env!("CARGO_PKG_VERSION"), move |c, method, args| {
        if ctx.get().is_none() {
            let _ = ctx.set(c.clone());
        }
        match method.split_once('.') {
            Some(("PostService", m)) => {
                let r = posts.handle(m, &args);
                if let Ok(v) = &r
                    && let Some((event, data)) = relay_devto::events::after(m, v)
                {
                    let _ = c.emit(event, data);
                }
                if let ("List" | "Sync", Ok(v)) = (m, &r) {
                    milestones(c, &seen, v);
                }
                r
            }
            // The articles capability, for plugins that require it (Buffer).
            Some(("articles", m)) if relay_devto::ARTICLES.contains(&m) => posts.handle(m, &args),
            // Settings: nothing to set yet. Events: none listened to.
            Some(("Relay", _)) => Ok(serde_json::Value::Null),
            _ => Err(format!("relay-devto doesn't serve {method}")),
        }
    })
}
