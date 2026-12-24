//! BufferService with a fake Relay (the articles capability, the plugin's
//! storage) and a fake Buffer.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use common::*;
use relay_buffer::service::{BufferService, EVAL_NOTE, Host};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeRelay {
    /// Local articles by ID (post JSON).
    posts: Mutex<HashMap<String, Value>>,
    stored: Mutex<HashMap<String, Vec<u8>>>,
    events: Mutex<Vec<String>>,
    payloads: Mutex<Vec<(String, Value)>>,
    calls: Mutex<Vec<String>>,
}

impl Host for FakeRelay {
    fn articles(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.calls.lock().unwrap().push(method.to_string());
        let id = args
            .first()
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut posts = self.posts.lock().unwrap();
        match method {
            "List" => Ok(json!({"posts": posts
                .values()
                .map(|p| json!({"id": p["id"], "local": true, "promotions": p["promotions"].as_array().map_or(0, Vec::len)}))
                .collect::<Vec<_>>()})),
            "Get" => posts.get(&id).cloned().ok_or("no such post".into()),
            "PublishedURL" => match posts.get(&id).map(|p| p["devtoUrl"].as_str().unwrap_or("").to_string()) {
                Some(u) if !u.is_empty() => Ok(u.into()),
                _ => Err("publish the article on Dev.to first".into()),
            },
            "PromotionURL" => Ok(posts
                .values()
                .find(|p| p["promotions"].as_array().into_iter().flatten().any(|pr| pr["bufferId"] == id))
                .map_or(json!(""), |p| p["devtoUrl"].clone())),
            "RecordPromotion" => {
                let p = posts.get_mut(&id).ok_or("no such post")?;
                p["promotions"].as_array_mut().unwrap().push(args[1].clone());
                Ok(p.clone())
            }
            "Article" => Ok(json!({"published": true, "page_views_count": 12, "public_reactions_count": 3, "comments_count": 1, "url": "u"})),
            _ => Err(format!("articles.{method} isn't offered")),
        }
    }
    fn emit(&self, event: &str, data: Value) {
        self.payloads.lock().unwrap().push((event.into(), data));
        self.events.lock().unwrap().push(event.into());
    }
    fn open_url(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn load(&self, key: &str) -> Option<Vec<u8>> {
        self.stored.lock().unwrap().get(key).cloned()
    }
    fn store(&self, key: &str, value: Option<&[u8]>) {
        let mut s = self.stored.lock().unwrap();
        match value {
            Some(v) => s.insert(key.into(), v.to_vec()),
            None => s.remove(key),
        };
    }
    fn secret(&self, _: &str) -> String {
        String::new()
    }
    fn set_secret(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn log(&self, _: &str, message: &str) {
        assert!(
            !message.contains("Hello readers"),
            "post text was logged: {message}"
        );
    }
}

fn setup() -> (Fake, Arc<FakeRelay>, Arc<BufferService>) {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    let relay = Arc::new(FakeRelay::default());
    relay.posts.lock().unwrap().insert("p1".into(), json!({"id": "p1", "title": "T", "devtoId": 7, "devtoUrl": "https://dev.to/me/t-1", "promotions": []}));
    relay.posts.lock().unwrap().insert(
        "draft".into(),
        json!({"id": "draft", "title": "D", "devtoId": 0, "devtoUrl": "", "promotions": []}),
    );
    let svc = BufferService::new(client(&f, &store), relay.clone(), true);
    (f, relay, svc)
}

fn sent_text(f: &Fake, i: usize) -> String {
    f.state.lock().unwrap().api[i].1["query"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_promotion_always_carries_the_link() {
    let (f, relay, svc) = setup();
    f.state
        .lock()
        .unwrap()
        .api_replies
        .push(ok_data(json!({"createPost": {"post": {"id": "b1"}}})));
    let promo = json!({"postId": "p1", "channelId": "c1", "channel": "Me", "service": "mastodon", "text": "Hello readers", "timing": "queue", "dueAt": "0001-01-01T00:00:00Z"});
    let p = svc.handle("Promote", &[promo]).unwrap();
    assert_eq!(p["promotions"][0]["bufferId"], "b1");
    assert_eq!(p["promotions"][0]["dueAt"], Value::Null);
    let q = sent_text(&f, 0);
    assert!(
        q.contains(r#"Hello readers\n\nhttps://dev.to/me/t-1\n\n"#),
        "{q}"
    );
    assert!(q.contains(EVAL_NOTE));
    // No live article, no promotion; nothing reaches Buffer.
    let err = svc
        .handle(
            "Promote",
            &[json!({"postId": "draft", "channelId": "c1", "text": "x", "timing": "queue"})],
        )
        .unwrap_err();
    assert_eq!(err, "publish the article on Dev.to first");
    assert_eq!(f.state.lock().unwrap().api.len(), 1);
    assert_eq!(
        svc.handle("PromotionIndex", &[]).unwrap(),
        json!({"b1": {"postId": "p1", "title": "T"}})
    );

    // Editing it keeps the link.
    f.state.lock().unwrap().api_replies.push(ok_data(
        json!({"editPost": {"post": {"id": "b1", "text": "new"}}}),
    ));
    svc.handle(
        "EditPost",
        &[json!({"id": "b1", "text": "Changed", "dueAt": "0001-01-01T00:00:00Z"})],
    )
    .unwrap();
    let v = &f.state.lock().unwrap().api[1].1["variables"]["input"];
    assert_eq!(
        v["text"],
        format!("Changed\n\nhttps://dev.to/me/t-1\n\n{EVAL_NOTE}")
    );
    assert!(v.get("dueAt").is_none());
    drop(relay);
}

#[test]
fn compose_reports_each_channel() {
    let (f, _, svc) = setup();
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"createPost": {"post": {"id": "x1"}}})),
        ok_data(json!({"createPost": {"message": "Channel paused"}})),
    ]);
    let r = svc.handle("Compose", &[json!({"channelIds": ["c1", "c2", "c1", ""], "text": "Hello readers", "timing": "draft"})]).unwrap();
    assert_eq!(
        r,
        json!([{"channelId": "c1", "postId": "x1", "error": ""}, {"channelId": "c2", "postId": "", "error": "Buffer: Channel paused"}])
    );
    assert!(!sent_text(&f, 0).contains("dev.to"));
}

