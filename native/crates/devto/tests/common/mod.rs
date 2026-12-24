//! A fake Forem for the tests: enough of Dev.to's articles API for a post's
//! whole life. Deleting happens on Dev.to's site (the API has none), so
//! tests remove articles themselves.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use relay_devto::forem::Article;
use serde_json::{Map, Value};

#[derive(Default)]
pub struct Fake {
    pub next: i64,
    pub articles: BTreeMap<i64, Article>,
    pub puts: Vec<Map<String, Value>>,
    /// The article list is refused, as when Dev.to rate-limits it.
    pub list_fails: bool,
    /// Runs once while the next write is out, before it's answered.
    pub during: Option<Box<dyn FnOnce() + Send>>,
}

pub struct Forem_ {
    pub state: Arc<Mutex<Fake>>,
    pub base: String,
}

pub fn now() -> String {
    jiff::Timestamp::now().to_string()
}

fn apply(a: &mut Article, inp: &Map<String, Value>) {
    if let Some(v) = inp.get("title").and_then(Value::as_str) {
        a.title = v.into();
    }
    if let Some(v) = inp.get("body_markdown").and_then(Value::as_str) {
        a.body_markdown = v.into();
    }
    if let Some(v) = inp.get("ai_disclosure_level").and_then(Value::as_str) {
        a.ai_disclosure_level = v.into();
    }
    if let Some(v) = inp.get("published").and_then(Value::as_bool) {
        a.published = v;
        if v {
            a.published_at = now();
        }
    }
}

pub fn fake() -> Forem_ {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}/api", server.server_addr().to_ip().unwrap());
    let state = Arc::new(Mutex::new(Fake { next: 100, ..Default::default() }));
    let st = state.clone();
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let reply = |code: u16, body: String| tiny_http::Response::from_string(body).with_status_code(code);
            let key_ok = req.headers().iter().any(|h| h.field.equiv("api-key") && h.value == "test-key");
            if !key_ok {
                let _ = req.respond(reply(401, r#"{"error":"unauthorized"}"#.into()));
                continue;
            }
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            let inp: Map<String, Value> = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v.get("article").and_then(Value::as_object).cloned())
                .unwrap_or_default();
            let path = req.url().split('?').next().unwrap_or("").trim_start_matches("/api").to_string();
            if req.method().as_str() != "GET" {
                let during = st.lock().unwrap().during.take();
                if let Some(during) = during {
                    during();
                }
            }
            let mut f = st.lock().unwrap();
            let (code, out) = match (req.method().as_str(), path.as_str()) {
                ("GET", "/articles/me/all") if f.list_fails => (429, r#"{"error":"rate limited"}"#.into()),
                ("GET", "/articles/me/all") => (200, serde_json::to_string(&f.articles.values().collect::<Vec<_>>()).unwrap()),
                ("POST", "/articles") => {
                    f.next += 1;
                    let id = f.next;
                    let mut a = Article { id, url: format!("https://dev.to/me/post-{id}"), created_at: now(), ..Default::default() };
                    apply(&mut a, &inp);
                    f.articles.insert(id, a.clone());
                    (201, serde_json::to_string(&a).unwrap())
                }
                ("PUT", p) if p.starts_with("/articles/") => {
                    let id: i64 = p["/articles/".len()..].parse().unwrap_or(0);
                    f.puts.push(inp.clone());
                    match f.articles.get_mut(&id) {
                        Some(a) => {
                            apply(a, &inp);
                            (200, serde_json::to_string(a).unwrap())
                        }
                        None => (404, r#"{"error":"not found"}"#.into()),
                    }
                }
                _ => (400, r#"{"error":"unexpected"}"#.into()),
            };
            drop(f);
            let _ = req.respond(reply(code, out));
        }
    });
    Forem_ { state, base }
}

impl Forem_ {
    pub fn get(&self, id: i64) -> Article {
        self.state.lock().unwrap().articles[&id].clone()
    }
}

