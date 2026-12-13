//! A post's whole life against a fake Forem, as Go's devto_lifecycle_test.go:
//! send a draft, publish, unpublish, the delete link, gone after a delete
//! on Dev.to, unlink; old disclosure lines; edits made on Dev.to.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use relay_devto::forem::{Article, Forem};
use relay_devto::posts::{Post, Promotion, Store, new_id};
use relay_devto::service::PostService;
use serde_json::{Map, Value};

#[derive(Default)]
struct Fake {
    next: i64,
    articles: BTreeMap<i64, Article>,
    puts: Vec<Map<String, Value>>,
}

struct Forem_ {
    state: Arc<Mutex<Fake>>,
    base: String,
}

fn now() -> String {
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

fn fake() -> Forem_ {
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
            let mut f = st.lock().unwrap();
            let (code, out) = match (req.method().as_str(), path.as_str()) {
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
    fn get(&self, id: i64) -> Article {
        self.state.lock().unwrap().articles[&id].clone()
    }
}

fn service(f: &Forem_) -> PostService {
    let dir = std::env::temp_dir().join(format!("relay-devto-life-{}", new_id()));
    PostService::new(Store::new(dir).unwrap(), Forem::new(&f.base), Box::new(|| "test-key".into()), Box::new(|_, _| {}))
}

fn draft(s: &PostService, title: &str, body: &str, ai: &str) -> Post {
    let mut p = Post { body: body.into(), ..Default::default() };
    p.meta.title = title.into();
    p.meta.ai = ai.into();
    s.store.save(p).unwrap()
}

fn row<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["posts"].as_array().unwrap().iter().find(|r| r["id"] == id).unwrap()
}

#[test]
fn lifecycle() {
    let f = fake();
    let s = service(&f);
    let p = draft(&s, "Lifecycle", "Hello.\n", "assisted");

    // An unpublished draft with Dev.to's AI marker, and nothing added to the body.
    let sent = s.send(&p.id, false).unwrap();
    assert!(sent["drift"].is_null());
    let id = sent["post"]["devtoId"].as_i64().unwrap();
    let a = f.get(id);
    assert!(!a.published);
    assert_eq!((a.ai_disclosure_level.as_str(), a.body_markdown.as_str()), ("some_ai", "Hello.\n"));

    s.publish(&p.id).unwrap();
    assert!(f.get(id).published);
    assert_eq!(s.published_url(&p.id).unwrap(), format!("https://dev.to/me/post-{id}"));
    let body = f.get(id).body_markdown;
    s.unpublish(&p.id).unwrap();
    let a = f.get(id);
    assert!(!a.published && a.body_markdown == body);
    let last = f.state.lock().unwrap().puts.last().cloned().unwrap();
    assert_eq!(last.len(), 1, "unpublish sends only published=false: {last:?}");
    assert_eq!(last["published"], false);
    let list = s.sync().unwrap();
    assert_eq!(row(&list, &p.id)["published"], false);
    assert_eq!(row(&list, &p.id)["gone"], false);

    assert_eq!(s.delete_url(&p.id).unwrap(), format!("https://dev.to/me/post-{id}/delete_confirm"));

    // Deleted on Dev.to: a later sync marks it gone; unlink makes it local again.
    f.state.lock().unwrap().articles.remove(&id);
    let mut cur = s.store.get(&p.id).unwrap();
    cur.meta.sent_at = Some(jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1));
    cur.meta.promotions = vec![Promotion { buffer_id: "old".into(), ..Default::default() }];
    s.store.save(cur).unwrap();
    assert_eq!(row(&s.sync().unwrap(), &p.id)["gone"], true);
    let local = s.unlink(&p.id).unwrap();
    assert_eq!(local.meta.devto_id, 0);
    assert!(local.meta.devto_url.is_empty() && local.meta.promotions.is_empty());
    assert_eq!((local.body.as_str(), local.meta.ai.as_str()), ("Hello.\n", "assisted"));
}