#[test]
fn only_pending_promotions_are_removed() {
    let (f, relay, svc) = setup();
    relay.posts.lock().unwrap().get_mut("p1").unwrap()["promotions"] =
        json!([{"bufferId": "q"}, {"bufferId": "s"}]);
    f.state.lock().unwrap().api_replies.extend([
        // Newest first: s, then q.
        ok_data(json!({"post": {"id": "s", "status": "sent"}})),
        ok_data(json!({"post": {"id": "q", "status": "scheduled"}})),
        ok_data(json!({"deletePost": {"id": "q"}})),
    ]);
    assert_eq!(
        svc.handle("RemoveScheduledPromotions", &[json!("p1")])
            .unwrap(),
        1
    );
    assert_eq!(
        f.state.lock().unwrap().api[2].1["variables"]["input"]["id"],
        "q"
    );
}

#[test]
fn the_cache_survives_and_sign_out_drops_it() {
    let (f, relay, svc) = setup();
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"account": {"name": "", "email": "me@buffer.com", "organizations": [{"id": "o1"}]}})),
        ok_data(json!({"channels": [{"id": "c1"}]})),
        ok_data(json!({"posts": {"edges": [{"node": {"id": "p", "text": "Hello readers"}}], "pageInfo": {"hasNextPage": false, "endCursor": ""}}})),
    ]);
    let o = svc.handle("Overview", &[]).unwrap();
    assert_eq!(o["account"], "me@buffer.com");
    assert!(o.get("staff").is_none());
    let q = json!({"organizationId": "o1", "statuses": ["sent"], "channelIds": []});
    svc.handle("Posts", std::slice::from_ref(&q)).unwrap();
    assert!(relay.stored.lock().unwrap().contains_key("cache"));
    assert_eq!(
        svc.handle("CachedPosts", std::slice::from_ref(&q)).unwrap()["posts"][0]["id"],
        "p"
    );
    assert_eq!(
        svc.handle("Cached", &[]).unwrap()["overview"]["channels"][0]["id"],
        "c1"
    );
    svc.handle("Disconnect", &[]).unwrap();
    assert!(!relay.stored.lock().unwrap().contains_key("cache"));
    assert_eq!(
        svc.handle("Cached", &[]).unwrap(),
        json!({"connected": false, "overview": null})
    );
    assert!(
        relay
            .events
            .lock()
            .unwrap()
            .contains(&"buffer:changed".to_string())
    );
}

