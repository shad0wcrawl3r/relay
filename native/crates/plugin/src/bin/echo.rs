//! A test plugin for tests/host.rs.
//!
//! Its id comes from RELAY_PLUGIN_ID. As "test.oldproto" it answers the
//! handshake with protocol 0, so the host must refuse it.

use serde_json::Value;

fn main() {
    let id = std::env::var("RELAY_PLUGIN_ID").unwrap_or_else(|_| "test.echo".into());
    let protocol = if id == "test.oldproto" { 0 } else { relay_plugin::wire::PROTOCOL };
    relay_plugin::sdk::serve_with_protocol(protocol, &id, "0.1.0", |ctx, method, args| {
        let first = args.first().cloned().unwrap_or(Value::Null);
        match method {
            "Echo.Say" => Ok(first),
            "Echo.Exit" => std::process::exit(3),
            "Echo.Vault" => ctx.call_core("Vault.Get", args),
            "Echo.Emit" => {
                ctx.emit("echo:said", first);
                Ok(Value::Null)
            }
            "Echo.Env" => {
                let mut names: Vec<String> = std::env::vars_os().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
                names.sort();
                Ok(names.into())
            }
            _ => Err(format!("unknown method {method}")),
        }
    })
}
