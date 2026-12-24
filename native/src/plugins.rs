//! The plugins: the ones the app ships with (design/plugins-native.md §6),
//! those installed in the app dir's `plugins` folder, and what the user
//! chose: which are on, how they're linked, and their settings. The choices
//! and the flow editor's layout are saved through PrefsService.GetPlugins /
//! SetPlugins (vault-encrypted by relay-core).
//!
//! A plugin found in the plugins folder starts off: it runs only once the
//! user turns it on in Settings → Plugins, which lists what it may use. One
//! installed from the index is turned on by the install itself, after the
//! user agreed to what it may use (plugin_store.rs).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{OnceLock, RwLock, RwLockReadGuard};

use relay_plugin::manifest::{Command, Manifest, Permission, Setting, SettingKind};
use relay_plugin::registry::{Choices, Registry, Route as PluginRoute};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Route;

/// Built-in manifests, in load order.
const BUILTIN: [&str; 4] = [
    include_str!("../plugins/relay.plane/manifest.json"),
    include_str!("../plugins/relay.devto/manifest.json"),
    include_str!("../plugins/relay.buffer/manifest.json"),
    include_str!("../plugins/relay.terminal/manifest.json"),
];

/// The app's version (build/config.yml, by build.rs), which manifests'
/// min_relay is compared with.
pub const RELAY_VERSION: &str = env!("RELAY_APP_VERSION");

/// What's saved: the choices, settings, and where each node sits in the
/// flow editor.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Built-ins turned off, and links. Installed plugins' ids never stay
    /// in `off`: they're off unless in `on`.
    #[serde(flatten)]
    pub choices: Choices,
    /// Installed plugins the user turned on.
    pub on: BTreeSet<String>,
    /// Plugin id → setting key → value, for every kind but secrets, which
    /// are in the keychain.
    pub settings: BTreeMap<String, BTreeMap<String, Value>>,
    /// Plugin id → the node's top-left corner in the editor.
    pub positions: BTreeMap<String, [f32; 2]>,
    /// The newest plugin index seen: an older one is refused.
    pub index_seq: u64,
    /// Plugins installed from the index: the version and the sha256 their
    /// binary must still have to run.
    pub installed: BTreeMap<String, relay_plugin::index::Installed>,
}

impl State {
    /// The choices the registry resolves with: installed plugins are off
    /// until turned on.
    pub fn effective(&self, catalog: &Registry) -> Choices {
        let mut c = self.choices.clone();
        for p in catalog.plugins().iter().filter(|p| !p.builtin) {
            if self.on.contains(&p.manifest.id) {
                c.off.remove(&p.manifest.id);
            } else {
                c.off.insert(p.manifest.id.clone());
            }
        }
        c
    }

    /// Whether the user has a plugin on (whether or not it can run).
    pub fn wants(&self, id: &str) -> bool {
        match catalog().get(id) {
            Some(p) if !p.builtin => self.on.contains(id),
            _ => !self.choices.off.contains(id),
        }
    }

    /// Records the manifest of plugins installed before it was kept, as
    /// found at this launch. True if anything changed.
    pub fn adopt_manifests(&mut self, catalog: &Registry) -> bool {
        let mut changed = false;
        for (id, record) in &mut self.installed {
            if record.manifest.is_none()
                && let Some(p) = catalog.get(id).filter(|p| !p.builtin && p.manifest.version == record.version)
            {
                record.manifest = serde_json::to_value(&p.manifest).ok();
                changed |= record.manifest.is_some();
            }
        }
        changed
    }

    /// Turns a plugin on or off.
    pub fn toggle(&mut self, id: &str) {
        let builtin = catalog().get(id).is_none_or(|p| p.builtin);
        let set = if builtin { &mut self.choices.off } else { &mut self.on };
        if !set.remove(id) {
            set.insert(id.to_string());
        }
    }

    /// A plugin's settings, defaults filled in: what it's sent.
    pub fn settings_for(&self, m: &Manifest) -> serde_json::Map<String, Value> {
        let saved = self.settings.get(&m.id);
        m.contributes
            .settings
            .iter()
            .filter(|s| s.kind != SettingKind::Secret)
            .map(|s| {
                let v = saved.and_then(|v| v.get(&s.key)).cloned().filter(|v| valid(s, v));
                (s.key.clone(), v.or_else(|| s.default.clone()).unwrap_or(Value::Null))
            })
            .collect()
    }
}

/// Whether a value fits a setting.
pub fn valid(s: &Setting, v: &Value) -> bool {
    match s.kind {
        SettingKind::Bool => v.is_boolean(),
        SettingKind::String => v.is_string(),
        SettingKind::Choice => v.as_str().is_some_and(|c| s.choices.iter().any(|x| x == c)),
        SettingKind::Secret => false,
    }
}

