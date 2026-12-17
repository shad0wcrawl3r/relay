//! relay-buffer: Relay's Buffer plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol.

use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use relay_buffer::client::{Client, TokenStore};
use relay_buffer::service::{BufferService, Host};
use relay_plugin::sdk::{self, Ctx};
use serde_json::Value;

/// The sign-in, shared with relay-core and the Wails app (the
/// `secret-rw:` grant). Dev builds keep their own, as Go's do.
const TOKEN: &str = if cfg!(debug_assertions) {
    "relay:buffer-oauth-dev"
} else {
    "relay:buffer-oauth"
};

/// Checks for failed posts this long after launch, then every 15 minutes.
const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(15 * 60);

type Shared = Arc<OnceLock<Ctx>>;

struct Keychain(Shared);

impl TokenStore for Keychain {
    fn get(&self) -> Option<String> {
        self.0
            .get()?
            .secret_get(TOKEN)
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
    }
    fn set(&self, raw: &str) -> Result<(), String> {
        self.0
            .get()
            .ok_or("Relay isn't connected yet")?
            .secret_set(TOKEN, raw)
    }
    fn delete(&self) -> Result<(), String> {
        self.0
            .get()
            .ok_or("Relay isn't connected yet")?
            .secret_set(TOKEN, "")
    }
}

struct Relay(Shared);

impl Relay {
    fn ctx(&self) -> Result<&Ctx, String> {
        self.0
            .get()
            .ok_or_else(|| "Relay isn't connected yet".to_string())
    }
}

impl Host for Relay {
    fn articles(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.ctx()?.call("articles", method, args)
    }
    fn emit(&self, event: &str, data: Value) {
        if let Ok(c) = self.ctx() {
            let _ = c.emit(event, data);
        }
    }
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.ctx()?.open_url(url)
    }
    fn load(&self, key: &str) -> Option<Vec<u8>> {
        self.ctx().ok()?.vault_get(key).ok().flatten()
    }
    fn store(&self, key: &str, value: Option<&[u8]>) {
        if let Ok(c) = self.ctx() {
            let r = match value {
                Some(v) => c.vault_put(key, v),
                None => c.vault_delete(key),
            };
            if let Err(e) = r {
                let _ = c.log("warn", &format!("could not save {key}: {e}"));
            }
        }
    }
    fn secret(&self, name: &str) -> String {
        self.ctx()
            .ok()
            .and_then(|c| c.secret_get(&format!("relay:{name}")).ok().flatten())
            .unwrap_or_default()
    }
    fn set_secret(&self, name: &str, value: &str) -> Result<(), String> {
        self.ctx()?.secret_set(&format!("relay:{name}"), value)
    }
    fn log(&self, level: &str, message: &str) {
        if let Ok(c) = self.ctx() {
            let _ = c.log(level, message);
        }
    }
}

fn main() {
    let ctx: Shared = Arc::default();
    let host: Arc<Relay> = Arc::new(Relay(ctx.clone()));
    let svc_slot: Arc<OnceLock<Weak<BufferService>>> = Arc::default();

    // Debug builds can point at a fake Buffer (tests); release builds
    // can't, so nothing can send the sign-in elsewhere.
    let store = Box::new(Keychain(ctx.clone()));
    let mut client = match std::env::var("RELAY_BUFFER_BASE") {
        Ok(b) if cfg!(debug_assertions) => Client::with_urls(
            store,
            &format!("{b}/auth"),
            &format!("{b}/token"),
            &format!("{b}/api"),
        ),
        _ => Client::new(store),
    };
    let (h1, h2) = (host.clone(), host.clone());
    client.log =
        Box::new(move |level, msg| h1.log(if level == "notice" { "info" } else { level }, msg));
    let slot = svc_slot.clone();
    client.credentials = Box::new(move || match slot.get().and_then(Weak::upgrade) {
        Some(s) => (s.custom_app(), h2.secret("buffer-client-secret")),
        None => (String::new(), String::new()),
    });
    let slot = svc_slot.clone();
    // Buffer ended the sign-in (revoked, refresh refused).
    client.on_sign_out = Box::new(move || {
        if let Some(s) = slot.get().and_then(Weak::upgrade) {
            s.forget();
        }
    });
    let svc = BufferService::new(client, host, cfg!(debug_assertions));
    let _ = svc_slot.set(Arc::downgrade(&svc));

    sdk::serve(env!("CARGO_PKG_VERSION"), move |c, method, args| {
        if ctx.get().is_none() && ctx.set(c.clone()).is_ok() {
            // The context arrives with the first call; the watch needs it.
            let w = Arc::downgrade(&svc);
            std::thread::spawn(move || {
                let mut wait = FIRST_CHECK;
                loop {
                    std::thread::sleep(wait);
                    wait = EVERY;
                    match w.upgrade() {
                        Some(s) => s.watch_once(),
                        None => return,
                    }
                }
            });
        }
        match method.split_once('.') {
            Some(("BufferService", m)) => svc.handle(m, &args),
            // The Plane plugin's planning board (experimental).
            Some(("buffer-planning", m)) => svc.client.planning(m, &args),
            Some(("Relay", _)) => Ok(Value::Null),
            _ => Err(format!("relay-buffer doesn't serve {method}")),
        }
    })
}
