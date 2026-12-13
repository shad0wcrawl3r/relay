//! Posts as markdown files with YAML front matter, in the same format as
//! Go's internal/posts, so the Wails app and this plugin share one folder.
//! The body after the front matter is the exact markdown sent to Dev.to;
//! the front matter never leaves the machine. Keys this side doesn't know
//! are kept, so neither app drops what the other wrote.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub series: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub canonical_url: String,
    /// "none", "assisted" or "generated"; empty is "none".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ai: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub devto_id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub devto_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "time")]
    pub sent_at: Option<Timestamp>,
    /// Fingerprint of Dev.to's copy as of the last send or pull.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub devto_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promotions: Vec<Promotion>,
    /// Plane items the post is about: IDs only, never titles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plane_items: Vec<PlaneLink>,
    #[serde(default, with = "time")]
    pub updated_at: Option<Timestamp>,
    /// Keys written by a newer Relay, kept as they were.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaneLink {
    pub project_id: String,
    pub item_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Promotion {
    pub buffer_id: String,
    pub channel: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub service: String,
    #[serde(default)]
    pub timing: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "time")]
    pub due_at: Option<Timestamp>,
    #[serde(default, with = "time")]
    pub at: Option<Timestamp>,
}

/// Times as Go writes them (RFC 3339). Go's zero time reads as none.
mod time {
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => s.serialize_str(&t.to_string()),
            None => s.serialize_str("0001-01-01T00:00:00Z"),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Timestamp>, D::Error> {
        let raw = Option::<String>::deserialize(d)?.unwrap_or_default();
        if raw.is_empty() || raw.starts_with("0001-01-01") {
            return Ok(None);
        }
        raw.parse::<Timestamp>().map(Some).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Post {
    pub id: String,
    pub meta: Meta,
    pub body: String,
}

pub struct Store {
    pub dir: PathBuf,
}

/// A post id: `YYYYMMDD-` and 8 hex digits, as Go makes them.
pub fn new_id() -> String {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    let date = jiff::Zoned::now().strftime("%Y%m%d").to_string();
    format!("{date}-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Store> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Store { dir })
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        if id.is_empty() || id.contains(['/', '\\', '.']) {
            return Err(format!("posts: bad id {id:?}"));
        }
        Ok(self.dir.join(format!("{id}.md")))
    }

    /// Every post, most recently updated first. Files that don't parse are
    /// skipped.
    pub fn list(&self) -> Result<Vec<Post>, String> {
        let entries = std::fs::read_dir(&self.dir).map_err(|e| e.to_string())?;
        let mut out: Vec<Post> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".md").map(str::to_string))
            .filter_map(|id| self.get(&id).ok())
            .collect();
        out.sort_by(|a, b| b.meta.updated_at.cmp(&a.meta.updated_at));
        Ok(out)
    }