/// Whether a plugin is handed an event: it listens for it, and for Plane's
/// events (which carry the board) an installed one also needs `locked_data`.
pub fn may_hear(m: &Manifest, builtin: bool, event: &str) -> bool {
    m.listens.iter().any(|e| e == event) && (builtin || !event.starts_with("plane:") || m.permissions.contains(&Permission::LockedData))
}

/// Whether a plugin may hold Plane data, so its prompts count as Plane
/// content (relay-core then keeps private projects to a private provider):
/// it may read locked data, listens to Plane's events, or needs something
/// the Plane plugin provides.
pub fn may_see_plane(m: &Manifest) -> bool {
    let plane = catalog().get("relay.plane").map(|p| p.manifest.provides.clone()).unwrap_or_default();
    m.permissions.contains(&Permission::LockedData)
        || m.listens.iter().any(|e| e.starts_with("plane:"))
        || m.requires.iter().any(|r| plane.contains(&r.capability))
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

static CATALOG: RwLock<Option<&'static Registry>> = RwLock::new(None);

/// The built-ins plus what's installed, before any choice. Each load
/// replaces it with a new one that's never freed (a few KB per install), so
/// manifests can still be borrowed for the app's lifetime.
pub fn catalog() -> &'static Registry {
    CATALOG.read().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(base)
}

/// Loads the plugins installed in `dir` (one folder each, with its
/// manifest.json): at launch, and again after an install or a removal, so
/// no restart is needed. Returns what couldn't load.
pub fn load_installed(dir: &Path) -> Vec<String> {
    let mut reg = base().clone();
    let errors = reg.load_dir(dir, RELAY_VERSION);
    let reg: &'static Registry = Box::leak(Box::new(reg));
    *CATALOG.write().unwrap_or_else(|e| e.into_inner()) = Some(reg);
    // Installed plugins are off until `apply` says otherwise.
    let mut live = live().write().unwrap_or_else(|e| e.into_inner());
    let mut choices = live.choices().clone();
    choices.off.extend(reg.plugins().iter().filter(|p| !p.builtin).map(|p| p.manifest.id.clone()));
    *live = reg.clone();
    live.set_choices(choices);
    live.resolve();
    errors
}

/// Whether a plugin's manifest adds what Relay only reads at launch (views,
/// sidebar entries, keyboard shortcuts), so it takes a restart to show.
pub fn needs_restart(m: &Manifest) -> bool {
    let c = &m.contributes;
    !c.views.is_empty() || !c.sidebar.is_empty() || !c.keybindings.is_empty()
}

fn live() -> &'static RwLock<Registry> {
    static LIVE: OnceLock<RwLock<Registry>> = OnceLock::new();
    LIVE.get_or_init(|| RwLock::new(catalog().clone()))
}

/// The plugins with the user's choices applied.
pub fn registry() -> RwLockReadGuard<'static, Registry> {
    live().read().unwrap_or_else(|e| e.into_inner())
}

/// Applies the user's choices: plugins on and off, and links.
pub fn apply(state: &State) {
    let mut reg = live().write().unwrap_or_else(|e| e.into_inner());
    reg.set_choices(state.effective(catalog()));
    reg.resolve();
}

/// Commands of the enabled built-ins, in load order. Installed plugins'
/// commands need the plugin running, so they aren't offered yet.
pub fn commands() -> Vec<&'static Command> {
    base()
        .plugins()
        .iter()
        .filter(|p| enabled(&p.manifest.id))
        .flat_map(|p| p.manifest.contributes.commands.iter())
        .collect()
}

/// Commands of the installed plugins that are on and call a method of
/// theirs, with the plugin's id, in load order.
pub fn installed_commands() -> Vec<(&'static str, &'static Command)> {
    catalog()
        .plugins()
        .iter()
        .filter(|p| !p.builtin && enabled(&p.manifest.id))
        .flat_map(|p| p.manifest.contributes.commands.iter().filter(|c| c.call.is_some()).map(move |c| (p.manifest.id.as_str(), c)))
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

/// The built-in views that call a service some plugin may serve: installing,
/// updating or removing that plugin changes what the view shows.
const VIEW_SERVICES: &[(&str, &str)] = &[("timeline", "CalendarService"), ("posts", "LeakCheckService")];

/// The views a plugin's install or removal changes.
pub fn views_changed_by(m: &Manifest) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = VIEW_SERVICES.iter().filter(|(_, s)| m.services.iter().any(|x| x == s)).map(|(v, _)| *v).collect();
    out.dedup();
    out
}

/// Whether a plugin with its own process claims `service` (on or off), so
/// relay-core's own copy must stay quiet. relay-core is told at launch
/// (`RELAY_PLANE_BY_PLUGIN` for PlaneService).
pub fn exec_serves(reg: &Registry, service: &str) -> bool {
    reg.plugins().iter().any(|p| !p.manifest.legacy_core && p.manifest.services.iter().any(|s| s == service))
}

