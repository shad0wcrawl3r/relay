//! relay-discord: Relay as a Discord app. The plugin keeps a Gateway
//! connection (gateway.rs) with the user's bot token and answers the
//! `/relay` command, only for the Discord users the user listed, always
//! privately (ephemeral). It can also post published articles to a channel.
//!
//! What reaches Discord: post titles, states and view counts, Plane item
//! keys and titles from projects that can't be locked (the `plane-items`
//! capability never includes those), and published articles' links. Never
//! article bodies. The token is a secret: never log it, or message text.

pub mod gateway;

use serde_json::{Map, Value, json};

pub const API: &str = "https://discord.com/api/v10";
/// Discord's flag for a reply only the asker sees.
pub const EPHEMERAL: u64 = 64;
const MAX_ROWS: usize = 10;
const MAX_TITLE: usize = 200;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub app_id: String,
    pub owners: Vec<String>,
    pub announce_channel: String,
    pub announce: bool,
    pub milestones: bool,
}

impl Config {
    pub fn from_settings(s: &Map<String, Value>) -> Config {
        let get = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
        Config {
            app_id: get("app_id"),
            owners: get("owners").split([',', ' ']).map(str::trim).filter(|s| is_snowflake(s)).map(str::to_string).collect(),
            announce_channel: get("announce_channel"),
            announce: get("announce_on").starts_with("Articles when published"),
            milestones: get("announce_on") == "Articles when published, and their views milestones",
        }
    }
}

/// Discord IDs are decimal numbers.
pub fn is_snowflake(s: &str) -> bool {
    (15..=21).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// The `/relay` command, as registered with Discord.
pub fn commands() -> Value {
    json!([{
        "name": "relay",
        "description": "Your Relay workbench",
        "type": 1,
        "contexts": [0, 1, 2],
        "integration_types": [0, 1],
        "options": [
            {"type": 1, "name": "posts", "description": "Your recent posts, with their state and views"},
            {"type": 1, "name": "idea", "description": "Start a draft in Relay", "options": [
                {"type": 3, "name": "title", "description": "What it's about", "required": true, "max_length": MAX_TITLE}
            ]},
            {"type": 1, "name": "items", "description": "Plane items you could write about", "options": [
                {"type": 3, "name": "search", "description": "Part of a key or title", "required": false, "max_length": 100}
            ]},
            {"type": 1, "name": "help", "description": "What Relay can do here"}
        ]
    }])
}

/// A `/relay` use, from an INTERACTION_CREATE event.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub id: String,
    pub token: String,
    pub user: String,
    pub sub: String,
    pub options: Map<String, Value>,
}

pub fn parse_use(d: &Value) -> Option<Use> {
    // 2: an application command.
    if d["type"] != 2 || d["data"]["name"] != "relay" {
        return None;
    }
    let user = d["member"]["user"]["id"].as_str().or(d["user"]["id"].as_str())?.to_string();
    let sub = d["data"]["options"].get(0)?;
    let options = sub["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| Some((o["name"].as_str()?.to_string(), o["value"].clone())))
        .collect();
    Some(Use {
        id: d["id"].as_str()?.to_string(),
        token: d["token"].as_str()?.to_string(),
        user,
        sub: sub["name"].as_str()?.to_string(),
        options,
    })
}

/// What answering needs from Relay: the plugin's capabilities.
pub trait Relay {
    fn posts(&self) -> Result<Value, String>;
    fn create_draft(&self, title: &str) -> Result<Value, String>;
    fn items(&self) -> Result<Value, String>;
}

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

/// Discord markdown would render `*`, `_`, `` ` `` and the like in titles.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '#' | '[' | ']' | '(' | ')' | '<' | '@') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn message(content: String) -> Value {
    json!({"content": content, "flags": EPHEMERAL, "allowed_mentions": {"parse": []}})
}

/// The reply to a use: always private, and only for an owner.
pub fn answer(cfg: &Config, u: &Use, relay: &dyn Relay) -> Value {
    if !cfg.owners.contains(&u.user) {
        return message(format!(
            "This Relay only answers its owner. If that's you, add your Discord user ID ({}) to Relay's Discord settings.",
            u.user
        ));
    }
    let failed = |e: String| message(format!("Relay couldn't do that: {e}"));
    match u.sub.as_str() {
        "posts" => match relay.posts() {
            Ok(l) => posts_message(&l),
            Err(e) => failed(e),
        },
        "idea" => {
            let title = clip(u.options.get("title").and_then(Value::as_str).unwrap_or(""), MAX_TITLE);
            if title.is_empty() {
                return message("Give the idea a title.".into());
            }
            match relay.create_draft(&title) {
                Ok(_) => message(format!("Started a draft in Relay: **{}**. It's in Posts, not sent anywhere.", escape(&title))),
                Err(e) => failed(e),
            }
        }
        "items" => match relay.items() {
            Ok(l) => items_message(&l, u.options.get("search").and_then(Value::as_str).unwrap_or("")),
            Err(e) => failed(e),
        },
        _ => message(
            "**/relay posts**: your recent posts\n**/relay idea** *title*: start a draft in Relay\n**/relay items** *search*: Plane items you could write about\n\nOnly you see these answers.".into(),
        ),
    }
}

