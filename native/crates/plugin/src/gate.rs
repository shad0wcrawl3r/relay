//! The gate for a plugin's calls into the core (design/plugins-native.md §4).
//!
//! A plugin may call only the core methods its permissions cover.
//! Keys it stores are kept under its own namespace.

use crate::manifest::{Manifest, Permission};

const PREFIXES: [(&str, Permission); 7] = [
    ("Vault.", Permission::Vault),
    ("Secrets.", Permission::Secrets),
    ("Ai.", Permission::Ai),
    ("Log.", Permission::Logs),
    ("Notify.", Permission::Notify),
    ("Net.", Permission::Network),
    ("Locked.", Permission::LockedData),
];

/// The permission a core method needs, by its prefix.
/// None if plugins may not call it.
pub fn required(method: &str) -> Option<Permission> {
    PREFIXES.iter().find_map(|(prefix, p)| match method.strip_prefix(prefix) {
        Some(rest) if !rest.is_empty() => Some(*p),
        _ => None,
    })
}

/// Checks that a plugin may make this call into the core.
pub fn check(m: &Manifest, method: &str) -> Result<(), String> {
    let Some(p) = required(method) else {
        return Err(format!("{method} isn't a core method plugins may call"));
    };
    if !m.permissions.contains(&p) {
        return Err(format!("{} lacks the {} permission for {method}", m.id, p.as_str()));
    }
    Ok(())
}

/// Whether a plugin may call `<capability>.<method>`: only through a
/// capability it requires, and only a plain method name.
pub fn capability_call(m: &Manifest, capability: &str, method: &str) -> Result<(), String> {
    if !m.requires.iter().any(|r| r.capability == capability) {
        return Err(format!("{} doesn't require the {capability:?} capability", m.id));
    }
    let plain = method.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && method.chars().all(|c| c.is_ascii_alphanumeric());
    if !plain || method.len() > 64 {
        return Err(format!("bad method {method:?}"));
    }
    Ok(())
}

/// The keychain entry a plugin's `secret_get` reads: its own namespace, or
/// with `relay:<name>`, one of Relay's own entries its grants name.
pub fn secret_key(m: &Manifest, key: &str) -> Result<String, String> {
    match key.strip_prefix("relay:") {
        Some(name) if m.grants.iter().any(|g| g.strip_prefix("secret:").or_else(|| g.strip_prefix("secret-rw:")) == Some(name)) => {
            Ok(name.to_string())
        }
        Some(name) => Err(format!("{} may not read Relay's {name:?}", m.id)),
        None => namespaced(&m.id, key),
    }
}

/// The keychain entry a plugin's `secret_set` writes: its own namespace, or
/// with `relay:<name>`, one of Relay's own its `secret-rw:<name>` grant names.
pub fn secret_write_key(m: &Manifest, key: &str) -> Result<String, String> {
    match key.strip_prefix("relay:") {
        Some(name) if m.grants.iter().any(|g| g.strip_prefix("secret-rw:") == Some(name)) => Ok(name.to_string()),
        Some(name) => Err(format!("{} may not change Relay's {name:?}", m.id)),
        None => namespaced(&m.id, key),
    }
}

/// Checks a lock key for the `Locked.` methods: `project:<IDENTIFIER>` or
/// `module:<id>`, or, where `all` allows it, empty for everything.
pub fn lock_key(key: &str, all: bool) -> Result<(), String> {
    if key.is_empty() && all {
        return Ok(());
    }
    let rest = key.strip_prefix("project:").or_else(|| key.strip_prefix("module:"));
    match rest {
        Some(r) if !r.is_empty() && r.len() <= 200 && !r.chars().any(char::is_control) => Ok(()),
        _ => Err(format!("bad lock key {key:?}")),
    }
}

/// Whether a plugin may change the list of what's lockable
/// (`Locked.SetLockable`): only with the `lock_list` grant, so only a
/// built-in. `locked_data` alone would let an unlock become permanent.
pub fn lock_list(m: &Manifest) -> Result<(), String> {
    if !m.grants.iter().any(|g| g == "lock_list") {
        return Err(format!("{} may not change what Relay locks", m.id));
    }
    Ok(())
}

/// Sections of Relay's settings a built-in plugin may be granted
/// (`config:<section>` to read, `config-rw:<section>` to change too). None
/// holds a secret; `[privacy]` goes through `Locked.` instead. `prompts` is
/// the system prompt for each editable AI prompt, read-only (Go refuses
/// changing it).
pub const CONFIG_SECTIONS: [&str; 7] = ["plane", "agent", "sync", "projects", "planning", "shiplog", "prompts"];

/// Whether a plugin may read (or, with `write`, change) a settings section.
pub fn config_section(m: &Manifest, section: &str, write: bool) -> Result<(), String> {
    let granted = m.grants.iter().any(|g| match g.strip_prefix("config-rw:") {
        Some(s) => s == section,
        None => !write && g.strip_prefix("config:") == Some(section),
    });
    if !granted || !CONFIG_SECTIONS.contains(&section) || (write && section == "prompts") {
        let verb = if write { "change" } else { "read" };
        return Err(format!("{} may not {verb} Relay's {section:?} settings", m.id));
    }
    Ok(())
}