#[test]
fn failed_posts_are_reported_once() {
    let (f, relay, svc) = setup();
    let failed = || {
        ok_data(
            json!({"posts": {"edges": [{"node": {"id": "e1", "error": {"message": "token expired"}}}], "pageInfo": {}}}),
        )
    };
    let acct = || ok_data(json!({"account": {"organizations": [{"id": "o1"}]}}));
    f.state
        .lock()
        .unwrap()
        .api_replies
        .extend([acct(), failed(), acct(), failed()]);
    svc.watch_once();
    svc.watch_once();
    let sent = relay.payloads.lock().unwrap();
    let sent: Vec<&Value> = sent.iter().filter(|(e, _)| e == "buffer:failed").map(|(_, d)| d).collect();
    assert_eq!(sent[0]["new"][0]["id"], "e1");
    assert_eq!(sent[0]["new"][0]["error"], "token expired");
    assert_eq!(
        relay
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| *e == "buffer:failed")
            .count(),
        1
    );
    assert_eq!(
        svc.handle("LastFailed", &[]).unwrap()[0]["error"],
        "token expired"
    );
}

#[test]
fn a_failure_is_first_reported_in_one_launch_only() {
    let (f, relay, svc) = setup();
    let failed = |posts: &[(&str, &str)]| {
        let edges: Vec<Value> = posts
            .iter()
            .map(|(id, due)| json!({"node": {"id": id, "dueAt": due, "error": {"message": "x"}}}))
            .collect();
        ok_data(json!({"posts": {"edges": edges, "pageInfo": {}}}))
    };
    let acct = || ok_data(json!({"account": {"organizations": [{"id": "o1"}]}}));
    // Each service is one launch of Relay, over the same stored values.
    let launch = |svc: &BufferService, posts: &[(&str, &str)]| {
        f.state
            .lock()
            .unwrap()
            .api_replies
            .extend([acct(), failed(posts)]);
        svc.watch_once();
        let new = relay.payloads.lock().unwrap().pop().unwrap().1["new"].clone();
        new.as_array()
            .unwrap()
            .iter()
            .map(|p| (p["id"].as_str().unwrap().to_string(), p["firstReport"] == true))
            .collect::<Vec<_>>()
    };
    let again = || {
        let store = Shared::default();
        store.put(&token("a", "r", 3600));
        BufferService::new(client(&f, &store), relay.clone(), true)
    };
    let (mon, tue) = ("2026-12-21T10:00:00Z", "2026-12-22T10:00:00Z");
    assert_eq!(launch(&svc, &[("e1", mon)]), [("e1".to_string(), true)]);
    // The app still hears about e1 after a restart, but not as a first report.
    assert_eq!(
        launch(&again(), &[("e1", mon), ("e2", mon)]),
        [("e1".to_string(), false), ("e2".to_string(), true)]
    );
    // Retried, then failed again.
    assert_eq!(launch(&again(), &[("e1", tue)]), [("e1".to_string(), true)]);
    // Signing out drops what was remembered.
    svc.handle("Disconnect", &[]).unwrap();
    assert!(!relay.stored.lock().unwrap().contains_key("reported-failed"));
}