fn posts_message(l: &Value) -> Value {
    let rows = l["posts"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        return message("No posts yet.".into());
    }
    let mut lines = vec![];
    let mut buttons = vec![];
    for r in rows.iter().take(MAX_ROWS) {
        let title = match r["title"].as_str().unwrap_or("").trim() {
            "" => "Untitled".to_string(),
            t => clip(t, 80),
        };
        let state = if r["published"] == true {
            let v = r["views"].as_i64().unwrap_or(0);
            format!("published · {v} view{}", if v == 1 { "" } else { "s" })
        } else if r["devtoId"].as_i64().unwrap_or(0) != 0 {
            "draft on Dev.to".into()
        } else {
            "in Relay".into()
        };
        lines.push(format!("• **{}**: {state}", escape(&title)));
        let url = r["url"].as_str().unwrap_or("");
        if r["published"] == true && url.starts_with("https://") && buttons.len() < 5 {
            buttons.push(json!({"type": 2, "style": 5, "label": clip(&title, 70), "url": url}));
        }
    }
    let mut m = message(lines.join("\n"));
    if !buttons.is_empty() {
        m["components"] = json!([{"type": 1, "components": buttons}]);
    }
    m
}

fn items_message(l: &Value, search: &str) -> Value {
    let q = search.trim().to_lowercase();
    let rows: Vec<&Value> = l
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| q.is_empty() || format!("{} {}", i["key"].as_str().unwrap_or(""), i["name"].as_str().unwrap_or("")).to_lowercase().contains(&q))
        .collect();
    if rows.is_empty() {
        return message(if q.is_empty() { "No Plane items to show.".into() } else { format!("No Plane items match “{}”.", escape(search.trim())) });
    }
    let lines: Vec<String> = rows
        .iter()
        .take(MAX_ROWS)
        .map(|i| format!("• `{}` {}", i["key"].as_str().unwrap_or("").replace('`', ""), escape(&clip(i["name"].as_str().unwrap_or(""), 90))))
        .collect();
    let more = rows.len().saturating_sub(MAX_ROWS);
    message(format!("{}{}", lines.join("\n"), if more > 0 { format!("\n…and {more} more. Narrow it with search.") } else { String::new() }))
}

