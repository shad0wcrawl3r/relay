//! A fake Buffer for the tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use relay_buffer::client::{Client, MemoryStore, Token, TokenStore};
use serde_json::{Value, json};

/// An API reply: status, an extra header, body.
pub type Reply = (u16, Option<(&'static str, String)>, Value);

/// What the fake does and saw.
#[derive(Default)]
pub struct State {
    /// Form fields of each token request.
    pub token_forms: Vec<HashMap<String, String>>,
    /// Replies to the token endpoint, in turn: (status, body).
    pub token_replies: Vec<(u16, Value)>,
    /// Bearer and body of each API request.
    pub api: Vec<(String, Value)>,
    /// Replies to the API, in turn: (status, extra header, body).
    pub api_replies: Vec<Reply>,
    /// Runs when a token request arrives, before the reply.
    pub on_token: Option<Box<dyn FnMut() + Send>>,
}

pub struct Fake {
    pub state: Arc<Mutex<State>>,
    pub base: String,
}

pub fn fake() -> Fake {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let state = Arc::new(Mutex::new(State::default()));
    let st = state.clone();
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            let mut s = st.lock().unwrap();
            let (status, header, reply) = if req.url() == "/token" {
                s.token_forms.push(
                    url::form_urlencoded::parse(body.as_bytes())
                        .into_owned()
                        .collect(),
                );
                if let Some(hook) = s.on_token.as_mut() {
                    hook();
                }
                let (st, b) = if s.token_replies.is_empty() {
                    (500, json!({}))
                } else {
                    s.token_replies.remove(0)
                };
                (st, None, b)
            } else {
                let bearer = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.to_string())
                    .unwrap_or_default();
                s.api.push((
                    bearer.trim_start_matches("Bearer ").to_string(),
                    serde_json::from_str(&body).unwrap_or(Value::Null),
                ));
                if s.api_replies.is_empty() {
                    (200, None, json!({"data": {}}))
                } else {
                    s.api_replies.remove(0)
                }
            };
            drop(s);
            let mut resp =
                tiny_http::Response::from_string(reply.to_string()).with_status_code(status);
            if let Some((k, v)) = header {
                resp = resp.with_header(tiny_http::Header::from_bytes(k, v).unwrap());
            }
            let _ = req.respond(resp);
        }
    });
    Fake { state, base }
}

/// The keychain entry, shared between "instances".
#[derive(Clone, Default)]
pub struct Shared(pub Arc<MemoryStore>);

impl TokenStore for Shared {
    fn get(&self) -> Option<String> {
        self.0.get()
    }
    fn set(&self, raw: &str) -> Result<(), String> {
        self.0.set(raw)
    }
    fn delete(&self) -> Result<(), String> {
        self.0.delete()
    }
}

impl Shared {
    pub fn put(&self, t: &Token) {
        self.0.set(&serde_json::to_string(t).unwrap()).unwrap();
    }
    pub fn token(&self) -> Option<Token> {
        self.0.get().map(|r| serde_json::from_str(&r).unwrap())
    }
}

pub fn client(f: &Fake, store: &Shared) -> Client {
    Client::with_urls(
        Box::new(store.clone()),
        &format!("{}/auth", f.base),
        &format!("{}/token", f.base),
        &format!("{}/api", f.base),
    )
}

pub fn token(access: &str, refresh: &str, in_secs: i64) -> Token {
    Token {
        access_token: access.into(),
        refresh_token: refresh.into(),
        expiry: Timestamp::now() + SignedDuration::from_secs(in_secs),
        client_id: String::new(),
    }
}

pub fn ok_data(d: Value) -> Reply {
    (200, None, json!({ "data": d }))
}
