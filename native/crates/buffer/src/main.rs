//! relay-buffer: Relay's Buffer plugin process. Its service comes in the
//! next step; for now it answers Relay's own calls.

fn main() {
    relay_plugin::sdk::serve(env!("CARGO_PKG_VERSION"), |_, method, _| match method.split_once('.') {
        Some(("Relay", _)) => Ok(serde_json::Value::Null),
        _ => Err(format!("relay-buffer doesn't serve {method} yet")),
    })
}