#[test]
fn insights_from_both_services() {
    let (f, relay, svc) = setup();
    relay.posts.lock().unwrap().get_mut("p1").unwrap()["promotions"] =
        json!([{"bufferId": "b1", "channel": "Me", "at": "2026-12-13T10:00:00Z"}]);
    f.state.lock().unwrap().api_replies.push(ok_data(json!({"p0": {"id": "b1", "metrics": [{"type": "likes", "name": "Likes", "value": 4, "unit": ""}], "metricsUpdatedAt": null}})));
    let i = svc
        .handle("Insights", &[json!("p1"), json!(false)])
        .unwrap();
    assert_eq!(i["devto"]["views"], 12);
    assert_eq!(i["buffer"], "ok");
    assert_eq!(i["promotions"][0]["metrics"][0]["value"], 4);
    // Cached for an hour.
    svc.handle("Insights", &[json!("p1"), json!(false)])
        .unwrap();
    assert_eq!(f.state.lock().unwrap().api.len(), 1);
    // Until the key changes in Settings.
    svc.handle("ForgetInsights", &[]).unwrap();
    f.state.lock().unwrap().api_replies.push(ok_data(json!({"p0": {"id": "b1", "metrics": [], "metricsUpdatedAt": null}})));
    svc.handle("Insights", &[json!("p1"), json!(false)])
        .unwrap();
    assert_eq!(f.state.lock().unwrap().api.len(), 2);
    // A refusal asks for a personal key.
    f.state.lock().unwrap().api_replies.push((
        200,
        None,
        json!({"errors": [{"message": "Missing scope: insights"}], "data": null}),
    ));
    assert_eq!(
        svc.handle("Insights", &[json!("p1"), json!(true)]).unwrap()["buffer"],
        "needs-key"
    );
}

#[test]
fn a_promotion_made_after_insights_is_not_shown_as_deleted() {
    let (f, relay, svc) = setup();
    relay.posts.lock().unwrap().get_mut("p1").unwrap()["promotions"] = json!([{"bufferId": "b1"}]);
    let row = |id: &str| json!({"id": id, "metrics": [], "metricsUpdatedAt": null});
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"p0": row("b1")})),
        ok_data(json!({"createPost": {"post": {"id": "b2"}}})),
        ok_data(json!({"p0": row("b1"), "p1": row("b2")})),
    ]);
    let insights = || {
        svc.handle("Insights", &[json!("p1"), json!(false)])
            .unwrap()
    };
    insights();
    svc.handle(
        "Promote",
        &[json!({"postId": "p1", "channelId": "c1", "text": "Hello readers", "timing": "queue"})],
    )
    .unwrap();
    let i = insights();
    assert_eq!(i["promotions"][1]["bufferId"], "b2");
    assert_eq!(i["promotions"][1]["found"], true);
    // The new answer is cached.
    insights();
    assert_eq!(f.state.lock().unwrap().api.len(), 3);
}

#[test]
fn insights_cover_more_than_fifty_promotions() {
    let (f, relay, svc) = setup();
    let ids: Vec<String> = (0..60).map(|i| format!("b{i}")).collect();
    relay.posts.lock().unwrap().get_mut("p1").unwrap()["promotions"] =
        ids.iter().map(|id| json!({"bufferId": id})).collect();
    let row = |id: &str| json!({"id": id, "metrics": [], "metricsUpdatedAt": null});
    let batch = |ids: &[String]| {
        ok_data(Value::Object(
            ids.iter().enumerate().map(|(i, id)| (format!("p{i}"), row(id))).collect(),
        ))
    };
    f.state.lock().unwrap().api_replies.extend([batch(&ids[..50]), batch(&ids[50..])]);
    let i = svc
        .handle("Insights", &[json!("p1"), json!(false)])
        .unwrap();
    let promos = i["promotions"].as_array().unwrap();
    assert_eq!(promos.len(), 60);
    // The newest ten used to show as deleted from Buffer.
    assert!(promos.iter().all(|p| p["found"] == true), "{promos:?}");
    assert_eq!(f.state.lock().unwrap().api.len(), 2);
    // Cached, all sixty of them.
    svc.handle("Insights", &[json!("p1"), json!(false)])
        .unwrap();
    assert_eq!(f.state.lock().unwrap().api.len(), 2);
}

#[test]
fn a_linked_post_is_not_linked_twice() {
    let (_f, relay, svc) = setup();
    relay.posts.lock().unwrap().get_mut("p1").unwrap()["promotions"] =
        json!([{"bufferId": "b1"}]);
    assert_eq!(svc.promotion_index().unwrap()["b1"]["postId"], "p1");
    let e = svc
        .handle("LinkPromotion", &[json!("p1"), json!("b1")])
        .unwrap_err();
    assert!(e.to_string().contains("already linked"), "{e}");
}
