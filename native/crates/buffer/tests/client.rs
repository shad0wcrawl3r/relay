//! The Buffer client against a fake Buffer: Go's internal/buffer tests,
//! ported. Each test runs its own fake on a free port.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use relay_buffer::api::Timing;
use relay_buffer::client::{Client, DEFAULT_CLIENT_ID, Error, MemoryStore, Token, TokenStore};
use serde_json::{Value, json};

/// An API reply: status, an extra header, body.
type Reply = (u16, Option<(&'static str, String)>, Value);

/// What the fake does and saw.
#[derive(Default)]
struct State {
    /// Form fields of each token request.
    token_forms: Vec<HashMap<String, String>>,
    /// Replies to the token endpoint, in turn: (status, body).
    token_replies: Vec<(u16, Value)>,
    /// Bearer and body of each API request.
    api: Vec<(String, Value)>,
    /// Replies to the API, in turn: (status, extra header, body).
    api_replies: Vec<Reply>,
    /// Runs when a token request arrives, before the reply.
    on_token: Option<Box<dyn FnMut() + Send>>,
}

struct Fake {
    state: Arc<Mutex<State>>,
    base: String,
}

fn fake() -> Fake {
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
                s.token_forms.push(url::form_urlencoded::parse(body.as_bytes()).into_owned().collect());
                if let Some(hook) = s.on_token.as_mut() {
                    hook();
                }
                let (st, b) = if s.token_replies.is_empty() { (500, json!({})) } else { s.token_replies.remove(0) };
                (st, None, b)
            } else {
                let bearer = req.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.to_string()).unwrap_or_default();
                s.api.push((bearer.trim_start_matches("Bearer ").to_string(), serde_json::from_str(&body).unwrap_or(Value::Null)));
                if s.api_replies.is_empty() { (200, None, json!({"data": {}})) } else { s.api_replies.remove(0) }
            };
            drop(s);
            let mut resp = tiny_http::Response::from_string(reply.to_string()).with_status_code(status);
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
struct Shared(Arc<MemoryStore>);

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
    fn put(&self, t: &Token) {
        self.0.set(&serde_json::to_string(t).unwrap()).unwrap();
    }
    fn token(&self) -> Option<Token> {
        self.0.get().map(|r| serde_json::from_str(&r).unwrap())
    }
}

fn client(f: &Fake, store: &Shared) -> Client {
    Client::with_urls(Box::new(store.clone()), &format!("{}/auth", f.base), &format!("{}/token", f.base), &format!("{}/api", f.base))
}

fn token(access: &str, refresh: &str, in_secs: i64) -> Token {
    Token { access_token: access.into(), refresh_token: refresh.into(), expiry: Timestamp::now() + SignedDuration::from_secs(in_secs), client_id: String::new() }
}

fn ok_data(d: Value) -> Reply {
    (200, None, json!({ "data": d }))
}

#[test]
fn refresh_rotates_and_saves_once() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state.lock().unwrap().token_replies.push((200, json!({"access_token": "new", "refresh_token": "r2", "expires_in": 3600})));
    let c = client(&f, &store);
    c.query("query { a }", Value::Null).unwrap();
    c.query("query { a }", Value::Null).unwrap();
    let s = f.state.lock().unwrap();
    assert_eq!(s.token_forms.len(), 1, "refreshed once");
    assert_eq!(s.token_forms[0]["grant_type"], "refresh_token");
    assert_eq!(s.token_forms[0]["refresh_token"], "r1");
    assert_eq!(s.token_forms[0]["client_id"], DEFAULT_CLIENT_ID);
    assert!(!s.token_forms[0].contains_key("client_secret"));
    assert_eq!(s.api.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["new", "new"]);
    assert_eq!(store.token().unwrap().refresh_token, "r2");
}

#[test]
fn a_network_failure_keeps_the_token() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state.lock().unwrap().token_replies.push((502, json!({})));
    let c = client(&f, &store);
    assert!(matches!(c.query("q", Value::Null), Err(Error::Other(_))));
    assert_eq!(store.token().unwrap().refresh_token, "r1");
}

#[test]
fn a_refused_refresh_signs_out() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    f.state.lock().unwrap().token_replies.push((400, json!({"error": "invalid_grant"})));
    let signed_out = Arc::new(AtomicUsize::new(0));
    let mut c = client(&f, &store);
    let so = signed_out.clone();
    c.on_sign_out = Box::new(move || {
        so.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
    assert!(store.token().is_none());
    assert_eq!(signed_out.load(Ordering::SeqCst), 1);
}

#[test]
fn a_token_another_instance_rotated_is_used() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    let c = client(&f, &store);
    assert!(c.connected());
    // The other app refreshes first.
    store.put(&token("theirs", "r2", 3600));
    c.query("q", Value::Null).unwrap();
    let s = f.state.lock().unwrap();
    assert!(s.token_forms.is_empty(), "spent r1 must not be used");
    assert_eq!(s.api[0].0, "theirs");
}

