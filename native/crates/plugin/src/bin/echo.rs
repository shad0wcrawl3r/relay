//! A test plugin for tests/host.rs.
//!
//! As "test.oldproto" it answers `Hello` with protocol 0, so Relay must
//! refuse it.

use serde_json::{Value, json};

fn main() {
    let id = std::env::var("RELAY_PLUGIN_ID").unwrap_or_default();
    let protocol = if id == "test.oldproto" { 0 } else { relay_plugin::proto::PROTOCOL };
    relay_plugin::sdk::serve_with_protocol(protocol, "0.1.0", |ctx, method, args| {
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        match method {
            "Echo.Say" => Ok(arg(0)),
            "Echo.Exit" => std::process::exit(3),
            "Echo.VaultGet" => {
                Ok(ctx.vault_get(&text(0))?.map(|v| json!(String::from_utf8_lossy(&v))).unwrap_or(Value::Null))
            }
            "Echo.VaultPut" => ctx.vault_put(&text(0), text(1).as_bytes()).map(|_| Value::Null),
            "Echo.Secret" => Ok(ctx.secret_get(&text(0))?.map(Value::from).unwrap_or(Value::Null)),
            "Echo.Ai" => ctx.ai_complete("Be brief.", &text(0), &[]).map(Value::from),
            "Echo.Log" => ctx.log(&text(0), &text(1)).map(|_| Value::Null),
            "Echo.Cap" => ctx.call(&text(0), &text(1), vec![arg(2)]),
            "Echo.Open" => ctx.open_url(&text(0)).map(|_| Value::Null),
            "Echo.LockedState" => ctx.locked_state().map(|st| json!({"lockable": st.lockable, "unlocked": st.unlocked, "minutes": st.auto_lock_minutes})),
            "Echo.LockedUnlock" => ctx.locked_unlock(&text(0), &text(1)).map(|_| Value::Null),
            "Echo.LockedLock" => ctx.locked_lock(&text(0)).map(|_| Value::Null),
            "Echo.LockedSetLockable" => ctx.locked_set_lockable(&text(0), arg(1).as_bool().unwrap_or(false)).map(|_| Value::Null),
            "Echo.LockedData" => ctx.locked_data(&text(0)),
            "Echo.ConfigGet" => ctx.config_get(&text(0)),
            "Echo.ConfigSet" => ctx.config_set(&text(0), arg(1)).map(|_| Value::Null),
            "Echo.Emit" => ctx.emit(&text(0), arg(1)).map(|_| Value::Null),
            "Echo.Env" => {
                let mut names: Vec<String> = std::env::vars_os().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
                names.sort();
                Ok(names.into())
            }
            // Shows what Relay sent, and checks a secret setting reached the keychain.
            "Relay.Settings" => {
                let token = ctx.secret_get("token").ok().flatten().map(|t| format!("{} chars", t.len())).unwrap_or("none".into());
                ctx.notify("Settings", &format!("{} · token: {token}", arg(0))).map(|_| Value::Null)
            }
            _ => Err(format!("unknown method {method}")),
        }
    })
}
