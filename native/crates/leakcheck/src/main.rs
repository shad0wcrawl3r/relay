//! relay-leakcheck: the Leak check plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol. It logs nothing: what it reads is
//! the user's writing.

use relay_plugin::sdk;
use serde_json::{Value, json};

fn main() {
    sdk::serve(env!("CARGO_PKG_VERSION"), |_, method, args| match method {
        "LeakCheckService.Scan" => {
            let text = args.first().and_then(Value::as_str).unwrap_or("");
            Ok(json!(relay_leakcheck::scan(text).iter().map(|f| f.json()).collect::<Vec<_>>()))
        }
        m if m.starts_with("Relay.") => Ok(Value::Null),
        _ => Err(format!("relay-leakcheck doesn't serve {method}")),
    })
}
