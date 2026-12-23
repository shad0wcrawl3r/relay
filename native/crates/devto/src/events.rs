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

#[cfg(test)]
mod tests {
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
