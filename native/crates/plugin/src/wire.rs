//! Wire format and handshake types for Relay plugins.
//
// This module implements the JSON‑lines protocol that Relay core and native
// plugins use to communicate. The protocol is intentionally simple and
// compatible with the Go implementation in internal/rpc/rpc.go.
//
// The protocol consists of three message kinds:
//  * Request:  {"id":u64,"method":String,"args":[Value]}
//  * Response: {"id":u64,"result":Value} or {"id":u64,"error":String}
//  * Event:    {"event":String,"data":Value}
//
// Messages are encoded as JSON objects followed by a single newline.
//
// The Hello message is used to negotiate the protocol version.

use serde::{Deserialize, Serialize};
use serde_json::{json, to_value, Value};

/// Protocol version.
pub const PROTOCOL: u32 = 1;
/// Maximum allowed size for a single line message.
pub const MAX_MESSAGE: usize = 16 << 20;
/// The hello method name.
pub const HELLO: &str = "Plugin.Hello";

/// A message exchanged between core and plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// A request from the plugin to the core.
    Request { id: u64, method: String, args: Vec<Value> },
    /// A reply from the core to the plugin.
    Response { id: u64, result: Result<Value, String> },
    /// An event emitted by the core.
    Event { event: String, data: Value },
}

/// The hello request payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub relay_version: String,
    pub plugin_id: String,
}

/// The hello reply payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloReply {
    pub protocol: u32,
    pub plugin_id: String,
    pub version: String,
}

/// Encode a Message into a JSON‑lines string.
pub fn encode(m: &Message) -> String {
    let json = match m {
        Message::Request { id, method, args } => {
            json!({ "id": id, "method": method, "args": args })
        }
        Message::Response { id, result } => match result {
            Ok(v) => json!({ "id": id, "result": v }),
            Err(e) => json!({ "id": id, "error": e }),
        },
        Message::Event { event, data } => json!({ "event": event, "data": data }),
    };
    json.to_string() + "\n"
}

/// Decode one line into a Message.
///
/// One trailing "\n" and then one trailing "\r" are stripped.
pub fn decode(line: &str) -> Result<Message, String> {
    let s = line.strip_suffix('\n').unwrap_or(line);
    let s = s.strip_suffix('\r').unwrap_or(s);
    if s.len() > MAX_MESSAGE {
        return Err("message too large".into());
    }
    let val: Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
    let Some(obj) = val.as_object() else {
        return Err("not a message".into());
    };
    if let Some(method) = obj.get("method").and_then(Value::as_str) {
        let id = obj.get("id").and_then(Value::as_u64).ok_or("request without id")?;
        let args = match obj.get("args") {
            None => Vec::new(),
            Some(Value::Array(a)) => a.clone(),
            Some(_) => return Err("args must be an array".into()),
        };
        return Ok(Message::Request { id, method: method.into(), args });
    }
    if let Some(event) = obj.get("event").and_then(Value::as_str) {
        let data = obj.get("data").cloned().unwrap_or(Value::Null);
        return Ok(Message::Event { event: event.into(), data });
    }
    if let Some(id) = obj.get("id").and_then(Value::as_u64)
        && (obj.contains_key("result") || obj.contains_key("error"))
    {
        if let Some(e) = obj.get("error").and_then(Value::as_str) {
            return Ok(Message::Response { id, result: Err(e.into()) });
        }
        let result = obj.get("result").cloned().unwrap_or(Value::Null);
        return Ok(Message::Response { id, result: Ok(result) });
    }
    Err("not a message".into())
}

/// Create a hello request message.
pub fn hello_request(id: u64, hello: &Hello) -> Message {
    Message::Request {
        id,
        method: HELLO.to_string(),
        args: vec![to_value(hello).expect("serializing hello")],
    }
}

