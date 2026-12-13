//! Running installed plugins (design/plugins-native.md §1, §4).
//!
//! - A plugin that's on and has an `exec` is started; one turned off is
//!   stopped. One that exits on its own stays stopped and Relay asks whether
//!   to restart it (a toast, and a button in Settings → Plugins).
//! - What a plugin asks of Relay, once the gate in relay-plugin allowed it,
//!   goes to relay-core's PluginHostService: values in the vault, secrets in
//!   the keychain, prompts through the AI client's privacy check, logs to
//!   the in-memory logs. Notifications become toasts.
//! - Events a plugin emits go to the running plugins that listen to them.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use gpui::Context;
use relay_plugin::process::{self, Plugin, RunDir};
use relay_plugin::proto::{EVENT_METHOD, SETTINGS_METHOD};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::Core;
use crate::toast::Action;
use crate::{Relay, plugins};

/// A plugin's notification, shown as a toast.
pub struct Note {
    pub plugin: String,
    pub title: String,
    pub body: String,
}

/// Runs a future to completion on this thread. The host's calls arrive on
/// tokio's blocking pool, and relay-core's replies come through a channel,
/// so parking the thread is all waiting needs.
fn block_on<F: Future>(f: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

/// relay-core's side of a plugin's calls.
struct Bridge {
    core: Arc<Core>,
    notes: async_channel::Sender<Note>,
}

#[derive(Deserialize)]
struct Found<T> {
    found: bool,
    value: T,
}

impl Bridge {
    fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        block_on(self.core.call(&format!("PluginHostService.{method}"), args)).map_err(|e| format!("{e:#}"))
    }

    fn get<T: serde::de::DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<T, String> {
        serde_json::from_value(self.call(method, args)?).map_err(|e| format!("{method}: {e}"))
    }
}