/// The key a plugin's value is stored under.
pub fn namespaced(plugin_id: &str, key: &str) -> Result<String, String> {
    if key.is_empty() || key.starts_with('/') || key.contains('\0') || key.split('/').any(|c| c == "..") {
        return Err(format!("bad key {key:?}"));
    }
    Ok(format!("plugin/{plugin_id}/{key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo() -> Manifest {
        Manifest::parse(
            r#"{"id":"test.echo","name":"Echo","publisher":"Relay","version":"0.1.0","min_relay":"0.0.0","exec":"echo","permissions":["vault","logs"]}"#,
        )
        .unwrap()
    }

    #[test]
    fn granted_secrets() {
        let mut m = echo();
        assert_eq!(secret_key(&m, "token").unwrap(), "plugin/test.echo/token");
        assert_eq!(secret_key(&m, "relay:devto-api-key").unwrap_err(), "test.echo may not read Relay's \"devto-api-key\"");
        m.grants = vec!["secret:devto-api-key".into()];
        assert_eq!(secret_key(&m, "relay:devto-api-key").unwrap(), "devto-api-key");
        assert!(secret_key(&m, "relay:plane-oauth").is_err());
        assert_eq!(secret_write_key(&m, "relay:devto-api-key").unwrap_err(), "test.echo may not change Relay's \"devto-api-key\"");
        assert_eq!(secret_write_key(&m, "token").unwrap(), "plugin/test.echo/token");
        m.grants = vec!["secret-rw:buffer-oauth".into()];
        assert_eq!(secret_key(&m, "relay:buffer-oauth").unwrap(), "buffer-oauth");
        assert_eq!(secret_write_key(&m, "relay:buffer-oauth").unwrap(), "buffer-oauth");
    }

    #[test]
    fn allowed_calls() {
        let m = echo();
        assert_eq!(check(&m, "Vault.Get"), Ok(()));
        assert_eq!(check(&m, "Log.Write"), Ok(()));
    }

    #[test]
    fn refused_without_permission() {
        let m = echo();
        assert_eq!(check(&m, "Secrets.Get").unwrap_err(), "test.echo lacks the secrets permission for Secrets.Get");
        assert_eq!(check(&m, "Ai.Complete").unwrap_err(), "test.echo lacks the ai permission for Ai.Complete");
        assert_eq!(check(&m, "Locked.Data").unwrap_err(), "test.echo lacks the locked_data permission for Locked.Data");
        assert_eq!(check(&m, "Locked.Unlock").unwrap_err(), "test.echo lacks the locked_data permission for Locked.Unlock");
        assert_eq!(check(&m, "Notify.Send").unwrap_err(), "test.echo lacks the notify permission for Notify.Send");
    }

    #[test]
    fn other_methods_refused() {
        assert_eq!(
            check(&echo(), "PlaneService.Snapshot").unwrap_err(),
            "PlaneService.Snapshot isn't a core method plugins may call"
        );
    }

    #[test]
    fn required_needs_a_method_after_the_prefix() {
        assert_eq!(required("Vault."), None);
        assert_eq!(required("Vaults.Get"), None);
        assert_eq!(required("vault.Get"), None);
        assert_eq!(required("Vault.Get"), Some(Permission::Vault));
        assert_eq!(required("Locked.Data"), Some(Permission::LockedData));
    }

    #[test]
    fn config_sections() {
        let mut m = echo();
        assert_eq!(config_section(&m, "plane", false).unwrap_err(), "test.echo may not read Relay's \"plane\" settings");
        m.grants = vec!["config:plane".into(), "config-rw:projects".into(), "config-rw:ai".into()];
        assert_eq!(config_section(&m, "plane", false), Ok(()));
        assert_eq!(config_section(&m, "plane", true).unwrap_err(), "test.echo may not change Relay's \"plane\" settings");
        assert_eq!(config_section(&m, "projects", true), Ok(()));
        assert_eq!(config_section(&m, "projects", false), Ok(()));
        // Not a section plugins can have, even if a grant names it.
        assert!(config_section(&m, "ai", false).is_err());
        m.grants = vec!["config:prompts".into()];
        assert_eq!(config_section(&m, "prompts", false), Ok(()));
        assert!(config_section(&m, "prompts", true).is_err());
        m.grants = vec!["config-rw:prompts".into()];
        assert!(config_section(&m, "prompts", true).is_err(), "read-only, whatever the grant says");
    }

    #[test]
    fn lock_list_needs_the_grant() {
        let mut m = echo();
        m.permissions.push(Permission::LockedData);
        assert_eq!(lock_list(&m).unwrap_err(), "test.echo may not change what Relay locks");
        m.grants = vec!["lock_list".into()];
        assert_eq!(lock_list(&m), Ok(()));
    }

    #[test]
    fn lock_keys() {
        assert_eq!(lock_key("project:ENG", false), Ok(()));
        assert_eq!(lock_key("module:5f2c", false), Ok(()));
        assert_eq!(lock_key("", true), Ok(()));
        for bad in ["", "project:", "module:", "plugin/x", "ENG", "project:a\nb", "Project:ENG"] {
            assert_eq!(lock_key(bad, false).unwrap_err(), format!("bad lock key {bad:?}"));
        }
    }

    #[test]
    fn namespaced_keys() {
        assert_eq!(namespaced("a.b", "drafts/one").unwrap(), "plugin/a.b/drafts/one");
        for bad in ["", "/x", "x\0y", "..", "../x", "x/../y", "x/.."] {
            assert_eq!(namespaced("a.b", bad).unwrap_err(), format!("bad key {bad:?}"));
        }
    }
}