#[test]
fn a_refused_refresh_keeps_a_token_rotated_meanwhile() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    let st = store.clone();
    {
        let mut s = f.state.lock().unwrap();
        // While Relay's refresh is out, the other app rotates r1, so Buffer
        // refuses Relay's.
        s.on_token = Some(Box::new(move || st.put(&token("theirs", "r2", 3600))));
        s.token_replies.push((400, json!({"error": "invalid_grant"})));
    }
    let c = client(&f, &store);
    c.query("q", Value::Null).unwrap();
    assert_eq!(f.state.lock().unwrap().api[0].0, "theirs");
    assert_eq!(store.token().unwrap().refresh_token, "r2", "not signed out");
}

#[test]
fn signed_out_elsewhere_is_followed() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("old", "r1", 10));
    let c = client(&f, &store);
    assert!(c.connected());
    store.delete().unwrap();
    assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
    assert!(f.state.lock().unwrap().token_forms.is_empty());
}

#[test]
fn revoked_access_disconnects() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.push((401, None, json!({})));
    let c = client(&f, &store);
    assert_eq!(c.query("q", Value::Null), Err(Error::NotConnected));
    assert!(store.token().is_none());
}

#[test]
fn unauthorized_retries_with_a_replaced_token() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    let c = client(&f, &store);
    assert!(c.connected());
    store.put(&token("b", "r2", 3600));
    f.state.lock().unwrap().api_replies.extend([(401, None, json!({})), ok_data(json!({"ok": 1}))]);
    assert_eq!(c.query("q", Value::Null).unwrap(), json!({"ok": 1}));
    let s = f.state.lock().unwrap();
    assert_eq!(s.api.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert!(store.token().is_some());
}

#[test]
fn the_rate_limit_stops_requests_until_the_wait_is_over() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.push((429, Some(("Retry-After", "120".into())), json!({})));
    let c = client(&f, &store);
    let err = c.query("q", Value::Null).unwrap_err();
    assert!(matches!(err, Error::RateLimited(_)));
    assert!(err.to_string().starts_with("Buffer's rate limit was reached; try again in 1"), "{err}");
    assert!(c.rate_limit().is_some());
    assert!(matches!(c.query("q", Value::Null), Err(Error::RateLimited(_))));
    assert_eq!(f.state.lock().unwrap().api.len(), 1, "no request while waiting");
    c.reset_rate_limit();
    c.query("q", Value::Null).unwrap();
}

#[test]
fn graphql_errors_surface() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.push((200, None, json!({"errors": [{"message": "Not allowed"}], "data": null})));
    let c = client(&f, &store);
    assert_eq!(c.query("q", Value::Null).unwrap_err().to_string(), "Buffer: Not allowed");
}

#[test]
fn a_personal_key_is_never_the_sign_in() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.push((401, None, json!({})));
    let c = client(&f, &store);
    assert_eq!(c.query_with_key("pk", "q", Value::Null), Err(Error::BadKey));
    assert!(store.token().is_some(), "a refused key must not sign out");
    assert_eq!(f.state.lock().unwrap().api[0].0, "pk");
}

#[test]
fn refresh_uses_the_tokens_own_app() {
    let f = fake();
    let store = Shared::default();
    let mut t = token("a", "r", 10);
    t.client_id = "custom-app".into();
    store.put(&t);
    f.state.lock().unwrap().token_replies.push((200, json!({"access_token": "n", "refresh_token": "r2", "expires_in": 60})));
    let mut c = client(&f, &store);
    c.credentials = Box::new(|| ("custom-app".into(), "shh".into()));
    c.query("q", Value::Null).unwrap();
    let s = f.state.lock().unwrap();
    assert_eq!(s.token_forms[0]["client_id"], "custom-app");
    assert_eq!(s.token_forms[0]["client_secret"], "shh");
    assert_eq!(store.token().unwrap().client_id, "custom-app");
}

