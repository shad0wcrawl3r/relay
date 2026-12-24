use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

/// Manifest for a Relay plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub min_relay: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<String>,
    #[serde(default)]
    pub legacy_core: bool,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub requires: Vec<Requirement>,
    /// Events this plugin sends, such as `plane:snapshot`.
    #[serde(default)]
    pub emits: Vec<String>,
    /// Events from other plugins this plugin reacts to.
    #[serde(default)]
    pub listens: Vec<String>,
    #[serde(default)]
    pub contributes: Contributions,
    /// Access beyond the gate, for Relay's own plugins only (refused for
    /// any other): `posts_dir` (the posts folder shared with the Wails app,
    /// as `RELAY_POSTS_DIR`) and `secret:<name>` (read one of Relay's own
    /// keychain entries, as `relay:<name>`), and `lock_list` (change what's
    /// lockable, `Locked.SetLockable`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission { Vault, Secrets, Ai, Network, LockedData, Logs, Notify, Calendar }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement { pub capability: String, #[serde(default)] pub optional: bool }

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contributions {
    #[serde(default)] pub sidebar: Vec<SidebarEntry>,
    #[serde(default)] pub commands: Vec<Command>,
    #[serde(default)] pub keybindings: Vec<Keybinding>,
    #[serde(default)] pub settings: Vec<Setting>,
    #[serde(default)] pub views: Vec<View>,
    /// Its own tab in Settings, drawn from blocks the plugin returns
    /// (`page.rs`); any plugin may have one.
    #[serde(default, skip_serializing_if = "Option::is_none")] pub settings_page: Option<SettingsPage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPage { pub title: String }

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section { Top, Plane, Write, Run }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidebarEntry { pub id: String, pub title: String, pub icon: String, pub section: Section, pub view: String, #[serde(default)] pub order: i32 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub keys: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keybinding { pub command: String, pub keys: String }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind { Bool, String, Secret, Choice }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    pub title: String,
    pub kind: SettingKind,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub default: Option<Value>,
    #[serde(default)] pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub help: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View { pub id: String, pub title: String }

impl Permission {
    /// Return the snake_case string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Permission::Vault => "vault",
            Permission::Secrets => "secrets",
            Permission::Ai => "ai",
            Permission::Network => "network",
            Permission::LockedData => "locked_data",
            Permission::Logs => "logs",
            Permission::Notify => "notify",
            Permission::Calendar => "calendar",
        }
    }
}

/// Services of Relay's own optional plugins, each with the only plugin id
/// that may claim it. These are installed from the index, so they aren't
/// loaded before other plugins: without this, one that loads first could take
/// a name and keep the real plugin (such as Leak check) from loading.
pub const RESERVED_SERVICES: [(&str, &str); 4] = [
    ("CalendarService", "relay.calendar"),
    ("DiscordService", "relay.discord"),
    ("LeakCheckService", "relay.leakcheck"),
    ("WebhookService", "relay.webhook"),
];

/// Parse a version string of the form `X.Y.Z` where X, Y, Z are unsigned integers.
/// Returns None if the string does not match exactly.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 { return None; }
    let a = parts[0].parse::<u64>().ok()?;
    let b = parts[1].parse::<u64>().ok()?;
    let c = parts[2].parse::<u64>().ok()?;
    Some((a, b, c))
}

/// The event areas of Relay's own plugins. Listeners aren't told who sent an
/// event, so only a built-in may declare one of these in `emits`.
pub const RESERVED_EVENT_AREAS: [&str; 3] = ["buffer", "devto", "plane"];

/// Whether `e` is in one of Relay's own event areas.
pub fn reserved_event(e: &str) -> bool {
    e.split_once(':').is_some_and(|(area, _)| RESERVED_EVENT_AREAS.contains(&area))
}

/// Whether `e` is a lowercase `area:name` event name.
fn valid_event(e: &str) -> bool {
    let ok = |part: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    match e.split_once(':') {
        Some((area, name)) => ok(area) && name.split(':').all(ok),
        None => false,
    }
}

impl Manifest {
    /// Parse a JSON string into a `Manifest`, returning a descriptive error.
    pub fn parse(json: &str) -> Result<Manifest, String> {
        serde_json::from_str::<Manifest>(json).map_err(|e| format!("manifest: {e}"))
    }

