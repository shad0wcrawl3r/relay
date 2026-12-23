//! Events other plugins may listen to (the webhook and Discord plugins):
//! `devto:draft` when a post is sent to Dev.to as a draft or updated, and
//! `devto:published` when it goes live. They carry the article's public
//! fields only: never its body.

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

/// The highest milestone `views` has passed.
fn reached(views: i64) -> i64 {
    MILESTONES.iter().copied().take_while(|&m| views >= m).last().unwrap_or(0)
}

/// `devto:milestone` events for a List reply's published articles whose
/// views passed a new milestone since `seen` (article ID → milestone),
/// which it updates. With no `seen` yet (`None`) it only records where
/// articles are, so the first sync doesn't announce every old article.
pub fn milestones(seen: &mut Option<std::collections::BTreeMap<i64, i64>>, list: &Value) -> Vec<Value> {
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
        let list = |views: i64| json!({"posts": [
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