    pub fn get(&self, id: &str) -> Result<Post, String> {
        let path = self.path(id)?;
        let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let (meta, body) = parse(&raw)?;
        let mut p = Post { id: id.to_string(), meta, body };
        if p.meta.updated_at.is_none() {
            p.meta.updated_at = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| Timestamp::try_from(t).ok());
        }
        Ok(p)
    }

    /// Writes atomically (temp file + rename), so a crash never truncates a post.
    pub fn save(&self, mut p: Post) -> Result<Post, String> {
        if p.id.is_empty() {
            p.id = new_id();
        }
        let path = self.path(&p.id)?;
        p.meta.updated_at = Some(Timestamp::now());
        let text = format!("---\n{}---\n{}", serde_yaml_ng::to_string(&p.meta).map_err(|e| e.to_string())?, p.body);
        let tmp = self.dir.join(format!(".tmp-{}", new_id()));
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &path)
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(p)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        match std::fs::remove_file(self.path(id)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

/// Splits a file into its front matter and body. No front matter is a
/// post that's all body.
fn parse(raw: &str) -> Result<(Meta, String), String> {
    if let Some(rest) = raw.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---\n")
    {
        let meta: Meta = serde_yaml_ng::from_str(&rest[..end]).map_err(|e| e.to_string())?;
        return Ok((meta, rest[end + 5..].to_string()));
    }
    Ok((Meta::default(), raw.to_string()))
}

impl Store {
    /// The folder the posts are in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file as Go's yaml.v3 writes it.
    const FROM_GO: &str = "---
title: Shipping the plugin system
tags: [rust, gpui]
series: Relay
ai: assisted
devto_id: 1234567
devto_url: https://dev.to/ashwin/shipping-1abc
sent_at: 2026-12-10T09:15:02.123456+05:45
devto_hash: abc123
promotions:
    - buffer_id: b1
      channel: LinkedIn
      timing: now
      at: 2026-12-10T10:00:00+05:45
plane_items:
    - project_id: p1
      item_id: i1
updated_at: 2026-12-11T08:00:00.5+05:45
future_key: kept
---
# Hello

Body with --- inside.
";

    fn temp() -> Store {
        let dir = std::env::temp_dir().join(format!("relay-devto-test-{}", new_id()));
        Store::new(dir).unwrap()
    }

    #[test]
    fn reads_what_go_writes() {
        let (m, body) = parse(FROM_GO).unwrap();
        assert_eq!(m.title, "Shipping the plugin system");
        assert_eq!(m.tags, ["rust", "gpui"]);
        assert_eq!(m.devto_id, 1234567);
        assert_eq!(m.promotions[0].buffer_id, "b1");
        assert_eq!(m.promotions[0].due_at, None);
        assert_eq!(m.plane_items[0], PlaneLink { project_id: "p1".into(), item_id: "i1".into() });
        assert_eq!(m.sent_at.unwrap().to_string(), "2026-12-10T03:30:02.123456Z");
        assert_eq!(m.extra["future_key"], serde_yaml_ng::Value::from("kept"));
        assert_eq!(body, "# Hello\n\nBody with --- inside.\n");
    }

    #[test]
    fn round_trips_and_keeps_unknown_keys() {
        let s = temp();
        std::fs::write(s.dir.join("20261210-abcd1234.md"), FROM_GO).unwrap();
        let p = s.get("20261210-abcd1234").unwrap();
        let saved = s.save(p.clone()).unwrap();
        let again = s.get(&saved.id).unwrap();
        assert_eq!(again.body, p.body);
        assert_eq!(again.meta.extra["future_key"], serde_yaml_ng::Value::from("kept"));
        assert_eq!(again.meta.promotions, p.meta.promotions);
        assert!(again.meta.updated_at > p.meta.updated_at);
        let raw = std::fs::read_to_string(s.dir.join("20261210-abcd1234.md")).unwrap();
        assert!(raw.starts_with("---\ntitle: Shipping the plugin system\n"), "{raw}");
        assert!(!raw.contains("sent_at: 0001"), "a zero time isn't written: {raw}");
        std::fs::remove_dir_all(&s.dir).unwrap();
    }

    #[test]
    fn new_posts_list_and_delete() {
        let s = temp();
        let a = s.save(Post { meta: Meta { title: "A".into(), ..Default::default() }, ..Default::default() }).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = s.save(Post { meta: Meta { title: "B".into(), ..Default::default() }, body: "x".into(), ..Default::default() }).unwrap();
        assert_eq!(a.id.len(), 17);
        let ids: Vec<_> = s.list().unwrap().into_iter().map(|p| p.id).collect();
        assert_eq!(ids, [b.id.clone(), a.id.clone()]);
        s.delete(&a.id).unwrap();
        s.delete(&a.id).unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
        assert!(s.get("../etc/passwd").is_err());
        assert!(s.get("a.b").is_err());
        std::fs::remove_dir_all(&s.dir).unwrap();
    }

    #[test]
    fn no_front_matter_is_all_body() {
        let (m, body) = parse("just text\n").unwrap();
        assert_eq!(m, Meta::default());
        assert_eq!(body, "just text\n");
    }
}