    /// Validate the manifest against a number of rules.
    pub fn validate(&self, builtin: bool, relay_version: &str) -> Result<(), String> {
        // id rules
        if self.id.len() < 3 || self.id.len() > 64 {
            return Err(format!("bad plugin id {:?}", self.id));
        }
        if !self.id.contains('.') {
            return Err(format!("bad plugin id {:?}", self.id));
        }
        if self.id.starts_with('.') || self.id.ends_with('.') || self.id.contains("..") {
            return Err(format!("bad plugin id {:?}", self.id));
        }
        if !self.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-') {
            return Err(format!("bad plugin id {:?}", self.id));
        }

        // name and publisher
        if self.name.trim().is_empty() || self.publisher.trim().is_empty() {
            return Err("name and publisher are required".to_string());
        }

        // version parsing
        parse_version(&self.version).ok_or_else(|| format!("bad version {:?}", self.version))?;
        let min_tuple = parse_version(&self.min_relay).ok_or_else(|| format!("bad min_relay {:?}", self.min_relay))?;

        // relay_version parsing
        let relay_tuple = parse_version(relay_version).ok_or_else(|| format!("bad Relay version {:?}", relay_version))?;
        if min_tuple > relay_tuple {
            return Err(format!("needs Relay {} or later", self.min_relay));
        }

        // grants
        for g in &self.grants {
            if !builtin {
                return Err("only built-in plugins can have grants".to_string());
            }
            let secret = g.strip_prefix("secret:").or_else(|| g.strip_prefix("secret-rw:")).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
            let config = g.strip_prefix("config:").or_else(|| g.strip_prefix("config-rw:")).is_some_and(|n| crate::gate::CONFIG_SECTIONS.contains(&n));
            if g != "posts_dir" && g != "lock_list" && !secret && !config {
                return Err(format!("bad grant {g:?}"));
            }
        }

        // legacy_core rules
        if self.legacy_core && !builtin {
            return Err("only built-in plugins can be legacy_core".to_string());
        }
        if self.legacy_core && self.exec.is_some() {
            return Err("a legacy_core plugin has no exec".to_string());
        }

        // exec rules
        if let Some(ref e) = self.exec {
            if e.is_empty() || e.starts_with('/') {
                return Err(format!("bad exec {:?}", e));
            }
            let p = Path::new(e);
            for comp in p.components() {
                if comp.as_os_str() == ".." {
                    return Err(format!("bad exec {:?}", e));
                }
            }
        }

        // service names
        for s in &self.services {
            if s.is_empty() {
                return Err(format!("bad service name {:?}", s));
            }
            let mut chars = s.chars();
            let first = chars.next().unwrap();
            if !first.is_ascii_alphabetic() {
                return Err(format!("bad service name {:?}", s));
            }
            if !chars.all(|c| c.is_ascii_alphanumeric()) {
                return Err(format!("bad service name {:?}", s));
            }
            if let Some((_, owner)) = RESERVED_SERVICES.iter().find(|(name, owner)| name == s && *owner != self.id) {
                return Err(format!("{} can't serve {s}, it's reserved for {owner}", self.id));
            }
        }
        if !self.services.is_empty() && self.exec.is_none() && !self.legacy_core {
            return Err("services need an exec".to_string());
        }

        // event names: `area:name`, lowercase
        for e in self.emits.iter().chain(&self.listens) {
            if !valid_event(e) {
                return Err(format!("bad event name {e:?}"));
            }
        }

        // Third parties can't pose as Relay's own plugins.
        if !builtin && let Some(e) = self.emits.iter().find(|e| reserved_event(e)) {
            return Err(format!("only Relay's own plugins can emit {e:?}"));
        }

        // third-party views restriction
        if !builtin && !self.contributes.views.is_empty() {
            return Err("third-party plugins can't declare views yet".to_string());
        }

        // A settings tab's name: short, and needs the plugin running.
        if let Some(p) = &self.contributes.settings_page {
            let n = p.title.trim().chars().count();
            if n == 0 || n > 24 || p.title.trim() != p.title {
                return Err("settings_page.title must be 1-24 characters".to_string());
            }
            if self.exec.is_none() {
                return Err("a settings page needs an exec".to_string());
            }
        }