/// The plugin with its own process that serves `method`, if it's on.
pub fn serving_plugin(method: &str) -> Option<String> {
    match registry().route(method) {
        PluginRoute::Plugin(id) => Some(id),
        _ => None,
    }
}

/// Whether the app may send `method` to relay-core: the core's own
/// services, and services of enabled built-in plugins relay-core still serves.
/// Methods no manifest claims yet (TerminalService, …) still go through.
pub fn check_core_call(method: &str) -> Result<(), String> {
    match registry().route(method) {
        PluginRoute::Core | PluginRoute::LegacyCore(_) | PluginRoute::Unknown => Ok(()),
        PluginRoute::Plugin(id) => Err(format!("{method}: the {id} plugin isn't running")),
        PluginRoute::Disabled { id, reason } => Err(format!("{method}: the {id} plugin is off ({reason})")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn installs_and_removals_reload_without_a_restart() {
        let dir = std::env::temp_dir().join(format!("relay-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let one = dir.join("x.reload");
        std::fs::create_dir_all(&one).unwrap();
        std::fs::write(
            one.join("manifest.json"),
            r#"{"id":"x.reload","name":"Reload","publisher":"X","version":"0.1.0","min_relay":"0.0.0","exec":"x","permissions":[]}"#,
        )
        .unwrap();
        assert!(super::load_installed(&dir).is_empty());
        assert!(super::catalog().get("x.reload").is_some());
        // Off until the user's choices say otherwise.
        assert!(!super::enabled("x.reload"));
        let mut state = super::State::default();
        state.on.insert("x.reload".into());
        super::apply(&state);
        assert!(super::enabled("x.reload"));
        std::fs::remove_dir_all(&one).unwrap();
        super::load_installed(&dir);
        assert!(super::catalog().get("x.reload").is_none() && !super::enabled("x.reload"));
        // The built-ins are still there.
        assert!(super::catalog().get("relay.devto").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugins_mark_the_views_they_change() {
        let m = |services: &str| relay_plugin::manifest::Manifest::parse(&format!(
            r#"{{"id":"x.v","name":"V","publisher":"X","version":"0.1.0","min_relay":"0.0.0","exec":"x","services":{services}}}"#
        ))
        .unwrap();
        assert_eq!(super::views_changed_by(&m(r#"["CalendarService"]"#)), ["timeline"]);
        assert_eq!(super::views_changed_by(&m(r#"["LeakCheckService"]"#)), ["posts"]);
        assert!(super::views_changed_by(&m(r#"["DiscordService"]"#)).is_empty());
    }

    #[test]
    fn only_launch_time_parts_need_a_restart() {
        let m = |c: &str| relay_plugin::manifest::Manifest::parse(&format!(
            r#"{{"id":"x.r","name":"R","publisher":"X","version":"0.1.0","min_relay":"0.0.0","exec":"x","contributes":{c}}}"#
        ));
        let plain = m(r#"{"settings":[{"key":"k","title":"K","kind":"string"}],"commands":[{"id":"c","title":"C","call":"S.M"}]}"#);
        assert!(!super::needs_restart(&plain.unwrap()));
        let keys = m(r#"{"keybindings":[{"command":"c","keys":"cmd-shift-y"}],"commands":[{"id":"c","title":"C","call":"S.M"}]}"#);
        assert!(super::needs_restart(&keys.unwrap()));
    }


    #[test]
    fn the_version_is_relays() {
        let config = include_str!("../../build/config.yml");
        assert!(config.contains(&format!("version: \"{RELAY_VERSION}\"")), "RELAY_VERSION {RELAY_VERSION} isn't build/config.yml's");
        assert!(relay_plugin::manifest::parse_version(RELAY_VERSION).is_some_and(|v| v > (0, 0, 0)));
    }
    use super::*;

    /// Every service relay-core registers is either the core's or claimed by
    /// a built-in, so no installed plugin can take one over.
    #[test]
    fn no_installed_plugin_can_claim_a_relay_core_service() {
        let services = include_str!("../../services.go");
        let named = &services[services.find("func (s *services) named()").unwrap()..];
        let core = include_str!("../../core.go");
        let names: Vec<&str> = named
            .lines()
            .filter_map(|l| l.trim().strip_prefix('"')?.split_once("\":").map(|(n, _)| n))
            .chain(core.split("srv.Register(\"").skip(1).filter_map(|s| s.split('"').next()))
            .collect();
        assert!(names.contains(&"PluginHostService") && names.contains(&"SettingsService"), "{names:?}");
        for name in names {
            let claimed = base().plugins().iter().any(|p| p.manifest.services.iter().any(|s| s == name));
            assert!(claimed || relay_plugin::registry::CORE_SERVICES.contains(&name), "{name} can be claimed");
        }
    }

    #[test]
    fn plane_is_served_by_its_plugin() {
        assert!(exec_serves(catalog(), "PlaneService"));
        assert!(exec_serves(catalog(), "ShipLogService"));
        assert!(exec_serves(catalog(), "PostService"));
        assert!(!exec_serves(catalog(), "SettingsService"));
        assert!(!exec_serves(catalog(), "TerminalService"), "no plugin claims it");
    }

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
    fn an_older_install_record_takes_the_manifest_once() {
        let m = Manifest::parse(r#"{"id":"acme.old","name":"Old","publisher":"Acme","version":"1.0.0","min_relay":"0.1.0","exec":"bin/x"}"#).unwrap();
        let mut reg = Registry::new();
        reg.add_json(&serde_json::to_string(&m).unwrap(), false, RELAY_VERSION).unwrap();
        let mut state = State::default();
        state.installed.insert("acme.old".into(), relay_plugin::index::Installed { version: "1.0.0".into(), ..Default::default() });
        assert!(state.adopt_manifests(&reg));
        assert!(!state.adopt_manifests(&reg));
        let mut edited = m.clone();
        edited.listens.push("plane:snapshot".into());
        assert!(relay_plugin::index::verify_manifest(&m, &state.installed["acme.old"]).is_ok());
        assert!(relay_plugin::index::verify_manifest(&edited, &state.installed["acme.old"]).is_err());
    }

    #[test]
    fn installed_plugins_start_off() {
        let mut cat = base().clone();
        cat.add_json(
            r#"{"id":"acme.notes","name":"Notes","publisher":"Acme","version":"1.0.0","min_relay":"0.0.0","exec":"notes",
                "contributes":{"settings":[{"key":"mode","title":"Mode","kind":"choice","choices":["a","b"],"default":"a"},
                {"key":"token","title":"Token","kind":"secret"},{"key":"loud","title":"Loud","kind":"bool"}]}}"#,
            false,
            RELAY_VERSION,
        )
        .unwrap();
        let mut st = State::default();
        assert!(st.effective(&cat).off.contains("acme.notes"));
        assert!(!st.effective(&cat).off.contains("relay.plane"));
        st.on.insert("acme.notes".into());
        assert!(!st.effective(&cat).off.contains("acme.notes"));

        let m = &cat.get("acme.notes").unwrap().manifest;
        st.settings.insert("acme.notes".into(), BTreeMap::from([("mode".into(), Value::from("zzz")), ("loud".into(), Value::from(true))]));
        let got = st.settings_for(m);
        // A value that no longer fits falls back to the default; secrets aren't sent.
        assert_eq!(got["mode"], "a");
        assert_eq!(got["loud"], true);
        assert!(!got.contains_key("token"));
    }

    #[test]
    fn builtin_events_are_reserved() {
        for p in base().plugins() {
            for e in &p.manifest.emits {
                assert!(relay_plugin::manifest::reserved_event(e), "add {e}'s area to RESERVED_EVENT_AREAS");
            }
        }
    }

    #[test]
    fn plane_events_need_locked_data() {
        let m = |extra: &str| {
            Manifest::parse(&format!(
                r#"{{"id":"acme.x","name":"X","publisher":"Acme","version":"1.0.0","min_relay":"0.0.0","exec":"x","listens":["plane:snapshot","devto:draft"]{extra}}}"#
            ))
            .unwrap()
        };
        assert!(!may_hear(&m(""), false, "plane:snapshot"));
        assert!(may_hear(&m(""), false, "devto:draft"));
        assert!(!may_hear(&m(""), false, "buffer:failed"), "not listened to");
        assert!(may_hear(&m(r#","permissions":["locked_data"]"#), false, "plane:snapshot"));
        assert!(may_hear(&m(""), true, "plane:snapshot"), "built-ins ship with Relay");
    }

    #[test]
    fn plane_reach() {
        let m = |extra: &str| {
            Manifest::parse(&format!(
                r#"{{"id":"acme.x","name":"X","publisher":"Acme","version":"1.0.0","min_relay":"0.0.0","exec":"x"{extra}}}"#
            ))
            .unwrap()
        };
        assert!(!may_see_plane(&m("")));
        assert!(may_see_plane(&m(r#","permissions":["locked_data"]"#)));
        assert!(may_see_plane(&m(r#","listens":["plane:snapshot"]"#)));
        assert!(may_see_plane(&m(r#","requires":[{"capability":"plane-items"}]"#)));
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
        // Plane is its plugin's now, which isn't running in tests.
        assert!(check_core_call("PlaneService.Snapshot").unwrap_err().contains("relay.plane"));
        assert_eq!(check_core_call("PrefsService.Get"), Ok(()));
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
