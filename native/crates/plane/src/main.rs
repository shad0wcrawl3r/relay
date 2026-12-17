//! relay-plane: Relay's Plane plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol.

use std::sync::{Arc, OnceLock};

use relay_plane::client::Client;
use relay_plane::host::Host;
use relay_plane::service::PlaneService;
use relay_plane::ship::ShipLogService;
use relay_plugin::process::LockState;
use relay_plugin::sdk::{self, Ctx};
use serde_json::{Value, json};

struct Relay(Arc<OnceLock<Ctx>>);

impl Relay {
    fn ctx(&self) -> Result<&Ctx, String> {
        self.0.get().ok_or_else(|| "Relay isn't connected yet".to_string())
    }
}

impl Host for Relay {
    fn config(&self, section: &str) -> Value {
        self.ctx().and_then(|c| c.config_get(section)).unwrap_or_else(|_| json!({}))
    }
    fn set_config(&self, section: &str, fields: Value) -> Result<(), String> {
        self.ctx()?.config_set(section, fields)
    }
    fn secret(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.ctx()?.secret_get(&format!("relay:{name}"))?.filter(|s| !s.is_empty()))
    }
    fn set_secret(&self, name: &str, value: &str) -> Result<(), String> {
        self.ctx()?.secret_set(&format!("relay:{name}"), value)
    }
    fn load(&self, key: &str) -> Option<Vec<u8>> {
        self.ctx().ok()?.vault_get(key).ok().flatten()
    }
    fn store(&self, key: &str, value: Option<&[u8]>) -> Result<(), String> {
        let c = self.ctx()?;
        match value {
            Some(v) => c.vault_put(key, v),
            None => c.vault_delete(key),
        }
    }
    fn lock_state(&self) -> Result<LockState, String> {
        self.ctx()?.locked_state()
    }
    fn unlock(&self, key: &str, name: &str) -> Result<(), String> {
        self.ctx()?.locked_unlock(key, name)
    }
    fn lock(&self, key: &str) -> Result<(), String> {
        self.ctx()?.locked_lock(key)
    }
    fn set_lockable(&self, key: &str, locked: bool) -> Result<(), String> {
        self.ctx()?.locked_set_lockable(key, locked)
    }
    fn emit(&self, event: &str, data: Value) {
        if let Ok(c) = self.ctx() {
            let _ = c.emit(event, data);
        }
    }
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.ctx()?.open_url(url)
    }
    fn log(&self, level: &str, message: &str) {
        if let Ok(c) = self.ctx() {
            let _ = c.log(level, message);
        }
    }
    fn call(&self, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.ctx()?.call(capability, method, args)
    }
    fn ai(&self, system: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String> {
        self.ctx()?.ai_complete(system, prompt, privacy_keys)
    }
}

fn main() {
    let ctx: Arc<OnceLock<Ctx>> = Arc::default();
    let host: Arc<dyn Host> = Arc::new(Relay(ctx.clone()));
    let mut client = Client::new(host.clone());
    // Debug builds can point at a fake Plane (tests); release builds take
    // the address from Relay's settings only.
    if cfg!(debug_assertions)
        && let Ok(ms) = std::env::var("RELAY_PLANE_RETRY_MS")
        && let Ok(ms) = ms.parse()
    {
        client.api.retry_wait = std::time::Duration::from_millis(ms);
    }
    let h = host.clone();
    let log = move |level: &str, msg: &str| h.log(level, msg);
    client.auth.set_log(Box::new(log));
    let svc = PlaneService::new(Arc::new(client), host.clone());
    let ship = ShipLogService::new(svc.clone(), host);

    sdk::serve(env!("CARGO_PKG_VERSION"), move |c, method, args| {
        if ctx.get().is_none() && ctx.set(c.clone()).is_ok() {
            // The context arrives with the first call; syncing needs it.
            svc.start();
        }
        match method.split_once('.') {
            Some(("PlaneService", m)) => svc.handle(m, &args),
            Some(("ShipLogService", m)) => ship.handle(m, &args),
            Some(("plane-items", m)) => ship.plane_items(m),
            Some(("Relay", "Event")) => {
                // Buffer signed in or out: the planning board comes and goes with it.
                if args.first().and_then(Value::as_str) == Some("buffer:changed") {
                    svc.reload_plan();
                }
                Ok(Value::Null)
            }
            Some(("Relay", _)) => Ok(Value::Null),
            _ => Err(format!("relay-plane doesn't serve {method}")),
        }
    })
}