        // duplicate command ids
        let mut cmd_ids = HashSet::new();
        for c in &self.contributes.commands {
            if !cmd_ids.insert(&c.id) {
                return Err(format!("duplicate command {:?}", c.id));
            }
        }

        // command target checks
        let view_ids: HashSet<&str> = self.contributes.views.iter().map(|v| v.id.as_str()).collect();
        let command_ids: HashSet<&str> = self.contributes.commands.iter().map(|c| c.id.as_str()).collect();
        for c in &self.contributes.commands {
            let mut count = 0;
            if c.view.is_some() { count += 1; }
            if c.call.is_some() { count += 1; }
            if c.action.is_some() { count += 1; }
            if count != 1 {
                return Err(format!("command {:?} needs exactly one of view, call or action", c.id));
            }
            if let Some(v) = &c.view
                && !view_ids.contains(v.as_str())
            {
                return Err(format!("command {:?} opens unknown view {:?}", c.id, v));
            }
            if let Some(call) = &c.call {
                let served = match call.split_once('.') {
                    Some((service, method)) => !method.is_empty() && self.services.iter().any(|s| s == service),
                    None => false,
                };
                if !served {
                    return Err(format!("command {:?} calls {:?}, which this plugin doesn't serve", c.id, call));
                }
            }
        }

        // sidebar entry view check
        for e in &self.contributes.sidebar {
            if !view_ids.contains(e.view.as_str()) {
                return Err(format!("sidebar entry {:?} opens unknown view {:?}", e.id, e.view));
            }
        }

        // keybinding command check
        for k in &self.contributes.keybindings {
            if !command_ids.contains(k.command.as_str()) {
                return Err(format!("keybinding for unknown command {:?}", k.command));
            }
        }

        // settings checks
        let mut setting_keys = HashSet::new();
        for s in &self.contributes.settings {
            if s.key.is_empty() || !setting_keys.insert(&s.key) {
                return Err(format!("bad or duplicate setting {:?}", s.key));
            }
            if s.kind == SettingKind::Choice && s.choices.is_empty() {
                return Err(format!("setting {:?} has no choices", s.key));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_json() -> &'static str {
        r#"{
  "id":"test.echo",
  "name":"Echo",
  "publisher":"Relay",
  "version":"0.1.0",
  "min_relay":"0.0.0",
  "exec":"echo",
  "services": ["Echo"],
  "permissions": ["vault"],
  "contributes": {
    "commands": [{"id":"say","title":"Say","call":"Echo.Say"}],
    "keybindings": [{"command":"say","keys":"cmd-e"}]
  }
}"#
    }

    fn base() -> Manifest {
        Manifest::parse(base_json()).expect("base parse")
    }

    #[test]
    fn test_base_validates() {
        let m = base();
        assert!(m.validate(false, "0.1.0").is_ok());
    }

    #[test]
    fn grants_are_for_builtins_only() {
        let mut m = base();
        m.grants = vec!["posts_dir".into(), "secret:devto-api-key".into()];
        assert_eq!(m.validate(false, "0.1.0").unwrap_err(), "only built-in plugins can have grants");
        assert!(m.validate(true, "0.1.0").is_ok());
        m.grants = vec!["home_dir".into()];
        assert_eq!(m.validate(true, "0.1.0").unwrap_err(), "bad grant \"home_dir\"");
        m.grants = vec!["secret:".into()];
        assert!(m.validate(true, "0.1.0").is_err());
        m.grants = vec!["config:plane".into(), "config-rw:projects".into()];
        assert!(m.validate(true, "0.1.0").is_ok());
        m.grants = vec!["lock_list".into()];
        assert!(m.validate(true, "0.1.0").is_ok());
        assert_eq!(m.validate(false, "0.1.0").unwrap_err(), "only built-in plugins can have grants");
        for bad in ["config:ai", "config-rw:", "config:privacy"] {
            m.grants = vec![bad.into()];
            assert_eq!(m.validate(true, "0.1.0").unwrap_err(), format!("bad grant {bad:?}"));
        }
    }

    #[test]
    fn test_parse_version() {
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("a.b.c"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("1.2.3-dev"), None);
    }

