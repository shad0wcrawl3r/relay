//! A post's whole life against a fake Forem, as Go's devto_lifecycle_test.go:
//! send a draft, publish, unpublish, the delete link, gone after a delete
//! on Dev.to, unlink; old disclosure lines; edits made on Dev.to.

mod common;

use common::{Forem_, fake};
use relay_devto::forem::Forem;
use relay_devto::posts::{Post, Promotion, Store, new_id};
use relay_devto::service::PostService;
use serde_json::Value;

fn service(f: &Forem_) -> PostService {
    service_on(f, std::env::temp_dir().join(format!("relay-devto-life-{}", new_id())))
}

/// A service over `dir` with nothing synced yet, as after a restart.
fn service_on(f: &Forem_, dir: std::path::PathBuf) -> PostService {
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

    // What relay-core asks for Buffer and Insights.
    assert_eq!(s.handle("Article", &[id.into()]).unwrap()["id"], id);
    assert!(s.handle("Article", &[999.into()]).unwrap().is_null());
    assert_eq!(s.handle("ArticleBody", &[p.id.clone().into()]).unwrap(), "Hello.\n");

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
fn text_typed_while_a_request_is_out_survives() {
    let f = fake();
    let s = std::sync::Arc::new(service(&f));
    let id = draft(&s, "Slow", "first", "none").id;
    // The editor autosaves its copy while the request is out.
    let type_during = |text: &'static str| {
        let (s2, id2) = (s.clone(), id.clone());
        let stale = s.store.get(&id).unwrap();
        f.state.lock().unwrap().during = Some(Box::new(move || {
            let mut p = stale;
            assert_eq!(p.id, id2);
            p.body = text.into();
            s2.save(p).unwrap();
        }));
    };
    type_during("typed during send");
    let sent = s.send(&id, false).unwrap();
    assert_eq!(sent["post"]["body"], "typed during send");
    let dev = sent["post"]["devtoId"].as_i64().unwrap();
    assert_eq!(f.get(dev).body_markdown, "first");
    type_during("typed during publish");
    assert_eq!(s.publish(&id).unwrap().body, "typed during publish");
    type_during("typed during unpublish");
    assert_eq!(s.unpublish(&id).unwrap().body, "typed during unpublish");

    // A copy from before the send must not forget the article.
    let mut stale = s.store.get(&id).unwrap();
    (stale.meta.devto_id, stale.meta.devto_url, stale.meta.sent_at) = (0, String::new(), None);
    assert_eq!(s.save(stale).unwrap().meta.devto_id, dev);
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

/// The local file says nothing about what Dev.to would publish, and nor does
/// an earlier sync: without a fresh copy, publishing is refused.
#[test]
fn publish_refused_without_devtos_copy() {
    let f = fake();
    let s = service(&f);
    let p = draft(&s, "Pics", "<INSERT IMAGE HERE: a cat>\n", "");
    let id = s.send(&p.id, false).unwrap()["post"]["devtoId"].as_i64().unwrap();
    // Swapped out locally only, after sending.
    let mut local = s.store.get(&p.id).unwrap();
    local.body = "![a cat](x.png)\n".into();
    s.store.save(local).unwrap();
    let refused = |s: &PostService| {
        let err = s.publish(&p.id).unwrap_err();
        assert!(err.contains("couldn't check Dev.to's copy"), "{err}");
        assert!(!f.get(id).published);
    };

    // The list fails: first with nothing cached, then with a stale clean copy.
    f.state.lock().unwrap().list_fails = true;
    refused(&service_on(&f, s.store.dir.clone()));
    f.state.lock().unwrap().list_fails = false;
    f.state.lock().unwrap().articles.get_mut(&id).unwrap().body_markdown = "clean\n".into();
    s.sync().unwrap();
    f.state.lock().unwrap().articles.get_mut(&id).unwrap().body_markdown = "<INSERT IMAGE HERE: a dog>\n".into();
    f.state.lock().unwrap().list_fails = true;
    refused(&s);

    // A list that answers without the article is no better.
    f.state.lock().unwrap().list_fails = false;
    let article = f.state.lock().unwrap().articles.remove(&id).unwrap();
    let err = s.publish(&p.id).unwrap_err();
    assert!(err.contains("couldn't check Dev.to's copy"), "{err}");
    assert!(f.state.lock().unwrap().puts.is_empty(), "nothing was published");
    f.state.lock().unwrap().articles.insert(id, article);
    assert!(s.publish(&p.id).unwrap_err().contains("image placeholders"));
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

/// Ship's draft through the articles capability: a new post, whatever id or
/// Dev.to state the caller sends.
#[test]
fn create_draft_only_makes_new_posts() {
    let f = fake();
    let s = service(&f);
    let old = draft(&s, "Mine", "keep me", "none");
    let v = serde_json::json!({
        "id": old.id, "title": "Offline sync", "tags": ["rust", "sqlite", "a", "b", "c"], "ai": "assisted",
        "devtoId": 99, "devtoUrl": "https://dev.to/x", "body": "Body\n",
        "planeItems": [{"projectId": "p1", "itemId": "i1"}],
        "promotions": [{"bufferId": "b1", "channel": "c", "at": "2026-12-01T00:00:00Z"}],
    });
    let out = s.handle("CreateDraft", &[v]).unwrap();
    assert_ne!(out["id"], old.id.as_str());
    let p = s.store.get(out["id"].as_str().unwrap()).unwrap();
    assert_eq!((p.meta.title.as_str(), p.meta.ai.as_str(), p.body.as_str()), ("Offline sync", "assisted", "Body\n"));
    assert_eq!(p.meta.tags.len(), 4);
    assert_eq!((p.meta.devto_id, p.meta.devto_url.as_str(), p.meta.promotions.len()), (0, "", 0));
    assert_eq!(p.meta.plane_items[0].item_id, "i1");
    assert_eq!(s.store.get(&old.id).unwrap().body, "keep me", "the old post is untouched");
    assert!(relay_devto::ARTICLES.contains(&"CreateDraft"));
}

/// The list keeps the `devto-<n>` row until the first open returns, so a
/// double-click opens it twice: both must land on one local post.
#[test]
fn opening_an_article_twice_imports_it_once() {
    let f = fake();
    let elsewhere = service(&f);
    let p = draft(&elsewhere, "Remote", "body\n", "");
    let dev = elsewhere.send(&p.id, false).unwrap()["post"]["devtoId"].as_i64().unwrap();
    let remote = format!("devto-{dev}");

    let s = service(&f);
    s.sync().unwrap();
    let ids: Vec<String> = std::thread::scope(|sc| {
        let opens: Vec<_> = (0..8).map(|_| sc.spawn(|| s.get(&remote).unwrap().id)).collect();
        opens.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    assert_eq!(s.get(&remote).unwrap().id, ids[0]);
    assert_eq!(s.store.list().unwrap().len(), 1);
}
