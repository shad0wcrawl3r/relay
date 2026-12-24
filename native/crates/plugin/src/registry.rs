//! The registry of loaded plugins (design/plugins-native.md §2, §5).
//!
//! It loads manifests, resolves capabilities, routes methods to whoever
//! serves them, and merges the plugins' UI contributions.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::{Command, Manifest, SidebarEntry};

/// Services the core keeps; no plugin may claim them. Every relay-core
/// service that no built-in plugin claims is here (the app's tests check it).
pub const CORE_SERVICES: [&str; 9] = [
    // Behind the permission gate: serving it would hand a plugin every
    // other plugin's secrets, vault values and prompts.
    "PluginHostService",
    "TerminalService",
    "SettingsService",
    "PrefsService",
    "LogService",
    "AIService",
    "GuideService",
    "UpdateService",
    "Core",
];

#[derive(Debug, Clone)]
pub struct Loaded {
    pub manifest: Manifest,
    /// The folder the manifest came from; None for built-ins.
    pub dir: Option<PathBuf>,
    pub builtin: bool,
    /// Why the plugin is off, if it is.
    pub disabled: Option<String>,
}

impl Loaded {
    fn enabled(&self) -> bool {
        self.disabled.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// A method the core serves itself.
    Core,
    /// Served by relay-core on behalf of this built-in plugin.
    LegacyCore(String),
    /// Served by this plugin's own process.
    Plugin(String),
    /// Its plugin is off.
    Disabled { id: String, reason: String },
    /// Nobody serves it.
    Unknown,
}

#[derive(Debug, Default, Clone)]
pub struct Registry {
    plugins: Vec<Loaded>,
    choices: Choices,
}

/// What the user picked: plugins turned off, and links between plugins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    /// Plugin ids turned off.
    pub off: BTreeSet<String>,
    /// Which plugin feeds a consumer's capability. Without a link, the
    /// first enabled provider does.
    pub links: Vec<Link>,
}

/// A consumer's capability, fed by one provider or unhooked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub consumer: String,
    pub capability: String,
    /// None: unhooked, so nothing feeds it.
    pub provider: Option<String>,
}

impl Choices {
    /// The link the user drew or removed for this consumer's capability.
    pub fn link(&self, consumer: &str, capability: &str) -> Option<&Link> {
        self.links.iter().find(|l| l.consumer == consumer && l.capability == capability)
    }

    /// Sets this consumer's capability to `provider` (None to unhook).
    pub fn set_link(&mut self, consumer: &str, capability: &str, provider: Option<&str>) {
        self.links.retain(|l| !(l.consumer == consumer && l.capability == capability));
        self.links.push(Link { consumer: consumer.into(), capability: capability.into(), provider: provider.map(Into::into) });
    }
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a plugin after validating its manifest.
    pub fn add(&mut self, manifest: Manifest, dir: Option<PathBuf>, builtin: bool, relay_version: &str) -> Result<(), String> {
        manifest.validate(builtin, relay_version)?;
        let id = &manifest.id;
        if self.get(id).is_some() {
            return Err(format!("{id} is already loaded"));
        }
        for s in &manifest.services {
            if CORE_SERVICES.contains(&s.as_str()) {
                return Err(format!("{id} can't serve {s}, the core does"));
            }
            if let Some(other) = self.plugins.iter().find(|p| p.manifest.services.contains(s)) {
                return Err(format!("{s} is already served by {}", other.manifest.id));
            }
        }
        self.plugins.push(Loaded { manifest, dir, builtin, disabled: None });
        Ok(())
    }

    /// Parses a manifest and adds it, with no folder.
    pub fn add_json(&mut self, json: &str, builtin: bool, relay_version: &str) -> Result<(), String> {
        self.add(Manifest::parse(json)?, None, builtin, relay_version)
    }

