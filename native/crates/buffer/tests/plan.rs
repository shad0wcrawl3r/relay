//! The buffer-planning capability (content items) against a fake Buffer.

mod common;

use common::*;
use serde_json::{Value, json};

fn setup() -> (Fake, relay_buffer::client::Client) {
    let f = fake();
    let store = Shared::default();
    store.put(&token("a", "r", 3600));
    let c = client(&f, &store);
    (f, c)
}

fn vars(f: &Fake, i: usize) -> Value {
    f.state.lock().unwrap().api[i].1["variables"].clone()
}

#[test]
fn content_items_page_through() {
    let (f, c) = setup();
    let node = |id: &str| json!({"node": {"id": id, "body": {"__typename": "DraftContent", "text": "t", "assets": []}, "tags": []}});
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"contentItems": {"edges": [node("a")], "pageInfo": {"hasNextPage": true, "endCursor": "c1"}}})),
        ok_data(json!({"contentItems": {"edges": [node("b")], "pageInfo": {"hasNextPage": false, "endCursor": ""}}})),
    ]);
    let items = c.planning("ContentItems", &[json!("org1")]).unwrap();
    assert_eq!(items.as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(items[0]["draft"]["text"], "t");
    assert_eq!(vars(&f, 0)["input"]["organizationId"], "org1");
    assert_eq!(vars(&f, 0).get("after"), None);
    assert_eq!(vars(&f, 1)["after"], "c1");
    assert!(c.planning("ContentItems", &[json!("")]).unwrap_err().contains("choose a Buffer organization"));
}

#[test]
fn cards_are_made_moved_and_dated() {
    let (f, c) = setup();
    f.state.lock().unwrap().api_replies.extend([
        ok_data(json!({"createTag": {"tag": {"id": "t9", "name": "Relay: Ready", "color": "#3b82f6"}}})),
        ok_data(json!({"createContentItemDraft": {"contentItem": {"id": "n1", "title": "Plan", "body": {"__typename": "DraftContent", "text": "Plan"}}}})),
        ok_data(json!({"updateContentItem": {"contentItem": {"id": "n1"}}})),
        ok_data(json!({"updateContentItemDraft": {"contentItem": {"id": "n1"}}})),
        ok_data(json!({"updateContentItemDraft": {"message": "Nope"}})),
    ]);
    let t = c.planning("CreateTag", &[json!("org1"), json!("Relay: Ready"), json!("#3b82f6")]).unwrap();
    assert_eq!(t["id"], "t9");
    let it = c.planning("CreateContentItem", &[json!({"organizationId": "org1", "title": " Plan ", "text": "", "tagIds": ["t9"], "targetDate": "2026-12-24"})]).unwrap();
    assert_eq!(it["id"], "n1");
    let input = &vars(&f, 1)["input"];
    assert_eq!(input["draft"]["text"], "Plan", "the title stands in for empty text");
    assert_eq!(input["targetDate"], "2026-12-24T12:00:00Z");
    assert_eq!(input["tagIds"], json!(["t9"]));
    c.planning("EditContentItem", &[json!({"id": "n1", "targetDate": ""})]).unwrap();
    assert_eq!(vars(&f, 2)["input"], json!({"id": "n1", "targetDate": null}));
    c.planning("SetContentItemTags", &[it.clone(), json!(["l1", "t9"])]).unwrap();
    assert_eq!(vars(&f, 3)["input"]["tagIds"], json!(["l1", "t9"]));
    assert_eq!(vars(&f, 3)["input"]["draft"]["text"], "Plan");
    assert_eq!(c.planning("SetContentItemTags", &[it.clone(), json!([])]).unwrap_err(), "Buffer: Nope");
    // Cards with posts or attachments aren't retagged.
    let posted = json!({"id": "p", "draft": null, "posts": []});
    assert!(c.planning("SetContentItemTags", &[posted, json!([])]).unwrap_err().contains("already has posts"));
    let assets = json!({"id": "p", "draft": {"text": "x", "hasAssets": true}});
    assert!(c.planning("SetContentItemTags", &[assets, json!([])]).unwrap_err().contains("attachments"));
    assert_eq!(f.state.lock().unwrap().api.len(), 5);
    assert!(c.planning("CreateContentItem", &[json!({"organizationId": "o", "title": " ", "text": ""})]).unwrap_err().contains("empty"));
    assert!(c.planning("DeletePost", &[]).unwrap_err().contains("isn't offered"));
}