    #[test]
    fn test_unknown_field() {
        let bad = r#"{"id":"x","name":"x","publisher":"x","version":"0.0.0","min_relay":"0.0.0","extra":1}"#;
        let err = Manifest::parse(bad).unwrap_err();
        assert!(err.starts_with("manifest:"));
    }

    #[test]
    fn test_id_rule() {
        let mut m = base();
        m.id = "bad".to_string();
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "bad plugin id \"bad\"");
    }

    #[test]
    fn third_parties_cant_emit_relays_events() {
        for event in ["devto:draft", "devto:published", "devto:milestone", "buffer:failed", "buffer:new", "plane:snapshot"] {
            let mut m = base();
            m.emits = vec!["echo:said".into(), event.into()];
            assert_eq!(m.validate(false, "0.1.0").unwrap_err(), format!("only Relay's own plugins can emit {event:?}"));
            m.validate(true, "0.1.0").unwrap();
        }
        // Hearing them is fine, as is an area that only starts like one.
        let mut m = base();
        m.listens = vec!["devto:published".into(), "buffer:failed".into()];
        m.emits = vec!["devtools:said".into()];
        m.validate(false, "0.1.0").unwrap();
    }

    #[test]
    fn test_min_relay_too_new() {
        let mut m = base();
        m.min_relay = "0.2.0".to_string();
        let err = m.validate(false, "0.0.1").unwrap_err();
        assert_eq!(err, "needs Relay 0.2.0 or later");
    }

    #[test]
    fn test_legacy_core_third_party() {
        let mut m = base();
        m.legacy_core = true;
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "only built-in plugins can be legacy_core");
    }

    #[test]
    fn test_exec_invalid() {
        let mut m = base();
        m.exec = Some("../x".to_string());
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "bad exec \"../x\"");
    }

    #[test]
    fn test_service_name_invalid() {
        let mut m = base();
        m.services = vec!["1bad".to_string()];
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "bad service name \"1bad\"");
    }

    #[test]
    fn test_third_party_views() {
        let mut m = base();
        m.contributes.views = vec![View { id: "v".into(), title: "v".into() }];
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "third-party plugins can't declare views yet");
    }

    #[test]
    fn test_command_two_targets() {
        let mut m = base();
        let cmd = &mut m.contributes.commands[0];
        cmd.view = Some("v".into());
        cmd.call = Some("Echo.Say".into());
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "command \"say\" needs exactly one of view, call or action");
    }

    #[test]
    fn test_command_unknown_service() {
        let mut m = base();
        let cmd = &mut m.contributes.commands[0];
        cmd.call = Some("Other.Say".into());
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "command \"say\" calls \"Other.Say\", which this plugin doesn't serve");
    }

    #[test]
    fn test_keybinding_unknown_command() {
        let mut m = base();
        m.contributes.keybindings[0].command = "unknown".into();
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "keybinding for unknown command \"unknown\"");
    }

    #[test]
    fn test_choice_no_choices() {
        let mut m = base();
        m.contributes.settings.push(Setting {
            key: "s".into(),
            title: "s".into(),
            kind: SettingKind::Choice,
            default: None,
            choices: vec![],
            help: None,
        });
        let err = m.validate(false, "0.1.0").unwrap_err();
        assert_eq!(err, "setting \"s\" has no choices");
    }

    #[test]
    fn test_permission_roundtrip() {
        let json = r#"{"id":"p","name":"n","publisher":"p","version":"0.0.0","min_relay":"0.0.0","permissions": ["locked_data"]}"#;
        let m = Manifest::parse(json).unwrap();
        assert_eq!(m.permissions, vec![Permission::LockedData]);
        assert_eq!(Permission::LockedData.as_str(), "locked_data");
    }

    #[test]
    fn test_event_names() {
        let mut m = base();
        m.emits = vec!["echo:said".into(), "echo:said:twice".into()];
        m.listens = vec!["plane:snapshot".into()];
        assert_eq!(m.validate(false, "0.1.0"), Ok(()));
        for bad in ["said", ":said", "echo:", "Echo:said", "echo:sa id"] {
            m.emits = vec![bad.into()];
            assert_eq!(m.validate(false, "0.1.0").unwrap_err(), format!("bad event name {bad:?}"));
        }
    }
}
