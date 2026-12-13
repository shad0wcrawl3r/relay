//! The plugins the app ships with (design/plugins-native.md §6), and what
//! the user chose: which are off and how they're linked. The choices and
//! the flow editor's layout are saved through PrefsService.GetPlugins /
//! SetPlugins (vault-encrypted by relay-core).

use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock, RwLockReadGuard};

use relay_plugin::manifest::Command;
use relay_plugin::registry::{Choices, Registry, Route as PluginRoute};
use serde::{Deserialize, Serialize};

use crate::Route;

/// Built-in manifests, in load order.
const BUILTIN: [&str; 4] = [
    include_str!("../plugins/relay.plane/manifest.json"),
    include_str!("../plugins/relay.devto/manifest.json"),
    include_str!("../plugins/relay.buffer/manifest.json"),
    include_str!("../plugins/relay.terminal/manifest.json"),
];

/// The app's version, which manifests' min_relay is compared with.
pub const RELAY_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What's saved: the choices, and where each node sits in the flow editor.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(flatten)]
    pub choices: Choices,
    /// Plugin id → the node's top-left corner in the editor.
    pub positions: BTreeMap<String, [f32; 2]>,
}

/// The built-ins as loaded, before any choice: manifests never change after,
/// so their text can be borrowed for the app's lifetime.
fn base() -> &'static Registry {
    static BASE: OnceLock<Registry> = OnceLock::new();
    BASE.get_or_init(|| {
        let mut reg = Registry::new();
        for json in BUILTIN {
            // A built-in that doesn't load is a bug, caught by the tests below.
            let _ = reg.add_json(json, true, RELAY_VERSION);
        }
        reg.resolve();
        reg
    })
}

fn live() -> &'static RwLock<Registry> {
    static LIVE: OnceLock<RwLock<Registry>> = OnceLock::new();
    LIVE.get_or_init(|| RwLock::new(base().clone()))
}

/// The plugins with the user's choices applied.
pub fn registry() -> RwLockReadGuard<'static, Registry> {
    live().read().unwrap_or_else(|e| e.into_inner())
}

/// Applies new choices: turned-off plugins and links.
pub fn apply(choices: &Choices) {
    let mut reg = live().write().unwrap_or_else(|e| e.into_inner());
    reg.set_choices(choices.clone());
    reg.resolve();
}

/// Commands of the enabled plugins, in load order.
pub fn commands() -> Vec<&'static Command> {
    base()
        .plugins()
        .iter()
        .filter(|p| enabled(&p.manifest.id))
        .flat_map(|p| p.manifest.contributes.commands.iter())
        .collect()
}

/// Whether a built-in plugin is loaded and on.
pub fn enabled(id: &str) -> bool {
    registry().get(id).is_some_and(|p| p.disabled.is_none())
}

/// The app view a manifest's view id opens.
pub fn route_for_view(view: &str) -> Option<Route> {
    Some(match view {
        "attention" => Route::Attention,
        "posts" => Route::Posts,
        "buffer" => Route::Buffer,
        "timeline" => Route::Timeline,
        "terminal" => Route::Terminal,
        _ => return None,
    })
}

/// Whether the app may send `method` to relay-core: the core's own
/// services, and services of enabled built-in plugins relay-core still serves.
/// Methods no manifest claims yet (TerminalService, …) still go through.
pub fn check_core_call(method: &str) -> Result<(), String> {
    match registry().route(method) {
        PluginRoute::Core | PluginRoute::LegacyCore(_) | PluginRoute::Unknown => Ok(()),
        PluginRoute::Plugin(id) => Err(format!("{method} is served by the {id} plugin, which the app can't run yet")),
        PluginRoute::Disabled { id, reason } => Err(format!("{method}: the {id} plugin is off ({reason})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_flat() {
        let mut st = State::default();
        st.choices.off.insert("relay.buffer".into());
        st.choices.set_link("relay.buffer", "articles", None);
        st.positions.insert("relay.plane".into(), [10., 20.]);
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(v["off"][0], "relay.buffer");
        assert_eq!(serde_json::from_value::<State>(v).unwrap(), st);
        assert_eq!(serde_json::from_str::<State>("{}").unwrap(), State::default());
    }

    #[test]
    fn every_builtin_loads_enabled() {
        let reg = registry();
        let plugins = reg.plugins();
        assert_eq!(plugins.len(), 4);
        for p in plugins {
            assert_eq!(p.disabled, None, "{} is off", p.manifest.id);
        }
    }

    #[test]
    fn core_calls_allowed() {
        assert_eq!(check_core_call("PlaneService.Snapshot"), Ok(()));
        assert_eq!(check_core_call("SettingsService.Get"), Ok(()));
        assert_eq!(check_core_call("TerminalService.List"), Ok(()));
    }

    #[test]
    fn every_view_command_has_a_route() {
        for c in registry().commands() {
            if let Some(v) = c.view.as_deref().filter(|v| *v != "board") {
                assert!(route_for_view(v).is_some(), "no route for view {v}");
            }
        }
    }
}
