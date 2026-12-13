//! The Forem (Dev.to) articles API, as Go's internal/devto uses it.

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

pub const BASE: &str = "https://dev.to/api";

pub const NO_KEY: &str = "dev.to: no API key; add it in Settings";
pub const BAD_KEY: &str = "Dev.to didn't accept this API key";

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Article {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub published: bool,
    #[serde(deserialize_with = "null_string")]
    pub published_at: String,
    pub url: String,
    #[serde(deserialize_with = "null_string")]
    pub canonical_url: String,
    #[serde(deserialize_with = "null_string")]
    pub body_markdown: String,
    #[serde(deserialize_with = "flex_tags")]
    pub tag_list: Vec<String>,
    pub page_views_count: i64,
    pub public_reactions_count: i64,
    pub comments_count: i64,
    pub series: Option<String>,
    #[serde(deserialize_with = "null_string")]
    pub edited_at: String,
    #[serde(deserialize_with = "null_string")]
    pub created_at: String,
    /// not_disclosed, no_ai, some_ai or fully_autonomous.
    #[serde(deserialize_with = "null_string")]
    pub ai_disclosure_level: String,
}

fn null_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

/// tag_list is an array on some endpoints and a comma-separated string on others.
fn flex_tags<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => a.into_iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        Value::String(s) => s.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect(),
        _ => vec![],
    })
}

/// What Relay sends. `published` is left out of updates, so re-sending a
/// draft never unpublishes an article that went live on Dev.to.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Payload {
    pub title: String,
    pub body_markdown: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub canonical_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tags: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ai_disclosure_level: String,
}

pub struct Forem {
    pub base: String,
    agent: ureq::Agent,
}

impl Default for Forem {
    fn default() -> Self {
        Forem::new(BASE)
    }
}

impl Forem {
    pub fn new(base: impl Into<String>) -> Forem {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        Forem { base: base.into(), agent }
    }

    fn call<T: serde::de::DeserializeOwned>(&self, key: &str, method: &str, path: &str, body: Option<Value>) -> Result<T, String> {
        if key.is_empty() {
            return Err(NO_KEY.into());
        }
        let url = format!("{}{path}", self.base);
        let accept = "application/vnd.forem.api-v1+json";
        let resp = match (method, body) {
            ("GET", _) => self.agent.get(&url).header("api-key", key).header("Accept", accept).call(),
            ("POST", Some(b)) => self.agent.post(&url).header("api-key", key).header("Accept", accept).send_json(b),
            ("PUT", Some(b)) => self.agent.put(&url).header("api-key", key).header("Accept", accept).send_json(b),
            _ => return Err(format!("dev.to: bad request {method} {path}")),
        };
        let mut resp = resp.map_err(|e| format!("dev.to: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(32 << 20).read_to_string().map_err(|e| format!("dev.to: {e}"))?;
        if status == 401 || status == 403 {
            return Err(BAD_KEY.into());
        }
        if status >= 300 {
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .filter(|e| !e.is_empty());
            return Err(match msg {
                Some(e) => format!("dev.to: {e}"),
                None => format!("dev.to: {status} {}", resp.status().canonical_reason().unwrap_or("")).trim_end().to_string(),
            });
        }
        serde_json::from_str(&text).map_err(|e| format!("dev.to: unexpected reply: {e}"))
    }

    /// All of the user's articles, published and not.
    pub fn mine(&self, key: &str) -> Result<Vec<Article>, String> {
        let mut all = vec![];
        for page in 1.. {
            let batch: Vec<Article> = self.call(key, "GET", &format!("/articles/me/all?per_page=1000&page={page}"), None)?;
            let n = batch.len();
            all.extend(batch);
            if n < 1000 {
                break;
            }
        }
        Ok(all)
    }

    /// A new, unpublished article.
    pub fn create_draft(&self, key: &str, mut p: Payload) -> Result<Article, String> {
        p.published = Some(false);
        self.call(key, "POST", "/articles", Some(json!({ "article": p })))
    }

    /// Edits an article without changing whether it's published.
    pub fn update(&self, key: &str, id: i64, mut p: Payload) -> Result<Article, String> {
        p.published = None;
        self.call(key, "PUT", &format!("/articles/{id}"), Some(json!({ "article": p })))
    }

    /// Makes an article live as it stands on Dev.to.
    pub fn publish(&self, key: &str, id: i64) -> Result<Article, String> {
        self.call(key, "PUT", &format!("/articles/{id}"), Some(json!({ "article": { "published": true } })))
    }

    /// Back to a draft: the update with published false (Forem's
    /// /unpublish is for admins).
    pub fn unpublish(&self, key: &str, id: i64) -> Result<Article, String> {
        self.call(key, "PUT", &format!("/articles/{id}"), Some(json!({ "article": { "published": false } })))
    }
}