/// Plays the browser: follows the consent URL's redirect to the loopback.
fn browser(redirect_state: impl Fn(&str) -> String + Send + Sync + 'static, code: &'static str) -> impl Fn(&str) -> Result<(), String> {
    let redirect_state = Arc::new(redirect_state);
    move |consent: &str| {
        let u = url::Url::parse(consent).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["redirect_uri"], relay_buffer::client::REDIRECT_URI);
        let state = q["state"].clone();
        let port = state.split('.').next().unwrap().to_string();
        let rs = redirect_state.clone();
        std::thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
            // Something else on this machine tries first with a wrong state.
            let _ = agent.get(&format!("http://127.0.0.1:{port}/oauth/callback?state=wrong&code=evil")).call();
            let st = rs(&state);
            let _ = agent.get(&format!("http://127.0.0.1:{port}/oauth/callback?state={st}&code={code}")).call();
        });
        Ok(())
    }
}

#[test]
fn connect_uses_pkce_and_ignores_a_wrong_state() {
    let f = fake();
    let store = Shared::default();
    f.state.lock().unwrap().token_replies.push((200, json!({"access_token": "a", "refresh_token": "r", "expires_in": 3600})));
    let c = client(&f, &store);
    c.connect(&browser(|s| url::form_urlencoded::byte_serialize(s.as_bytes()).collect(), "good")).unwrap();
    let s = f.state.lock().unwrap();
    assert_eq!(s.token_forms.len(), 1, "the wrong state's code was never redeemed");
    let form = &s.token_forms[0];
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "good");
    assert_eq!(form["code_verifier"].len(), 43);
    assert!(!form.contains_key("client_secret"));
    assert_eq!(store.token().unwrap().access_token, "a");
    assert_eq!(store.token().unwrap().client_id, DEFAULT_CLIENT_ID);
}

#[test]
fn connect_reports_a_refusal_and_honours_cancelling() {
    let f = fake();
    let store = Shared::default();
    let c = Arc::new(client(&f, &store));
    let refuse = |consent: &str| {
        let u = url::Url::parse(consent).unwrap();
        let state = u.query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
        let port = state.split('.').next().unwrap().to_string();
        std::thread::spawn(move || {
            let enc: String = url::form_urlencoded::byte_serialize(state.as_bytes()).collect();
            let _ = ureq::get(&format!("http://127.0.0.1:{port}/oauth/callback?state={enc}&error=access_denied")).call();
        });
        Ok(())
    };
    assert_eq!(c.connect(&refuse).unwrap_err(), "Buffer refused the request (access_denied)");

    let c2 = c.clone();
    let t = std::thread::spawn(move || c2.connect(&|_: &str| Ok(())));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(c.connect(&|_: &str| Ok(())).unwrap_err(), "a Buffer sign-in is already waiting in your browser");
    c.cancel_sign_in();
    assert_eq!(t.join().unwrap().unwrap_err(), relay_buffer::oauth::ERR_APP_CHANGED);
    assert!(store.token().is_none());
}

#[test]
fn posts_and_channels() {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"createPost": {"post": {"id": "p1"}}})),
        ok_data(json!({"createPost": {"message": "Channel paused"}})),
        ok_data(json!({"account": {"name": "N", "email": "e", "organizations": [{"id": "o1"}, {"id": "o2"}]}})),
        ok_data(json!({"channels": [{"id": "c1", "postingSchedule": null}]})),
        ok_data(json!({"channels": [{"id": "c2"}]})),
    ]);
    let c = client(&f, &store);
    let text = "Say \"hi\"\nand } { $x";
    assert_eq!(c.create_post("c1", text, &Timing::Draft).unwrap(), "p1");
    assert_eq!(c.create_post("c1", "x", &Timing::Queue).unwrap_err().to_string(), "Buffer: Channel paused");
    assert_eq!(c.create_post("", "x", &Timing::Queue).unwrap_err().to_string(), "choose a channel");
    assert_eq!(c.create_post("c", "  ", &Timing::Queue).unwrap_err().to_string(), "the post is empty");
    let past = Timestamp::now() - SignedDuration::from_secs(60);
    assert_eq!(c.create_post("c", "x", &Timing::Schedule(past)).unwrap_err().to_string(), "pick a time in the future");
    let channels = c.channels().unwrap();
    assert_eq!(channels.iter().map(|c| c["id"].as_str().unwrap()).collect::<Vec<_>>(), ["c1", "c2"]);
    assert_eq!(channels[0]["postingSchedule"], json!([]));

    let s = f.state.lock().unwrap();
    let q = s.api[0].1["query"].as_str().unwrap();
    // The text goes in quoted: it can't end the string or the input.
    assert!(q.contains(r#"text: "Say \"hi\"\nand } { $x", channelId: "c1", schedulingType: automatic, mode: addToQueue, saveToDraft: true"#), "{q}");
    assert_eq!(s.api[3].1["variables"]["org"], "o1");
    assert_eq!(s.api[4].1["variables"]["org"], "o2");
}
