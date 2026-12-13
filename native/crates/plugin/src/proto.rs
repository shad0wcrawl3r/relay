//! The plugin protocol (`proto/relay_plugin.proto`) and its handshake check.

tonic::include_proto!("relay.plugin.v1");

/// The protocol version both sides send in `Hello`.
pub const PROTOCOL: u32 = 1;

/// The metadata key that carries the per-launch secret on every call.
pub const SECRET_KEY: &str = "relay-secret";

/// Sent through `Invoke` after the handshake and whenever the user changes
/// a setting. Args: the settings object (key → value, defaults filled in;
/// secrets aren't in it, read them with `Ctx::secret_get(key)`).
pub const SETTINGS_METHOD: &str = "Relay.Settings";

/// Sent through `Invoke` for an event the plugin `listens` to. Args: the
/// event name, then its data. A plugin may answer with an error; Relay
/// ignores the reply.
pub const EVENT_METHOD: &str = "Relay.Event";

/// Checks a plugin's `Hello` reply against what Relay sent.
pub fn check_reply(sent: &HelloRequest, reply: &HelloReply) -> Result<(), String> {
    if reply.protocol != sent.protocol {
        return Err(format!("plugin speaks protocol {}, Relay speaks {}", reply.protocol, sent.protocol));
    }
    if reply.plugin_id != sent.plugin_id {
        return Err(format!("plugin answered as {:?}, expected {:?}", reply.plugin_id, sent.plugin_id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> HelloRequest {
        HelloRequest { protocol: 1, relay_version: "0.1.0".into(), plugin_id: "foo".into() }
    }

    fn reply(protocol: u32, id: &str) -> HelloReply {
        HelloReply { protocol, plugin_id: id.into(), version: "1.0.0".into() }
    }

    #[test]
    fn matching_reply() {
        assert_eq!(check_reply(&hello(), &reply(1, "foo")), Ok(()));
    }

    #[test]
    fn other_protocol() {
        assert_eq!(check_reply(&hello(), &reply(2, "foo")).unwrap_err(), "plugin speaks protocol 2, Relay speaks 1");
    }

    #[test]
    fn other_id() {
        assert_eq!(check_reply(&hello(), &reply(1, "bar")).unwrap_err(), "plugin answered as \"bar\", expected \"foo\"");
    }
}
