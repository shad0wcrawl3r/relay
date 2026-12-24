//! Events other plugins may listen to (the webhook and Discord plugins):
//! `devto:draft` when a post is sent to Dev.to as a draft or updated, and
//! `devto:published` when it goes live. They carry the article's public
//! fields only: never its body.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// The event for a PostService call's result, if it has one.
pub fn after(method: &str, result: &Value) -> Option<(&'static str, Value)> {
    let (event, post) = match method {
        // Send answers {post, drift}; a held send (drift) sent nothing.
        "Send" if result["drift"].is_null() => ("devto:draft", &result["post"]),
        "Publish" => ("devto:published", result),
        _ => return None,
    };
    if !post.is_object() {
        return None;
    }
    Some((
        event,
        json!({
            "id": post["devtoId"], "title": post["title"], "description": post["description"],
            "tags": post["tags"], "series": post["series"], "canonicalUrl": post["canonicalUrl"],
            "url": if event == "devto:published" { post["devtoUrl"].clone() } else { Value::String(String::new()) },
        }),
    ))
}

/// View counts worth a `devto:milestone`.
pub const MILESTONES: &[i64] = &[100, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000];

/// The milestones already announced, from the plugin's vault: `saved`, else
/// `old`, what earlier versions wrote. Those could take their first look
/// before any sync and save nothing, so an empty `old` counts as no look.
pub fn restore(saved: Option<&[u8]>, old: Option<&[u8]>) -> Option<BTreeMap<i64, i64>> {
    let read = |b: &[u8]| serde_json::from_slice::<BTreeMap<i64, i64>>(b).ok();
    saved.and_then(read).or_else(|| old.and_then(read).filter(|m| !m.is_empty()))
}

/// The highest milestone `views` has passed.
fn reached(views: i64) -> i64 {
    MILESTONES.iter().copied().take_while(|&m| views >= m).last().unwrap_or(0)
}

/// `devto:milestone` events for a List reply's published articles whose
/// views passed a new milestone since `seen` (article ID → milestone),
/// which it updates. With no `seen` yet (`None`) it only records where
/// articles are, so the first sync doesn't announce every old article.
/// A list that isn't from a successful sync changes nothing: before one it
/// has no articles from Dev.to, and would use up that first look.
pub fn milestones(seen: &mut Option<BTreeMap<i64, i64>>, list: &Value) -> Vec<Value> {
    // Never synced is Go's zero time, not null (service::time_json).
    let synced = list["syncedAt"].as_str().is_some_and(|t| !t.starts_with("0001-01-01"));
    if !synced || list["error"] != "" {
        return vec![];
    }
    let first = seen.is_none();
    let seen = seen.get_or_insert_default();
    let mut out = vec![];
    for r in list["posts"].as_array().into_iter().flatten().filter(|r| r["published"] == true) {
        let id = r["devtoId"].as_i64().unwrap_or(0);
        let m = reached(r["views"].as_i64().unwrap_or(0));
        if id == 0 || m <= seen.get(&id).copied().unwrap_or(0) {
            continue;
        }
        seen.insert(id, m);
        if !first {
            out.push(json!({"id": id, "title": r["title"], "url": r["url"], "views": r["views"], "milestone": m}));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn milestones_are_new_crossings_only() {
        let list = |views: i64| json!({"syncedAt": "2026-01-01T00:00:00Z", "error": "", "posts": [
            {"devtoId": 7, "published": true, "views": views, "title": "T", "url": "https://dev.to/t"},
            {"devtoId": 8, "published": false, "views": 9999},
        ]});
        let mut seen = None;
        // The first look records, and announces nothing.
        assert!(milestones(&mut seen, &list(150)).is_empty());
        assert!(milestones(&mut seen, &list(400)).is_empty());
        let e = milestones(&mut seen, &list(1_200));
        assert_eq!((e.len(), e[0]["milestone"].as_i64(), e[0]["url"].as_str()), (1, Some(1_000), Some("https://dev.to/t")));
        assert!(milestones(&mut seen, &list(1_300)).is_empty());
        // A new article that passes one later is announced.
        let mut l = list(1_300);
        l["posts"].as_array_mut().unwrap().push(json!({"devtoId": 9, "published": true, "views": 120, "title": "N"}));
        assert_eq!(milestones(&mut seen, &l)[0]["id"], 9);
    }

    #[test]
    fn only_a_synced_list_is_looked_at() {
        let old = json!({"devtoId": 7, "published": true, "views": 1_200});
        let synced = json!({"syncedAt": "2026-01-01T00:00:00Z", "error": "", "posts": [old]});
        let never = "0001-01-01T00:00:00Z";
        let mut seen = None;
        for unsynced in [
            json!({"syncedAt": never, "error": "", "posts": []}),
            // A send puts its article in the cache without a sync.
            json!({"syncedAt": never, "error": "", "posts": [old]}),
            json!({"syncedAt": never, "error": "rate limited", "posts": []}),
            json!({"syncedAt": "2026-01-01T00:00:00Z", "error": "rate limited", "posts": [old]}),
        ] {
            assert!(milestones(&mut seen, &unsynced).is_empty());
            assert_eq!(seen, None, "{unsynced}");
        }
        assert!(milestones(&mut seen, &synced).is_empty());
        assert_eq!(seen, Some(BTreeMap::from([(7, 1_000)])));
    }

    #[test]
    fn an_empty_look_saved_by_an_earlier_version_is_taken_again() {
        let empty: &[u8] = b"{}";
        let some: &[u8] = br#"{"7":1000}"#;
        let seven = Some(BTreeMap::from([(7, 1_000)]));
        assert_eq!(restore(None, None), None);
        assert_eq!(restore(None, Some(empty)), None);
        assert_eq!(restore(None, Some(some)), seven);
        // What this version saved counts, empty or not.
        assert_eq!(restore(Some(empty), Some(some)), Some(BTreeMap::new()));
        assert_eq!(restore(Some(some), None), seven);
    }

    use super::*;

    fn post() -> Value {
        json!({"id": "local", "title": "T", "description": "D", "tags": ["rust"], "series": "", "canonicalUrl": "",
               "devtoId": 7, "devtoUrl": "https://dev.to/me/t", "body": "secret draft text"})
    }

    #[test]
    fn publishing_and_sending_say_so_without_the_body() {
        let (e, d) = after("Publish", &post()).unwrap();
        assert_eq!(e, "devto:published");
        assert_eq!(d["url"], "https://dev.to/me/t");
        assert_eq!(d["id"], 7);
        assert!(d.get("body").is_none());
        let (e, d) = after("Send", &json!({"post": post(), "drift": null})).unwrap();
        assert_eq!(e, "devto:draft");
        assert_eq!(d["url"], "", "a draft's link isn't public");
        assert!(!d.to_string().contains("secret"));
    }

    #[test]
    fn held_sends_and_other_calls_say_nothing() {
        assert!(after("Send", &json!({"post": post(), "drift": {"remoteTitle": "x"}})).is_none());
        assert!(after("List", &json!([])).is_none());
        assert!(after("Publish", &json!(null)).is_none());
    }
}
