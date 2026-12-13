//! The plugins the app ships with (design/plugins-native.md §6), loaded once.

use std::sync::OnceLock;

use relay_plugin::registry::{Registry, Route as PluginRoute};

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

pub fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(|| {
        let mut reg = Registry::new();
        for json in BUILTIN {
            // A built-in that doesn't load is a bug, caught by the tests below.
            let _ = reg.add_json(json, true, RELAY_VERSION);
        }
        reg.resolve();
        reg
    })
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
    fn every_builtin_loads_enabled() {
        let plugins = registry().plugins();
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