/// Verify a hello reply against the request.
pub fn check_reply(sent: &Hello, reply: &HelloReply) -> Result<(), String> {
    if reply.protocol != sent.protocol {
        return Err(format!(
            "plugin speaks protocol {}, Relay speaks {}",
            reply.protocol,
            sent.protocol
        ));
    }
    if reply.plugin_id != sent.plugin_id {
        return Err(format!(
            "plugin answered as {:?}, expected {:?}",
            reply.plugin_id,
            sent.plugin_id
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_request() {
        let m = Message::Request {
            id: 42,
            method: "foo".into(),
            args: vec![json!(1), json!("bar")],
        };
        let s = encode(&m);
        assert_eq!(decode(&s).unwrap(), m);
    }

    #[test]
    fn roundtrip_response_ok() {
        let m = Message::Response { id: 1, result: Ok(json!(true)) };
        let s = encode(&m);
        assert_eq!(decode(&s).unwrap(), m);
    }

    #[test]
    fn roundtrip_response_err() {
        let m = Message::Response { id: 2, result: Err("boom".into()) };
        let s = encode(&m);
        assert_eq!(decode(&s).unwrap(), m);
    }

    #[test]
    fn roundtrip_event() {
        let m = Message::Event { event: "plane:snap".into(), data: json!({"x":1}) };
        let s = encode(&m);
        assert_eq!(decode(&s).unwrap(), m);
    }

    #[test]
    fn empty_args_roundtrip() {
        let m = Message::Request { id: 10, method: "test".into(), args: vec![] };
        let s = encode(&m);
        assert_eq!(decode(&s).unwrap(), m);
    }

    #[test]
    fn decode_result_null() {
        let line = "{\"id\":1,\"result\":null}\n";
        let m = decode(line).unwrap();
        assert_eq!(m, Message::Response { id: 1, result: Ok(Value::Null) });
    }

    #[test]
    fn decode_error_overrides_result() {
        let line = "{\"id\":2,\"error\":\"boom\",\"result\":5}\n";
        let m = decode(line).unwrap();
        assert_eq!(m, Message::Response { id: 2, result: Err("boom".into()) });
    }

    #[test]
    fn decode_missing_id() {
        let line = "{\"method\":\"X.Y\"}\n";
        assert_eq!(decode(line).unwrap_err(), "request without id");
    }

    #[test]
    fn decode_args_not_array() {
        let line = "{\"id\":1,\"method\":\"X.Y\",\"args\":{}}\n";
        assert_eq!(decode(line).unwrap_err(), "args must be an array");
    }

    #[test]
    fn decode_non_object() {
        let line = "[1]\n";
        assert_eq!(decode(line).unwrap_err(), "not a message");
        let line = "{}\n";
        assert_eq!(decode(line).unwrap_err(), "not a message");
    }

    #[test]
    fn decode_crlf() {
        let line = "{\"id\":3,\"result\":null}\r\n";
        let m = decode(line).unwrap();
        assert_eq!(m, Message::Response { id: 3, result: Ok(Value::Null) });
    }

    #[test]
    fn decode_too_long() {
        let long = "x".repeat(MAX_MESSAGE + 1);
        let line = format!("{}\n", long);
        assert_eq!(decode(&line).unwrap_err(), "message too large");
    }

    #[test]
    fn check_reply_ok() {
        let hello = Hello { protocol: 1, relay_version: "1.0".into(), plugin_id: "foo".into() };
        let reply = HelloReply { protocol: 1, plugin_id: "foo".into(), version: "1.0".into() };
        assert!(check_reply(&hello, &reply).is_ok());
    }

    #[test]
    fn check_reply_protocol_mismatch() {
        let hello = Hello { protocol: 1, relay_version: "1.0".into(), plugin_id: "foo".into() };
        let reply = HelloReply { protocol: 2, plugin_id: "foo".into(), version: "1.0".into() };
        assert_eq!(check_reply(&hello, &reply).unwrap_err(), "plugin speaks protocol 2, Relay speaks 1");
    }

    #[test]
    fn check_reply_id_mismatch() {
        let hello = Hello { protocol: 1, relay_version: "1.0".into(), plugin_id: "foo".into() };
        let reply = HelloReply { protocol: 1, plugin_id: "bar".into(), version: "1.0".into() };
        assert_eq!(check_reply(&hello, &reply).unwrap_err(), "plugin answered as \"bar\", expected \"foo\"");
    }

    #[test]
    fn hello_request_encodes_correct_method() {
        let hello = Hello { protocol: 1, relay_version: "1.0".into(), plugin_id: "foo".into() };
        let m = hello_request(42, &hello);
        match m {
            Message::Request { method, .. } => assert_eq!(method, HELLO),
            _ => panic!("expected request"),
        }
    }

    #[test]
    fn quotes_in_payload_survive() {
        let m = Message::Request { id: 7, method: "Echo.Say".into(), args: vec![json!("say \"hi\"\nplease")] };
        assert_eq!(decode(&encode(&m)).unwrap(), m);
    }

    #[test]
    fn id_without_result_or_error_is_not_a_message() {
        assert_eq!(decode("{\"id\":4}").unwrap_err(), "not a message");
    }
}
