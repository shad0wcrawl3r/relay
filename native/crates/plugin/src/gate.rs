//! The gate for a plugin's calls into the core (design/plugins-native.md §4).
//!
//! A plugin may call only the core methods its permissions cover.
//! Keys it stores are kept under its own namespace.

use crate::manifest::{Manifest, Permission};

const PREFIXES: [(&str, Permission); 6] = [
    ("Vault.", Permission::Vault),
    ("Secrets.", Permission::Secrets),
    ("Ai.", Permission::Ai),
    ("Log.", Permission::Logs),
    ("Notify.", Permission::Notify),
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
        assert_eq!(check(&m, "Locked.Items").unwrap_err(), "test.echo lacks the locked_data permission for Locked.Items");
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
        assert_eq!(required("Locked.Items"), Some(Permission::LockedData));
    }

    #[test]
    fn namespaced_keys() {
        assert_eq!(namespaced("a.b", "drafts/one").unwrap(), "plugin/a.b/drafts/one");
        for bad in ["", "/x", "x\0y", "..", "../x", "x/../y", "x/.."] {
            assert_eq!(namespaced("a.b", bad).unwrap_err(), format!("bad key {bad:?}"));
        }
    }
}