impl process::Core for Bridge {
    fn vault_get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        // Go sends bytes as base64.
        let r: Found<Option<String>> = self.get("VaultGet", vec![json!(key)])?;
        if !r.found {
            return Ok(None);
        }
        base64_decode(r.value.as_deref().unwrap_or("")).map(Some)
    }

    fn vault_put(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.call("VaultPut", vec![json!(key), json!(base64_encode(value))]).map(drop)
    }

    fn vault_delete(&self, key: &str) -> Result<(), String> {
        self.call("VaultDelete", vec![json!(key)]).map(drop)
    }

    fn secret_get(&self, key: &str) -> Result<Option<String>, String> {
        let r: Found<String> = self.get("SecretGet", vec![json!(key)])?;
        Ok(r.found.then_some(r.value))
    }

    fn secret_set(&self, key: &str, value: &str) -> Result<(), String> {
        self.call("SecretSet", vec![json!(key), json!(value)]).map(drop)
    }

    fn ai_complete(&self, plugin_id: &str, system: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String> {
        // A plugin that might hold Plane data has its prompts treated as
        // Plane content; one we can't find is assumed to.
        let plane = plugins::catalog().get(plugin_id).is_none_or(|p| plugins::may_see_plane(&p.manifest));
        self.get("AiComplete", vec![json!(plane), json!(privacy_keys), json!(system), json!(prompt)])
    }

    fn log(&self, plugin_id: &str, level: &str, message: &str) {
        let _ = self.call("Log", vec![json!(plugin_id), json!(level), json!(message)]);
    }

    fn notify(&self, plugin_id: &str, title: &str, body: &str) -> Result<(), String> {
        let note = Note { plugin: plugin_id.to_string(), title: title.to_string(), body: body.to_string() };
        self.notes.try_send(note).map_err(|_| "Relay is closing".to_string())
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding, as Go's encoding/json writes []byte.
fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let bad = || "bad base64 from relay-core".to_string();
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = B64.iter().position(|&b| b == c).ok_or_else(bad)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// Where the sockets go: the app dir, unless its path is too long for a
/// Unix socket (104 bytes on macOS), then the user's own temp dir (0700 on
/// macOS), so a long home folder doesn't stop plugins.
fn socket_base(app_dir: &std::path::Path) -> PathBuf {
    // <base>/run/<pid>/<n>.plugin.sock, with room for a long pid and count.
    const ROOM: usize = "/run/4294967295/9999.plugin.sock".len();
    if app_dir.as_os_str().len() + ROOM < 100 {
        app_dir.to_path_buf()
    } else {
        std::env::temp_dir().join("relay-plugins")
    }
}

/// The plugins running now.
#[derive(Default)]
pub struct Running {
    /// The app dir, from relay-core; plugins are in its `plugins` folder.
    pub app_dir: Option<PathBuf>,
    run: Option<Arc<RunDir>>,
    plugins: BTreeMap<String, Arc<Plugin>>,
    starting: BTreeSet<String>,
    /// Why a plugin that's on isn't running.
    pub errors: BTreeMap<String, String>,
    notes: Option<async_channel::Sender<Note>>,
}

impl Running {
    pub fn is_running(&self, id: &str) -> bool {
        self.plugins.contains_key(id)
    }
}

impl Relay {
    /// Once relay-core is up: find the app dir, load the installed plugins,
    /// and show their notifications.
    pub(crate) fn start_plugin_host(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let (tx, rx) = async_channel::unbounded::<Note>();
        self.plugin_host.notes = Some(tx);
        cx.spawn(async move |this, cx| {
            while let Ok(n) = rx.recv().await {
                this.update(cx, |this, cx| {
                    let name = plugins::catalog().get(&n.plugin).map(|p| p.manifest.name.clone()).unwrap_or(n.plugin);
                    let text = if n.body.is_empty() { format!("{name}: {}", n.title) } else { format!("{name}: {} — {}", n.title, n.body) };
                    this.toast(text, false, false, cx);
                })
                .ok();
            }
        })
        .detach();
        let dir = core.get::<String>("PluginHostService.Dir", vec![]);
        cx.spawn(async move |this, cx| {
            let dir = match dir.await {
                Ok(d) if !d.is_empty() => PathBuf::from(d),
                _ => return,
            };
            let errors = cx.background_executor().spawn({
                let dir = dir.join("plugins");
                async move { plugins::load_installed(&dir) }
            });
            let errors = errors.await;
            this.update(cx, |this, cx| {
                for e in errors {
                    this.toast(format!("A plugin didn't load: {e}"), true, true, cx);
                }
                this.plugin_host.app_dir = Some(dir);
                if let Some(state) = &this.plugin_state {
                    plugins::apply(state);
                }
                this.ensure_plugin_forms(cx);
                this.sync_plugins(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Starts the plugins that are on and stops the ones that aren't.
    pub(crate) fn sync_plugins(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(core), Some(dir)) = (&self.plugin_state, self.plane.core.clone(), self.plugin_host.app_dir.clone())
        else {
            return;
        };
        if self.plugin_host.run.is_none() {
            match RunDir::create(&socket_base(&dir)) {
                Ok(r) => self.plugin_host.run = Some(Arc::new(r)),
                Err(e) => {
                    self.toast(format!("Plugins can't run: {e}"), true, true, cx);
                    return;
                }
            }
        }
        let host = &mut self.plugin_host;
        // Stop what's off, and notice what died.
        let reg = plugins::registry();
        let wanted: BTreeMap<String, (PathBuf, relay_plugin::manifest::Manifest)> = reg
            .plugins()
            .iter()
            .filter(|p| !p.builtin && p.disabled.is_none())
            .filter_map(|p| Some((p.manifest.id.clone(), (p.dir.as_ref()?.join(p.manifest.exec.as_ref()?), p.manifest.clone()))))
            .collect();
        drop(reg);
        host.plugins.retain(|id, _| wanted.contains_key(id));
        host.errors.retain(|id, _| wanted.contains_key(id));
        let Some(run) = host.run.clone() else { return };
        let Some(notes) = host.notes.clone() else { return };
        for (id, (exec, manifest)) in wanted {
            if host.plugins.contains_key(&id) || host.starting.contains(&id) || host.errors.contains_key(&id) {
                continue;
            }
            host.starting.insert(id.clone());
            let settings = Value::Object(state.settings_for(&manifest));
            let bridge: Arc<dyn process::Core> = Arc::new(Bridge { core: core.clone(), notes: notes.clone() });
            let run = run.clone();
            let start = cx.background_executor().spawn(async move {
                let (plugin, events) = Plugin::start(&exec, &manifest, plugins::RELAY_VERSION, &run, bridge)?;
                // Its settings first, before anything else reaches it.
                let _ = plugin.call_blocking(SETTINGS_METHOD, vec![settings]);
                Ok::<_, String>((plugin, events))
            });
            cx.spawn(async move |this, cx| {
                let started = start.await;
                this.update(cx, |this, cx| {
                    this.plugin_host.starting.remove(&id);
                    match started {
                        Ok((plugin, events)) => {
                            // Turned off while it was starting: drop it.
                            if !plugins::enabled(&id) {
                                return;
                            }
                            this.watch_plugin(&id, &plugin, cx);
                            this.plugin_host.plugins.insert(id.clone(), plugin);
                            this.forward_events(id, events, cx);
                        }
                        Err(e) => {
                            this.plugin_host.errors.insert(id, e);
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Notices a plugin that exits on its own, and asks to restart it. A
    /// plugin Relay stops is dropped, which ends the watch.
    fn watch_plugin(&mut self, id: &str, plugin: &Arc<Plugin>, cx: &mut Context<Self>) {
        let weak = Arc::downgrade(plugin);
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                match weak.upgrade() {
                    None => return,
                    Some(p) if p.alive() => continue,
                    Some(p) => {
                        this.update(cx, |this, cx| this.plugin_crashed(&id, &p, cx)).ok();
                        return;
                    }
                }
            }
        })
        .detach();
    }

    fn plugin_crashed(&mut self, id: &str, plugin: &Arc<Plugin>, cx: &mut Context<Self>) {
        // Only the instance that's running now: not one already replaced.
        if !self.plugin_host.plugins.get(id).is_some_and(|p| Arc::ptr_eq(p, plugin)) {
            return;
        }
        self.plugin_host.plugins.remove(id);
        self.plugin_host.errors.insert(id.to_string(), "it stopped unexpectedly.".into());
        let name = plugins::catalog().get(id).map(|p| p.manifest.name.clone()).unwrap_or_else(|| id.to_string());
        self.toasts.ask(format!("The {name} plugin stopped unexpectedly."), Action::RestartPlugin(id.to_string()), Instant::now());
        cx.notify();
    }

    /// Starts a plugin again after it stopped or failed to start.
    pub(crate) fn restart_plugin(&mut self, id: &str, cx: &mut Context<Self>) {
        self.toasts.answered(&Action::RestartPlugin(id.to_string()));
        self.plugin_host.errors.remove(id);
        self.sync_plugins(cx);
        cx.notify();
    }

    /// Runs a plugin's command (⌘K). A text reply is shown as a toast.
    pub(crate) fn call_plugin(&mut self, id: &str, method: &str, cx: &mut Context<Self>) {
        let name = plugins::catalog().get(id).map(|p| p.manifest.name.clone()).unwrap_or_else(|| id.to_string());
        let Some(p) = self.plugin_host.plugins.get(id) else {
            let why = self.plugin_host.errors.get(id).cloned().unwrap_or_else(|| "it's still starting.".into());
            self.toast(format!("The {name} plugin isn't running: {why}"), true, false, cx);
            return;
        };
        let call = p.call(method, vec![]);
        let call = cx.background_executor().spawn(call);
        cx.spawn(async move |this, cx| {
            let r = call.await;
            this.update(cx, |this, cx| match r {
                Ok(Value::String(text)) if !text.trim().is_empty() => this.toast(format!("{name}: {text}"), false, false, cx),
                Ok(_) => {}
                Err(e) => this.toast(format!("{name}: {e}"), true, false, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Passes a plugin's events to the running plugins that listen to them.
    fn forward_events(&mut self, from: String, events: process::Events, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok((name, data)) = events.recv().await {
                let calls = this
                    .update(cx, |this, _| {
                        let reg = plugins::registry();
                        this.plugin_host
                            .plugins
                            .iter()
                            .filter(|(id, _)| **id != from)
                            .filter(|(id, _)| reg.get(id).is_some_and(|p| p.manifest.listens.contains(&name)))
                            .map(|(_, p)| p.call(EVENT_METHOD, vec![json!(name), data.clone()]))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                for call in calls {
                    cx.background_executor().spawn(call).detach();
                }
            }
        })
        .detach();
    }

    /// Sends a running plugin its settings again, after the user changed them.
    pub(crate) fn push_plugin_settings(&self, id: &str, cx: &mut Context<Self>) {
        let (Some(state), Some(p)) = (&self.plugin_state, self.plugin_host.plugins.get(id)) else { return };
        let Some(loaded) = plugins::catalog().get(id) else { return };
        let call = p.call(SETTINGS_METHOD, vec![Value::Object(state.settings_for(&loaded.manifest))]);
        cx.background_executor().spawn(call).detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_app_dirs_put_sockets_elsewhere() {
        let short = std::path::Path::new("/Users/a/Library/Application Support/relay");
        assert_eq!(socket_base(short), short);
        let long = PathBuf::from(format!("/Users/{}/Library/Application Support/relay", "x".repeat(40)));
        assert_eq!(socket_base(&long), std::env::temp_dir().join("relay-plugins"));
    }

    #[test]
    fn base64_matches_go() {
        // encoding/json's []byte: standard alphabet, padded.
        for (raw, enc) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("hello?>", "aGVsbG8/Pg==")] {
            assert_eq!(base64_encode(raw.as_bytes()), enc);
            assert_eq!(base64_decode(enc).unwrap(), raw.as_bytes());
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&all)).unwrap(), all);
        assert!(base64_decode("a b").is_err());
    }

    #[test]
    fn block_on_waits_for_another_thread() {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            tx.send_blocking(7).unwrap();
        });
        assert_eq!(block_on(rx.recv()).unwrap(), 7);
    }
}