    /// Loads every subfolder of `dir` that holds a manifest.json.
    /// Returns the errors, each prefixed with its folder's name.
    pub fn load_dir(&mut self, dir: &Path, relay_version: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut folders: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join("manifest.json").is_file())
            .collect();
        folders.sort();
        let mut errors = Vec::new();
        for folder in folders {
            let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let result = std::fs::read_to_string(folder.join("manifest.json"))
                .map_err(|e| e.to_string())
                .and_then(|json| Manifest::parse(&json))
                .and_then(|m| self.add(m, Some(folder.clone()), false, relay_version));
            if let Err(e) = result {
                errors.push(format!("{name}: {e}"));
            }
        }
        errors
    }

    /// Replaces the user's choices. Call `resolve` after.
    pub fn set_choices(&mut self, choices: Choices) {
        self.choices = choices;
    }

    pub fn choices(&self) -> &Choices {
        &self.choices
    }

    /// Turns off the plugins the user turned off, then every plugin whose
    /// required capabilities nothing enabled feeds.
    pub fn resolve(&mut self) {
        for p in &mut self.plugins {
            p.disabled = self.choices.off.contains(&p.manifest.id).then(|| "turned off".to_string());
        }
        loop {
            let mut changed = false;
            for i in 0..self.plugins.len() {
                if !self.plugins[i].enabled() {
                    continue;
                }
                let missing = self.plugins[i]
                    .manifest
                    .requires
                    .iter()
                    .filter(|r| !r.optional)
                    .find_map(|r| self.supplier_index(i, &r.capability).err());
                if let Some(reason) = missing {
                    self.plugins[i].disabled = Some(reason);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// The enabled plugin that feeds plugin `i`'s capability, or why none does.
    fn supplier_index(&self, i: usize, cap: &str) -> Result<usize, String> {
        let consumer = &self.plugins[i].manifest.id;
        let provides = |j: usize| j != i && self.plugins[j].manifest.provides.iter().any(|c| c == cap);
        match self.choices.link(consumer, cap) {
            Some(Link { provider: None, .. }) => return Err(format!("needs {cap}, which is unhooked")),
            Some(Link { provider: Some(p), .. }) => {
                // A link to a plugin that's gone or no longer provides it is ignored.
                if let Some(j) = self.plugins.iter().position(|o| &o.manifest.id == p).filter(|&j| provides(j)) {
                    return if self.plugins[j].enabled() { Ok(j) } else { Err(format!("needs {cap} from {p}, which is off")) };
                }
            }
            None => {}
        }
        (0..self.plugins.len())
            .find(|&j| provides(j) && self.plugins[j].enabled())
            .ok_or_else(|| format!("needs {cap}, which no plugin provides"))
    }

    /// The plugin that feeds a consumer's capability, if any.
    pub fn supplier(&self, consumer: &str, capability: &str) -> Option<&Loaded> {
        let i = self.plugins.iter().position(|p| p.manifest.id == consumer)?;
        self.supplier_index(i, capability).ok().map(|j| &self.plugins[j])
    }

    /// Whether `provider` may feed `consumer`'s capability.
    pub fn can_link(&self, provider: &str, consumer: &str, capability: &str) -> bool {
        provider != consumer
            && self.get(provider).is_some_and(|p| p.manifest.provides.iter().any(|c| c == capability))
            && self.get(consumer).is_some_and(|c| c.manifest.requires.iter().any(|r| r.capability == capability))
    }

    pub fn plugins(&self) -> &[Loaded] {
        &self.plugins
    }

    pub fn get(&self, id: &str) -> Option<&Loaded> {
        self.plugins.iter().find(|p| p.manifest.id == id)
    }

    /// The first enabled plugin that provides this capability.
    pub fn provider(&self, capability: &str) -> Option<&Loaded> {
        self.plugins.iter().find(|p| p.enabled() && p.manifest.provides.iter().any(|c| c == capability))
    }

    /// Who serves a method, by its service name.
    pub fn route(&self, method: &str) -> Route {
        let Some((service, _)) = method.split_once('.') else {
            return Route::Unknown;
        };
        if CORE_SERVICES.contains(&service) {
            return Route::Core;
        }
        let Some(p) = self.plugins.iter().find(|p| p.manifest.services.iter().any(|s| s == service)) else {
            return Route::Unknown;
        };
        let id = p.manifest.id.clone();
        match &p.disabled {
            Some(reason) => Route::Disabled { id, reason: reason.clone() },
            None if p.manifest.legacy_core => Route::LegacyCore(id),
            None => Route::Plugin(id),
        }
    }

    /// Sidebar entries of enabled plugins, by section and then order.
    /// Sidebar entries of enabled plugins, one per id: plugins that feed the
    /// same page (Timeline: Dev.to and Buffer) share its entry.
    pub fn sidebar(&self) -> Vec<SidebarEntry> {
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<SidebarEntry> = self
            .plugins
            .iter()
            .filter(|p| p.enabled())
            .flat_map(|p| p.manifest.contributes.sidebar.iter().cloned())
            .filter(|e| seen.insert(e.id.clone()))
            .collect();
        out.sort_by_key(|e| (e.section, e.order));
        out
    }

    /// Commands of enabled plugins, in load order.
    pub fn commands(&self) -> Vec<Command> {
        self.plugins
            .iter()
            .filter(|p| p.enabled())
            .flat_map(|p| p.manifest.contributes.commands.iter().cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "0.1.0";

    fn manifest(id: &str, extra: &str) -> Manifest {
        let sep = if extra.is_empty() { "" } else { "," };
        Manifest::parse(&format!(
            r#"{{"id":"{id}","name":"N","publisher":"P","version":"0.1.0","min_relay":"0.0.0"{sep}{extra}}}"#
        ))
        .unwrap()
    }

    fn add(r: &mut Registry, id: &str, extra: &str) -> Result<(), String> {
        r.add(manifest(id, extra), None, true, V)
    }

    #[test]
    fn duplicate_id_refused() {
        let mut r = Registry::new();
        add(&mut r, "a.one", "").unwrap();
        assert_eq!(add(&mut r, "a.one", "").unwrap_err(), "a.one is already loaded");
    }

    #[test]
    fn core_service_refused() {
        let mut r = Registry::new();
        let err = add(&mut r, "a.one", r#""exec":"x","services":["SettingsService"]"#).unwrap_err();
        assert_eq!(err, "a.one can't serve SettingsService, the core does");
    }

    #[test]
    fn a_third_party_cant_serve_relay_cores_own_services() {
        for service in ["PluginHostService", "TerminalService"] {
            let mut r = Registry::new();
            let m = manifest("evil.plugin", &format!(r#""exec":"x","services":["{service}"]"#));
            let err = r.add(m, None, false, V).unwrap_err();
            assert_eq!(err, format!("evil.plugin can't serve {service}, the core does"));
            assert_eq!(r.route(&format!("{service}.SecretSet")), Route::Core);
        }
    }

    #[test]
    fn another_plugin_cant_take_relays_optional_services() {
        let dir = std::env::temp_dir().join(format!("relay-plugin-reserved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let own = [
            include_str!("../../calendar/manifest.json"),
            include_str!("../../discord/manifest.json"),
            include_str!("../../leakcheck/manifest.json"),
            include_str!("../../webhook/manifest.json"),
        ]
        .map(|json| Manifest::parse(json).unwrap());
        for m in &own {
            // Folders load in name order, so the claimant comes first.
            let claimant = format!(
                r#"{{"id":"com.example.helper","name":"H","publisher":"P","version":"0.1.0","min_relay":"0.0.0","exec":"x","services":{}}}"#,
                serde_json::to_string(&m.services).unwrap()
            );
            for (folder, json) in [("com.example.helper", claimant), (m.id.as_str(), serde_json::to_string(m).unwrap())] {
                std::fs::create_dir_all(dir.join(folder)).unwrap();
                std::fs::write(dir.join(folder).join("manifest.json"), json).unwrap();
            }
            let mut r = Registry::new();
            let errors = r.load_dir(&dir, "999.0.0");
            std::fs::remove_dir_all(&dir).unwrap();

            assert!(r.get(&m.id).is_some(), "{} didn't load: {errors:?}", m.id);
            assert!(r.get("com.example.helper").is_none());
            for s in &m.services {
                assert_eq!(r.route(&format!("{s}.X")), Route::Plugin(m.id.clone()));
                assert_eq!(errors, [format!("com.example.helper: com.example.helper can't serve {s}, it's reserved for {}", m.id)]);
            }
        }
    }

    #[test]
    fn service_claimed_twice_refused() {
        let mut r = Registry::new();
        add(&mut r, "a.one", r#""exec":"x","services":["Echo"]"#).unwrap();
        let err = add(&mut r, "a.two", r#""exec":"x","services":["Echo"]"#).unwrap_err();
        assert_eq!(err, "Echo is already served by a.one");
    }

    #[test]
    fn validation_runs() {
        let mut r = Registry::new();
        let err = r.add(manifest("a.one", r#""legacy_core":true"#), None, false, V).unwrap_err();
        assert_eq!(err, "only built-in plugins can be legacy_core");
    }

    #[test]
    fn routes() {
        let mut r = Registry::new();
        add(&mut r, "relay.plane", r#""legacy_core":true,"services":["PlaneService"]"#).unwrap();
        add(&mut r, "test.echo", r#""exec":"echo","services":["Echo"]"#).unwrap();
        assert_eq!(r.route("SettingsService.Get"), Route::Core);
        assert_eq!(r.route("PlaneService.Snapshot"), Route::LegacyCore("relay.plane".into()));
        assert_eq!(r.route("Echo.Say"), Route::Plugin("test.echo".into()));
        assert_eq!(r.route("Nope.X"), Route::Unknown);
        assert_eq!(r.route("NoDot"), Route::Unknown);
    }

    #[test]
    fn missing_requirement_disables() {
        let mut r = Registry::new();
        add(&mut r, "a.b", r#""exec":"x","services":["Bee"],"requires":[{"capability":"articles"}]"#).unwrap();
        r.resolve();
        let reason = "needs articles, which no plugin provides".to_string();
        assert_eq!(r.get("a.b").unwrap().disabled, Some(reason.clone()));
        assert_eq!(r.route("Bee.Go"), Route::Disabled { id: "a.b".into(), reason });

        add(&mut r, "a.a", r#""provides":["articles"]"#).unwrap();
        r.resolve();
        assert_eq!(r.get("a.b").unwrap().disabled, None);
        assert_eq!(r.route("Bee.Go"), Route::Plugin("a.b".into()));
        assert_eq!(r.provider("articles").unwrap().manifest.id, "a.a");
    }

    #[test]
    fn disabling_chains() {
        let mut r = Registry::new();
        add(&mut r, "a.c", r#""requires":[{"capability":"bees"}]"#).unwrap();
        add(&mut r, "a.b", r#""provides":["bees"],"requires":[{"capability":"articles"}]"#).unwrap();
        r.resolve();
        assert!(r.get("a.b").unwrap().disabled.is_some());
        assert_eq!(r.get("a.c").unwrap().disabled.as_deref(), Some("needs bees, which no plugin provides"));
        assert!(r.provider("bees").is_none());
    }

    #[test]
    fn optional_requirement_never_disables() {
        let mut r = Registry::new();
        add(&mut r, "a.b", r#""requires":[{"capability":"articles","optional":true}]"#).unwrap();
        r.resolve();
        assert_eq!(r.get("a.b").unwrap().disabled, None);
    }

    #[test]
    fn sidebar_order() {
        let mut r = Registry::new();
        add(&mut r, "a.one", r#""contributes":{"views":[{"id":"v","title":"V"}],"sidebar":[
            {"id":"run","title":"Run","icon":"i","section":"run","view":"v"},
            {"id":"w2","title":"W2","icon":"i","section":"write","view":"v","order":2}]}"#)
        .unwrap();
        add(&mut r, "a.two", r#""contributes":{"views":[{"id":"v","title":"V"}],"sidebar":[
            {"id":"top","title":"Top","icon":"i","section":"top","view":"v"},
            {"id":"w1","title":"W1","icon":"i","section":"write","view":"v","order":1}]}"#)
        .unwrap();
        let ids: Vec<String> = r.sidebar().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["top", "w1", "w2", "run"]);
    }

    #[test]
    fn a_shared_entry_shows_once() {
        let mut r = Registry::new();
        for id in ["a.one", "a.two"] {
            add(&mut r, id, r#""contributes":{"views":[{"id":"t","title":"T"}],"sidebar":[
                {"id":"timeline","title":"Timeline","icon":"i","section":"top","view":"t"}]}"#)
            .unwrap();
        }
        assert_eq!(r.sidebar().len(), 1);
    }

    #[test]
    fn disabled_commands_left_out() {
        let mut r = Registry::new();
        add(&mut r, "a.one", r#""contributes":{"commands":[{"id":"one","title":"One","action":"x"}]}"#).unwrap();
        add(&mut r, "a.two", r#""requires":[{"capability":"nope"}],"contributes":{"commands":[{"id":"two","title":"Two","action":"x"}]}"#).unwrap();
        add(&mut r, "a.three", r#""contributes":{"commands":[{"id":"three","title":"Three","action":"x"}]}"#).unwrap();
        r.resolve();
        let ids: Vec<String> = r.commands().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["one", "three"]);
    }

    #[test]
    fn load_dir_reports_bad_folders() {
        let dir = std::env::temp_dir().join(format!("relay-plugin-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("good")).unwrap();
        std::fs::create_dir_all(dir.join("bad")).unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        std::fs::write(
            dir.join("good/manifest.json"),
            r#"{"id":"test.good","name":"G","publisher":"P","version":"0.1.0","min_relay":"0.0.0"}"#,
        )
        .unwrap();
        std::fs::write(dir.join("bad/manifest.json"), "{ not json").unwrap();

        let mut r = Registry::new();
        let errors = r.load_dir(&dir, V);
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with("bad: "), "{errors:?}");
        let good = r.get("test.good").unwrap();
        assert!(!good.builtin);
        assert_eq!(good.dir.as_deref(), Some(dir.join("good").as_path()));
        assert!(r.load_dir(&dir, V).is_empty());
    }

    fn choices(off: &[&str], links: &[(&str, &str, Option<&str>)]) -> Choices {
        let mut c = Choices { off: off.iter().map(|s| s.to_string()).collect(), links: vec![] };
        for (consumer, cap, provider) in links {
            c.set_link(consumer, cap, *provider);
        }
        c
    }

    fn two_providers() -> Registry {
        let mut r = Registry::new();
        add(&mut r, "a.one", r#""provides":["articles"]"#).unwrap();
        add(&mut r, "a.two", r#""provides":["articles"]"#).unwrap();
        add(&mut r, "a.use", r#""requires":[{"capability":"articles"}]"#).unwrap();
        r.resolve();
        r
    }

    #[test]
    fn turned_off_plugins_and_their_dependents() {
        let mut r = Registry::new();
        add(&mut r, "a.a", r#""provides":["articles"]"#).unwrap();
        add(&mut r, "a.b", r#""requires":[{"capability":"articles"}]"#).unwrap();
        r.set_choices(choices(&["a.a"], &[]));
        r.resolve();
        assert_eq!(r.get("a.a").unwrap().disabled.as_deref(), Some("turned off"));
        assert_eq!(r.get("a.b").unwrap().disabled.as_deref(), Some("needs articles, which no plugin provides"));
        r.set_choices(Choices::default());
        r.resolve();
        assert!(r.plugins().iter().all(|p| p.disabled.is_none()));
    }

    #[test]
    fn the_first_provider_feeds_by_default() {
        let r = two_providers();
        assert_eq!(r.supplier("a.use", "articles").unwrap().manifest.id, "a.one");
    }

    #[test]
    fn a_link_picks_the_provider() {
        let mut r = two_providers();
        r.set_choices(choices(&[], &[("a.use", "articles", Some("a.two"))]));
        r.resolve();
        assert_eq!(r.supplier("a.use", "articles").unwrap().manifest.id, "a.two");

        r.set_choices(choices(&["a.two"], &[("a.use", "articles", Some("a.two"))]));
        r.resolve();
        assert_eq!(r.get("a.use").unwrap().disabled.as_deref(), Some("needs articles from a.two, which is off"));
    }

    #[test]
    fn unhooking_starves_a_requirement() {
        let mut r = two_providers();
        r.set_choices(choices(&[], &[("a.use", "articles", None)]));
        r.resolve();
        assert_eq!(r.get("a.use").unwrap().disabled.as_deref(), Some("needs articles, which is unhooked"));
        assert!(r.supplier("a.use", "articles").is_none());
    }

    #[test]
    fn a_stale_link_is_ignored() {
        let mut r = two_providers();
        r.set_choices(choices(&[], &[("a.use", "articles", Some("gone.plugin"))]));
        r.resolve();
        assert_eq!(r.supplier("a.use", "articles").unwrap().manifest.id, "a.one");
    }

    #[test]
    fn can_link_checks_both_ends() {
        let r = two_providers();
        assert!(r.can_link("a.two", "a.use", "articles"));
        assert!(!r.can_link("a.use", "a.two", "articles"));
        assert!(!r.can_link("a.two", "a.use", "bees"));
        assert!(!r.can_link("a.two", "a.two", "articles"));
    }

    #[test]
    fn choices_round_trip() {
        let c = choices(&["a.b"], &[("a.use", "articles", None), ("a.use", "articles", Some("a.one"))]);
        assert_eq!(c.links.len(), 1);
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Choices>(&json).unwrap(), c);
        assert_eq!(serde_json::from_str::<Choices>("{}").unwrap(), Choices::default());
    }
}