#[test]
fn just_sent_draft_isnt_gone() {
    let f = fake();
    let s = service(&f);
    let p = draft(&s, "Fresh", "x", "");
    let id = s.send(&p.id, false).unwrap()["post"]["devtoId"].as_i64().unwrap();
    // Dev.to's list can lag a new draft for a moment.
    f.state.lock().unwrap().articles.remove(&id);
    assert_eq!(row(&s.sync().unwrap(), &p.id)["gone"], false);
}

#[test]
fn publish_refused_with_placeholders() {
    let f = fake();
    let s = service(&f);
    let p = draft(&s, "Pics", "Look:\n<INSERT IMAGE HERE: a cat>\n", "");
    let id = s.send(&p.id, false).unwrap()["post"]["devtoId"].as_i64().unwrap();
    assert!(s.publish(&p.id).unwrap_err().contains("image placeholders"));
    assert!(!f.get(id).published);
    // Swapped in on Dev.to: now it may go live.
    f.state.lock().unwrap().articles.get_mut(&id).unwrap().body_markdown = "Look:\n![a cat](x.png)\n".into();
    s.publish(&p.id).unwrap();
    assert!(f.get(id).published);
}

#[test]
fn edits_on_devto_hold_a_send() {
    let f = fake();
    let s = service(&f);
    let p = draft(&s, "Shared", "v1\n", "");
    let id = s.send(&p.id, false).unwrap()["post"]["devtoId"].as_i64().unwrap();
    f.state.lock().unwrap().articles.get_mut(&id).unwrap().body_markdown = "v1, edited on Dev.to\n".into();
    let mut local = s.store.get(&p.id).unwrap();
    local.body = "v2\n".into();
    s.store.save(local).unwrap();

    let held = s.send(&p.id, false).unwrap();
    assert_eq!(held["drift"]["remoteBody"], "v1, edited on Dev.to\n");
    assert_eq!(held["drift"]["known"], true);
    assert_eq!(f.get(id).body_markdown, "v1, edited on Dev.to\n", "nothing was sent");
    s.send(&p.id, true).unwrap();
    assert_eq!(f.get(id).body_markdown, "v2\n");
}

#[test]
fn legacy_disclosure_migrates() {
    let f = fake();
    let s = service(&f);
    let p = draft(&s, "Old", "Body.\n", "");
    let id = s.send(&p.id, false).unwrap()["post"]["devtoId"].as_i64().unwrap();
    {
        let mut st = f.state.lock().unwrap();
        let a = st.articles.get_mut(&id).unwrap();
        a.body_markdown = "Body.\n\n*This post was written with the help of AI.*\n".into();
        a.ai_disclosure_level = "not_disclosed".into();
    }
    let pulled = s.pull(&p.id).unwrap();
    assert_eq!((pulled.body.as_str(), pulled.meta.ai.as_str()), ("Body.\n", "assisted"));
    s.send(&p.id, false).unwrap();
    let a = f.get(id);
    assert_eq!((a.body_markdown.as_str(), a.ai_disclosure_level.as_str()), ("Body.\n", "some_ai"));
}

#[test]
fn bad_key_and_no_key() {
    let f = fake();
    let dir = std::env::temp_dir().join(format!("relay-devto-life-{}", new_id()));
    let wrong = PostService::new(Store::new(&dir).unwrap(), Forem::new(&f.base), Box::new(|| "nope".into()), Box::new(|_, _| {}));
    assert_eq!(wrong.sync().unwrap()["error"], "Dev.to didn't accept this API key");
    let none = PostService::new(Store::new(&dir).unwrap(), Forem::new(&f.base), Box::new(String::new), Box::new(|_, _| {}));
    let list = none.sync().unwrap();
    assert_eq!((list["error"].as_str(), list["noKey"].as_bool()), (Some(""), Some(true)));
}