/// The channel message for a published article, or for one that passed a
/// views milestone (`devto:milestone`).
pub fn announcement(event: &str, data: &Value) -> Option<Value> {
    let url = data["url"].as_str().filter(|u| u.starts_with("https://"))?;
    let content = match event {
        "devto:milestone" => format!("Passed {} views", data["milestone"].as_i64().filter(|m| *m > 0)?),
        _ => "New article".to_string(),
    };
    let title = clip(data["title"].as_str().unwrap_or(""), 200);
    let tags: Vec<String> = data["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).map(|t| format!("#{t}")).collect();
    let mut embed = json!({"title": title, "url": url, "color": 0x3b49df});
    if let Some(d) = data["description"].as_str().filter(|d| !d.is_empty()) {
        embed["description"] = json!(clip(d, 300));
    }
    if !tags.is_empty() {
        embed["footer"] = json!({"text": tags.join(" ")});
    }
    Some(json!({
        "content": content,
        "embeds": [embed],
        "components": [{"type": 1, "components": [{"type": 2, "style": 5, "label": "Read it", "url": url}]}],
        "allowed_mentions": {"parse": []},
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;
    impl Relay for Fake {
        fn posts(&self) -> Result<Value, String> {
            Ok(json!({"posts": [
                {"title": "Hello *world*", "published": true, "views": 1, "url": "https://dev.to/me/hello", "devtoId": 1},
                {"title": "Drafty", "published": false, "devtoId": 2},
                {"title": "", "published": false, "devtoId": 0},
            ]}))
        }
        fn create_draft(&self, title: &str) -> Result<Value, String> {
            if title == "fail" { Err("no".into()) } else { Ok(json!({"id": "x"})) }
        }
        fn items(&self) -> Result<Value, String> {
            Ok(json!([{"key": "RELAY-1", "name": "Calendar plugin"}, {"key": "RELAY-2", "name": "Webhooks"}]))
        }
    }

    fn cfg() -> Config {
        Config::from_settings(&serde_json::from_value(json!({"app_id": "1", "owners": "123456789012345678, junk, 223456789012345678"})).unwrap())
    }

    fn use_(sub: &str, user: &str, options: Value) -> Use {
        Use { id: "i".into(), token: "t".into(), user: user.into(), sub: sub.into(), options: serde_json::from_value(options).unwrap() }
    }

    const OWNER: &str = "123456789012345678";

    #[test]
    fn settings_keep_only_real_ids() {
        assert_eq!(cfg().owners, ["123456789012345678", "223456789012345678"]);
        assert!(!cfg().announce);
    }

    #[test]
    fn only_owners_get_answers() {
        let m = answer(&cfg(), &use_("posts", "999999999999999999", json!({})), &Fake);
        let c = m["content"].as_str().unwrap();
        assert!(c.contains("999999999999999999") && !c.contains("Hello"));
        assert_eq!(m["flags"], EPHEMERAL);
        // Nobody listed: nobody answered.
        let none = Config::default();
        assert!(answer(&none, &use_("posts", OWNER, json!({})), &Fake)["content"].as_str().unwrap().contains("only answers"));
    }

    #[test]
    fn posts_list_states_and_links() {
        let m = answer(&cfg(), &use_("posts", OWNER, json!({})), &Fake);
        let c = m["content"].as_str().unwrap();
        assert!(c.contains("Hello \\*world\\*") && c.contains("published · 1 view\n"));
        assert!(c.contains("Drafty**: draft on Dev.to") && c.contains("Untitled**: in Relay"));
        assert_eq!(m["flags"], EPHEMERAL);
        assert_eq!(m["components"][0]["components"][0]["url"], "https://dev.to/me/hello");
        assert_eq!(m["components"][0]["components"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn ideas_become_drafts() {
        let c = answer(&cfg(), &use_("idea", OWNER, json!({"title": "Gateways"})), &Fake)["content"].as_str().unwrap().to_string();
        assert!(c.contains("Started a draft") && c.contains("Gateways"));
        assert!(answer(&cfg(), &use_("idea", OWNER, json!({"title": "fail"})), &Fake)["content"].as_str().unwrap().contains("couldn't"));
        assert!(answer(&cfg(), &use_("idea", OWNER, json!({"title": "  "})), &Fake)["content"].as_str().unwrap().contains("title"));
    }

    #[test]
    fn items_can_be_searched() {
        let c = answer(&cfg(), &use_("items", OWNER, json!({"search": "web"})), &Fake)["content"].as_str().unwrap().to_string();
        assert!(c.contains("RELAY-2") && !c.contains("RELAY-1"));
        assert!(answer(&cfg(), &use_("items", OWNER, json!({"search": "zzz"})), &Fake)["content"].as_str().unwrap().contains("No Plane items match"));
    }

    #[test]
    fn interactions_parse() {
        let d = json!({"type": 2, "id": "9", "token": "tok", "member": {"user": {"id": OWNER}},
                       "data": {"name": "relay", "options": [{"name": "idea", "type": 1, "options": [{"name": "title", "value": "X"}]}]}});
        let u = parse_use(&d).unwrap();
        assert_eq!((u.sub.as_str(), u.user.as_str(), u.options["title"].as_str()), ("idea", OWNER, Some("X")));
        // In a DM there's no member, only user.
        let dm = json!({"type": 2, "id": "9", "token": "tok", "user": {"id": OWNER}, "data": {"name": "relay", "options": [{"name": "posts", "type": 1}]}});
        assert_eq!(parse_use(&dm).unwrap().sub, "posts");
        assert!(parse_use(&json!({"type": 3})).is_none());
        assert!(parse_use(&json!({"type": 2, "data": {"name": "other"}})).is_none());
    }

    #[test]
    fn announcements_need_a_public_link() {
        let a = announcement("devto:published", &json!({"title": "T", "url": "https://dev.to/me/t", "tags": ["rust"], "description": "D"})).unwrap();
        assert_eq!(a["content"], "New article");
        let m = announcement("devto:milestone", &json!({"title": "T", "url": "https://dev.to/me/t", "milestone": 1000})).unwrap();
        assert_eq!(m["content"], "Passed 1000 views");
        assert_eq!(a["embeds"][0]["footer"]["text"], "#rust");
        assert_eq!(a["components"][0]["components"][0]["url"], "https://dev.to/me/t");
        assert!(announcement("devto:published", &json!({"title": "T", "url": ""})).is_none());
    }

    #[test]
    fn escaping() {
        assert_eq!(escape("a_b*c@everyone"), "a\\_b\\*c\\@everyone");
        assert_eq!(clip("abcdef", 4), "abc…");
    }
}
