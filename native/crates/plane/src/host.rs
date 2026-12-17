//! What the plugin needs from Relay, behind a trait so tests can fake it.
//! main.rs implements it over the plugin SDK's `Ctx`.

use relay_plugin::process::LockState;
use serde_json::Value;

pub trait Host: Send + Sync {
    /// A section of Relay's settings (`plane`, `agent`, `sync`, `projects`,
    /// `planning`, `shiplog`); an empty object when it can't be read.
    fn config(&self, section: &str) -> Value;
    /// Changes the given fields of `projects`, `planning` or `shiplog`.
    fn set_config(&self, section: &str, fields: Value) -> Result<(), String>;
    /// One of Relay's keychain entries the manifest grants
    /// (`plane-oauth`, `plane-client-secret`).
    fn secret(&self, name: &str) -> Result<Option<String>, String>;
    /// Writes one (`plane-oauth`); empty deletes it.
    fn set_secret(&self, name: &str, value: &str) -> Result<(), String>;
    /// The plugin's own stored values (vault-encrypted by Relay).
    fn load(&self, key: &str) -> Option<Vec<u8>>;
    fn store(&self, key: &str, value: Option<&[u8]>) -> Result<(), String>;
    /// The `Locked.` methods: Relay keeps the locks.
    fn lock_state(&self) -> Result<LockState, String>;
    fn unlock(&self, key: &str, name: &str) -> Result<(), String>;
    fn lock(&self, key: &str) -> Result<(), String>;
    fn set_lockable(&self, key: &str, locked: bool) -> Result<(), String>;
    fn emit(&self, event: &str, data: Value);
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Counts and errors only: never item content or lock names.
    fn log(&self, level: &str, message: &str);
    /// A method of a capability the manifest requires (`articles`,
    /// `buffer-planning`).
    fn call(&self, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String>;
    /// A completion through Relay's AI client; `privacy_keys` name the
    /// projects and modules the prompt's content comes from.
    fn ai(&self, system: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String>;
}
