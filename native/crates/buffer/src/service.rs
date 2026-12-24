//! BufferService, as bufferservice.go and its neighbours (buffercache.go,
//! buffercalendar.go, bufferwatch.go, promotionlink.go, insights.go,
//! bufferapp.go, evalnote.go): the same method names and JSON, so the UI
//! calls it the way it called relay-core.
//!
//! Articles come from the `articles` capability (the Dev.to plugin): the
//! link of a promotion is read there, never taken from the UI, so a
//! promotion can't go out without it. Post text is the user's writing:
//! logs carry IDs and counts only; the account email never leaves here.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value, json};

use crate::api::{ERR_NO_INSIGHTS, MAX_METRICS_POSTS, Timing};
use crate::client::{Client, DEFAULT_CLIENT_ID, Error, REDIRECT_URI, SCOPE};

/// The note dev builds add to every post, so test posts are recognisable.
pub const EVAL_NOTE: &str =
    "Created via Relay for test/evaluation: https://relay.shadowcrawler.dev";

const CALENDAR_TTL: SignedDuration = SignedDuration::from_mins(3);
const CALENDAR_PAGES: usize = 5;
const CALENDAR_MAX_PAGES: usize = 20;
const INSIGHTS_TTL: SignedDuration = SignedDuration::from_hours(1);
const MAX_CACHED_LISTS: usize = 60;
const LINK_PAGES: usize = 2;
/// Where the failures already announced are kept (IDs and due times only).
const REPORTED_KEY: &str = "reported-failed";
const MAX_REPORTED: usize = 1000;

/// What the service needs from Relay.
pub trait Host: Send + Sync {
    /// A method of the `articles` capability.
    fn articles(&self, method: &str, args: Vec<Value>) -> Result<Value, String>;
    fn emit(&self, event: &str, data: Value);
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// The plugin's own stored values (vault-encrypted by Relay).
    fn load(&self, key: &str) -> Option<Vec<u8>>;
    fn store(&self, key: &str, value: Option<&[u8]>);
    /// One of Relay's secrets: "buffer-client-secret" or "buffer-insights-key".
    fn secret(&self, name: &str) -> String;
    fn set_secret(&self, name: &str, value: &str) -> Result<(), String>;
    fn log(&self, level: &str, message: &str);
}

#[derive(Default)]
struct CalendarList {
    statuses: Vec<String>,
    upcoming: bool,
    posts: Vec<Value>,
    cursor: String,
    more: bool,
    pages: usize,
    loaded_at: Option<Timestamp>,
}

#[derive(Default)]
struct Failed {
    seen: HashSet<String>,
    last: Vec<Value>,
}

type Metrics = (Timestamp, Map<String, Value>);

pub struct BufferService {
    pub client: Arc<Client>,
    host: Arc<dyn Host>,
    /// Dev builds mark posts with EVAL_NOTE.
    dev: bool,
    cache: Mutex<Option<Value>>,
    calendar: Mutex<HashMap<String, CalendarList>>,
    failed: Mutex<Failed>,
    /// Post metrics by article, with when they were fetched.
    insights: Mutex<HashMap<String, Metrics>>,
}

fn arg(args: &[Value], i: usize) -> &Value {
    args.get(i).unwrap_or(&Value::Null)
}

fn arg_str(args: &[Value], i: usize) -> String {
    arg(args, i).as_str().unwrap_or("").to_string()
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A time from the UI; Go's zero time and "" mean none.
pub fn time_arg(v: &Value) -> Option<Timestamp> {
    v.as_str()
        .and_then(|t| t.parse::<Timestamp>().ok())
        .filter(|t| t.as_second() > -62_000_000_000)
}

fn rfc(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The text with the article's link, once.
pub fn with_link(text: &str, url: &str) -> String {
    let text = text.trim();
    if text.contains(url) {
        text.to_string()
    } else {
        format!("{text}\n\n{url}")
    }
}

fn posts_key(q: &Value) -> String {
    format!(
        "{}|{}|{}",
        s(q, "organizationId"),
        strings(q, "statuses").join(","),
        strings(q, "channelIds").join(",")
    )
}

/// When a post went or goes out, for the calendar.
fn calendar_time(p: &Value) -> Option<Timestamp> {
    let mut v = s(p, "dueAt");
    if s(p, "status") == "sent" && !s(p, "sentAt").is_empty() {
        v = s(p, "sentAt");
    }
    v.parse().ok()
}

impl CalendarList {
    fn covers(&self, from: Timestamp, to: Timestamp) -> bool {
        if !self.more {
            return true;
        }
        let Some(at) = self.posts.last().and_then(calendar_time) else {
            return false;
        };
        if self.upcoming { at >= to } else { at < from }
    }
}

fn channel_name(ch: &Value) -> String {
    let d = s(ch, "displayName");
    if d.is_empty() { s(ch, "name") } else { d }
}

fn preview(text: &str) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let r: Vec<char> = t.chars().collect();
    if r.len() > 240 {
        r[..240].iter().collect::<String>() + "…"
    } else {
        t
    }
}

/// Whether a post's text links to the article, by URL or a long slug.
pub fn mentions_article(text: &str, article_url: &str) -> bool {
    let text = text.to_lowercase();
    let Ok(u) = url::Url::parse(&article_url.trim().to_lowercase()) else {
        return false;
    };
    let Some(host) = u.host_str() else {
        return false;
    };
    let path = u.path().trim_matches('/');
    if text.contains(&format!("{host}/{path}")) {
        return true;
    }
    let slug = path.rsplit('/').next().unwrap_or("");
    slug.len() >= 12 && text.contains(slug)
}

/// The Buffer posts that haven't gone out yet. If Buffer couldn't be asked
/// about any, none is picked: a partial clean-up could leave one queued
/// with a dead link.
pub fn pending_promotions(rows: &[Value]) -> Result<Vec<String>, String> {
    let mut ids = vec![];
    for r in rows {
        let le = s(r, "lookupError");
        if !le.is_empty() {
            return Err(format!("couldn't check the promotions in Buffer: {le}"));
        }
        if r["found"] == true
            && matches!(
                s(r, "status").as_str(),
                "scheduled" | "needs_approval" | "draft"
            )
        {
            ids.push(s(r, "bufferId"));
        }
    }
    Ok(ids)
}

impl BufferService {
    pub fn new(client: Client, host: Arc<dyn Host>, dev: bool) -> Arc<BufferService> {
        Arc::new(BufferService {
            client: Arc::new(client),
            host,
            dev,
            cache: Mutex::new(None),
            calendar: Mutex::default(),
            failed: Mutex::default(),
            insights: Mutex::default(),
        })
    }

    /// Forgets everything kept about the account (signed out, either side).
    pub fn forget(&self) {
        *self.cache.lock().unwrap() = Some(json!({}));
        self.host.store("cache", None);
        self.host.store(REPORTED_KEY, None);
        *self.failed.lock().unwrap() = Failed::default();
        self.calendar.lock().unwrap().clear();
        self.insights.lock().unwrap().clear();
        self.host.emit(
            "buffer:changed",
            json!({"connected": self.client.connected()}),
        );
    }

    /// Answers `BufferService.<method>`.
    pub fn handle(&self, method: &str, args: &[Value]) -> Result<Value, String> {
        let j = |r: Result<Value, Error>| r.map_err(String::from);
        match method {
            "Status" => Ok(self.status()),
            "Connect" => self.connect(),
            "CancelConnect" => {
                self.client.abandon_sign_in();
                Ok(Value::Null)
            }
            "Disconnect" => self.disconnect().map(|_| Value::Null),
            "Channels" => j(self.client.channels().map(Value::from)),
            "Organizations" => j(self.organizations()),
            "Overview" => j(self.overview()),
            "Cached" => Ok(self.cached()),
            "CachedPosts" => Ok(self.cached_posts(arg(args, 0))),
            "CachedIdeas" => Ok(self.cached_list("ideas", &arg_str(args, 0))),
            "Posts" => j(self.posts(arg(args, 0))),
            "DeletePost" => j(self.delete_post(&arg_str(args, 0)).map(|_| Value::Null)),
            "EditPost" => self.edit_post(arg(args, 0)),
            "Ideas" => j(self.ideas(&arg_str(args, 0), &arg_str(args, 1))),
            "CreateIdea" => j(self.client.create_idea(arg(args, 0))),
            "PreviewPromotion" => self
                .preview_promotion(&arg_str(args, 0), &arg_str(args, 1))
                .map(Value::from),
            "Promote" => self.promote(arg(args, 0)),
            "ComposedText" => Ok(self.composed_text(&arg_str(args, 0)).into()),
            "Compose" => self.compose(arg(args, 0)),
            "EvalNote" => Ok(if self.dev { EVAL_NOTE } else { "" }.into()),
            "PromotionPosts" => self.promotion_posts(&arg_str(args, 0)).map(Value::from),
            "PromotionIndex" => self
                .promotion_index()
                .map(|m| Value::Object(m.into_iter().collect())),
            "RemoveScheduledPromotions" => {
                self.remove_scheduled(&arg_str(args, 0)).map(Value::from)
            }
            "App" => Ok(self.app()),
            "SetApp" => self.set_app(&arg_str(args, 0), &arg_str(args, 1)),
            "CheckFailed" => j(self.check_failed()),
            "LastFailed" => Ok(Value::from(self.failed.lock().unwrap().last.clone())),
            "Calendar" => self.calendar(
                &arg_str(args, 0),
                arg(args, 1),
                arg(args, 2),
                arg(args, 3).as_bool().unwrap_or(false),
            ),
            "LinkCandidates" => self.link_candidates(&arg_str(args, 0)),
            "LinkPromotion" => self.link_promotion(&arg_str(args, 0), &arg_str(args, 1)),
            "Insights" => self.insights(&arg_str(args, 0), arg(args, 1).as_bool().unwrap_or(false)),
            // The insights key changed (Settings): metrics fetched with the
            // old one aren't kept.
            "ForgetInsights" => {
                self.insights.lock().unwrap().clear();
                Ok(Value::Null)
            }
            _ => Err(format!("BufferService has no method {method}")),
        }
    }

    // --- sign-in -------------------------------------------------------

    /// Looks up the account when signed in. A failed lookup still reports
    /// connected: offline isn't signed out.
    pub fn status(&self) -> Value {
        if !self.client.connected() {
            return json!({"connected": false, "account": ""});
        }
        match self.client.account() {
            Err(Error::NotConnected) => json!({"connected": false, "account": ""}),
            Err(_) => json!({"connected": true, "account": ""}),
            Ok(a) => {
                let name = if s(&a, "name").is_empty() {
                    s(&a, "email")
                } else {
                    s(&a, "name")
                };
                json!({"connected": true, "account": name})
            }
        }
    }

    pub fn connect(&self) -> Result<Value, String> {
        let host = self.host.clone();
        self.client.connect(&|u: &str| {
            // Also to the UI, so the link can be copied into another browser.
            host.emit("buffer:signin", Value::from(u));
            host.open_url(u)
        })?;
        self.host.emit("buffer:changed", json!({"connected": true}));
        Ok(self.status())
    }

    pub fn disconnect(&self) -> Result<(), String> {
        let r = self.client.disconnect();
        self.forget();
        r
    }

    /// The app sign-ins use (BufferApp JSON).
    pub fn app(&self) -> Value {
        let id = self.custom_app();
        let signed_in = match self.client.client_id() {
            x if x.is_empty() => "",
            x if x == DEFAULT_CLIENT_ID => "relay",
            _ => "custom",
        };
        json!({
            "custom": !id.is_empty(), "clientId": id, "secretSet": !self.host.secret("buffer-client-secret").is_empty(),
            "redirectUri": REDIRECT_URI, "scopes": SCOPE.split(' ').collect::<Vec<_>>(), "signedInWith": signed_in,
        })
    }

    /// The user's own Buffer client ID, "" for Relay's.
    pub fn custom_app(&self) -> String {
        self.host
            .load("app")
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .unwrap_or_default()
    }

    pub fn set_app(&self, client_id: &str, secret: &str) -> Result<Value, String> {
        let (client_id, secret) = (client_id.trim(), secret.trim());
        if client_id.chars().any(|c| " \t\n/?#&".contains(c)) || client_id.len() > 200 {
            return Err("that doesn't look like a Buffer client ID".into());
        }
        let prev = self.custom_app();
        self.host.store(
            "app",
            if client_id.is_empty() {
                None
            } else {
                Some(client_id.as_bytes())
            },
        );
        if client_id.is_empty() || (secret.is_empty() && client_id != prev) {
            self.host.set_secret("buffer-client-secret", "")?;
        } else if !secret.is_empty() {
            self.host.set_secret("buffer-client-secret", secret)?;
        }
        if client_id != prev {
            self.client.cancel_sign_in();
        }
        let want = if client_id.is_empty() {
            DEFAULT_CLIENT_ID
        } else {
            client_id
        };
        let have = self.client.client_id();
        if !have.is_empty() && have != want {
            self.host.log("info", "Buffer app changed; signing out");
            self.disconnect()?;
        }
        self.client.reset_rate_limit();
        self.host.log(
            "info",
            &format!("Buffer app saved (custom: {})", !client_id.is_empty()),
        );
        Ok(self.app())
    }

    // --- the tab -------------------------------------------------------

    fn organizations(&self) -> Result<Value, Error> {
        let a = self.client.account()?;
        Ok(a.get("organizations")
            .cloned()
            .filter(Value::is_array)
            .unwrap_or(json!([])))
    }

    pub fn overview(&self) -> Result<Value, Error> {
        let a = self.client.account()?;
        let orgs = a["organizations"].as_array().cloned().unwrap_or_default();
        let channels = self.client.channels_in(&orgs)?;
        let name = if s(&a, "name").is_empty() {
            s(&a, "email")
        } else {
            s(&a, "name")
        };
        let o = json!({"account": name, "organizations": orgs, "channels": channels});
        self.edit_cache(|c| c["overview"] = o.clone());
        Ok(o)
    }

    fn cached(&self) -> Value {
        if !self.client.connected() {
            return json!({"connected": false, "overview": null});
        }
        let o = self.with_cache(|c| c.get("overview").cloned().unwrap_or(Value::Null));
        json!({"connected": true, "overview": o})
    }

    fn cached_posts(&self, q: &Value) -> Value {
        self.cached_list("posts", &posts_key(q))
    }

    fn cached_list(&self, kind: &str, key: &str) -> Value {
        if !self.client.connected() {
            return Value::Null;
        }
        self.with_cache(|c| c[kind].get(key).cloned().unwrap_or(Value::Null))
    }

    pub fn posts(&self, q: &Value) -> Result<Value, Error> {
        let after = s(q, "after");
        let page = self.client.posts(
            &s(q, "organizationId"),
            &strings(q, "statuses"),
            &strings(q, "channelIds"),
            &after,
        )?;
        if after.is_empty() {
            let key = posts_key(q);
            self.edit_cache(|c| {
                if !c["posts"].is_object()
                    || (c["posts"].get(&key).is_none()
                        && c["posts"].as_object().unwrap().len() >= MAX_CACHED_LISTS)
                {
                    c["posts"] = json!({});
                }
                c["posts"][&key] = page.clone();
            });
        }
        Ok(page)
    }

    fn ideas(&self, org: &str, after: &str) -> Result<Value, Error> {
        let page = self.client.ideas(org, after)?;
        if after.is_empty() {
            self.edit_cache(|c| {
                if !c["ideas"].is_object() {
                    c["ideas"] = json!({});
                }
                c["ideas"][org] = page.clone();
            });
        }
        Ok(page)
    }

    pub fn delete_post(&self, id: &str) -> Result<(), Error> {
        self.client.delete_post(id)?;
        self.edit_cached_posts(|ps| ps.retain(|p| s(p, "id") != id));
        self.calendar.lock().unwrap().clear();
        Ok(())
    }

    /// Changes a post. One Relay sent about an article keeps its link,
    /// however the text is edited.
    fn edit_post(&self, e: &Value) -> Result<Value, String> {
        let id = s(e, "id");
        let mut text = s(e, "text");
        let url = self.host.articles("PromotionURL", vec![json!(id)])?;
        if let Some(url) = url.as_str().filter(|u| !u.is_empty()) {
            text = self.promotion_text(&text, url);
        }
        let p = self.client.edit_post(&id, &text, time_arg(&e["dueAt"]))?;
        self.edit_cached_posts(|ps| {
            ps.iter_mut()
                .filter(|x| s(x, "id") == id)
                .for_each(|x| *x = p.clone())
        });
        self.calendar.lock().unwrap().clear();
        Ok(p)
    }

    // --- the encrypted cache (buffercache.go) --------------------------

    fn with_cache<T>(&self, f: impl FnOnce(&Value) -> T) -> T {
        let mut c = self.cache.lock().unwrap();
        let v = c.get_or_insert_with(|| {
            self.host
                .load("cache")
                .and_then(|b| serde_json::from_slice(&b).ok())
                .filter(Value::is_object)
                .unwrap_or(json!({}))
        });
        f(v)
    }

    fn edit_cache(&self, f: impl FnOnce(&mut Value)) {
        let mut c = self.cache.lock().unwrap();
        let v = c.get_or_insert_with(|| {
            self.host
                .load("cache")
                .and_then(|b| serde_json::from_slice(&b).ok())
                .filter(Value::is_object)
                .unwrap_or(json!({}))
        });
        f(v);
        v["savedAt"] = json!(rfc(Timestamp::now()));
        self.host.store("cache", Some(v.to_string().as_bytes()));
    }

    fn edit_cached_posts(&self, f: impl Fn(&mut Vec<Value>)) {
        if self.with_cache(|c| c["posts"].as_object().is_none_or(Map::is_empty)) {
            return;
        }
        self.edit_cache(|c| {
            for page in c["posts"].as_object_mut().unwrap().values_mut() {
                if let Some(ps) = page.get_mut("posts").and_then(Value::as_array_mut) {
                    f(ps);
                }
            }
        });
    }

    // --- promotions ----------------------------------------------------

    fn with_note(&self, text: &str) -> String {
        if !self.dev || text.contains(EVAL_NOTE) {
            text.to_string()
        } else {
            format!("{}\n\n{EVAL_NOTE}", text.trim())
        }
    }

    /// Exactly what goes to Buffer for an article.
    pub fn promotion_text(&self, text: &str, url: &str) -> String {
        self.with_note(&with_link(text, url))
    }

    pub fn composed_text(&self, text: &str) -> String {
        self.with_note(text.trim())
    }

    fn published_url(&self, post_id: &str) -> Result<String, String> {
        let u = self.host.articles("PublishedURL", vec![json!(post_id)])?;
        u.as_str()
            .filter(|u| !u.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "the article has no public link yet".to_string())
    }

    fn preview_promotion(&self, post_id: &str, text: &str) -> Result<String, String> {
        Ok(self.promotion_text(text, &self.published_url(post_id)?))
    }

    /// Sends a post about a published article. The link comes from Dev.to
    /// here, not the UI.
    pub fn promote(&self, p: &Value) -> Result<Value, String> {
        let post_id = s(p, "postId");
        let url = self.published_url(&post_id)?;
        if s(p, "text").trim().is_empty() {
            return Err("the post is empty".into());
        }
        let due = time_arg(&p["dueAt"]);
        let timing = Timing::parse(&s(p, "timing"), due)?;
        let id = self.client.create_post(
            &s(p, "channelId"),
            &self.promotion_text(&s(p, "text"), &url),
            &timing,
        )?;
        self.calendar.lock().unwrap().clear();
        let promo = json!({
            "bufferId": id, "channel": s(p, "channel"), "channelId": s(p, "channelId"), "service": s(p, "service"),
            "timing": s(p, "timing"), "dueAt": due.map(rfc), "at": rfc(Timestamp::now()),
        });
        self.host
            .articles("RecordPromotion", vec![json!(post_id), promo])
    }

    /// The same text to each channel; one refusing doesn't stop the rest.
    pub fn compose(&self, c: &Value) -> Result<Value, String> {
        if s(c, "text").trim().is_empty() {
            return Err("the post is empty".into());
        }
        let ids = strings(c, "channelIds");
        if ids.is_empty() {
            return Err("choose a channel".into());
        }
        let timing = Timing::parse(&s(c, "timing"), time_arg(&c["dueAt"]))?;
        let text = self.composed_text(&s(c, "text"));
        let mut seen = HashSet::new();
        let mut out = vec![];
        for id in ids {
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let r = self.client.create_post(&id, &text, &timing);
            out.push(json!({
                "channelId": id, "postId": r.as_ref().ok().cloned().unwrap_or_default(),
                "error": r.err().map(|e| e.to_string()).unwrap_or_default(),
            }));
        }
        self.calendar.lock().unwrap().clear();
        Ok(Value::from(out))
    }

    /// A local article's promotions as Buffer has them now, newest first.
    pub fn promotion_posts(&self, post_id: &str) -> Result<Vec<Value>, String> {
        let p = self.host.articles("Get", vec![json!(post_id)])?;
        let mut out = vec![];
        for pr in p["promotions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .rev()
        {
            let mut row = pr.clone();
            for k in [
                "status",
                "dueAt",
                "sentAt",
                "externalLink",
                "error",
                "lookupError",
            ] {
                row[k] = json!("");
            }
            row["found"] = json!(false);
            match self.client.post(&s(&pr, "bufferId")) {
                Err(e) => row["lookupError"] = json!(e.to_string()),
                Ok(None) => {}
                Ok(Some(bp)) => {
                    row["found"] = json!(true);
                    for k in ["status", "dueAt", "sentAt", "externalLink", "error"] {
                        row[k] = bp[k].clone();
                    }
                    if s(&row, "channelId").is_empty() {
                        row["channelId"] = bp["channelId"].clone();
                    }
                    if s(&row, "service").is_empty() {
                        row["service"] = bp["channelService"].clone();
                    }
                }
            }
            out.push(row);
        }
        Ok(out)
    }

    /// Buffer post IDs to the articles Relay promoted with them, from the
    /// local posts. Never asks Buffer.
    pub fn promotion_index(&self) -> Result<BTreeMap<String, Value>, String> {
        let list = self.host.articles("List", vec![])?;
        let mut out = BTreeMap::new();
        for row in list["posts"].as_array().into_iter().flatten() {
            if row["local"] != true || row["promotions"].as_i64().unwrap_or(0) == 0 {
                continue;
            }
            let p = self.host.articles("Get", vec![row["id"].clone()])?;
            for pr in p["promotions"].as_array().into_iter().flatten() {
                let id = s(pr, "bufferId");
                if !id.is_empty() {
                    out.insert(id, json!({"postId": s(&p, "id"), "title": s(&p, "title")}));
                }
            }
        }
        Ok(out)
    }

    /// Deletes an article's promotions that haven't gone out yet.
    pub fn remove_scheduled(&self, post_id: &str) -> Result<usize, String> {
        let ids = pending_promotions(&self.promotion_posts(post_id)?)?;
        for id in &ids {
            self.delete_post(id)?;
        }
        Ok(ids.len())
    }

    // --- linking a post made elsewhere (promotionlink.go) --------------

    fn link_candidates(&self, post_id: &str) -> Result<Value, String> {
        let article = self.published_url(post_id)?;
        let a = self.client.account()?;
        let orgs = a["organizations"].as_array().cloned().unwrap_or_default();
        let channels: HashMap<String, Value> = self
            .client
            .channels_in(&orgs)?
            .into_iter()
            .map(|c| (s(&c, "id"), c))
            .collect();
        let linked = self.promotion_index()?;
        let statuses: Vec<String> = ["sent", "scheduled", "sending"].map(String::from).to_vec();
        let mut found = vec![];
        for org in &orgs {
            let mut after = String::new();
            for _ in 0..LINK_PAGES {
                let page = self.client.posts(&s(org, "id"), &statuses, &[], &after)?;
                found.extend(page["posts"].as_array().cloned().unwrap_or_default());
                after = s(&page, "cursor");
                if page["more"] != true || after.is_empty() {
                    break;
                }
            }
        }
        let mut seen = HashSet::new();
        let mut out: Vec<Value> = vec![];
        for p in found {
            let id = s(&p, "id");
            if id.is_empty() || !seen.insert(id.clone()) || linked.contains_key(&id) {
                continue;
            }
            let ch = channels
                .get(&s(&p, "channelId"))
                .cloned()
                .unwrap_or(Value::Null);
            let service = if s(&p, "channelService").is_empty() {
                s(&ch, "service")
            } else {
                s(&p, "channelService")
            };
            out.push(json!({
                "bufferId": id, "text": preview(&s(&p, "text")), "channel": channel_name(&ch), "channelId": s(&p, "channelId"),
                "service": service, "status": s(&p, "status"), "sentAt": s(&p, "sentAt"), "dueAt": s(&p, "dueAt"),
                "mentions": mentions_article(&s(&p, "text"), &article),
            }));
        }
        let when = |c: &Value| {
            if s(c, "sentAt").is_empty() {
                s(c, "dueAt")
            } else {
                s(c, "sentAt")
            }
        };
        out.sort_by(|a, b| {
            b["mentions"]
                .as_bool()
                .cmp(&a["mentions"].as_bool())
                .then_with(|| when(b).cmp(&when(a)))
        });
        Ok(Value::from(out))
    }

    fn link_promotion(&self, post_id: &str, buffer_id: &str) -> Result<Value, String> {
        self.published_url(post_id)?;
        let buffer_id = buffer_id.trim();
        if let Some(a) = self.promotion_index()?.get(buffer_id) {
            return Err(if s(a, "postId") == post_id {
                "that Buffer post is already linked to this article"
            } else {
                "that Buffer post is already linked to another article"
            }
            .into());
        }
        let bp = self
            .client
            .post(buffer_id)?
            .ok_or("Buffer no longer has that post")?;
        let channel = self
            .client
            .channels()
            .ok()
            .and_then(|cs| cs.into_iter().find(|c| s(c, "id") == s(&bp, "channelId")))
            .map(|c| channel_name(&c))
            .unwrap_or_default();
        let promo = json!({
            "bufferId": s(&bp, "id"), "channel": channel, "channelId": s(&bp, "channelId"), "service": s(&bp, "channelService"),
            "timing": "linked", "dueAt": s(&bp, "dueAt").parse::<Timestamp>().ok().map(rfc), "at": rfc(Timestamp::now()),
        });
        let p = self
            .host
            .articles("RecordPromotion", vec![json!(post_id), promo])?;
        self.insights.lock().unwrap().clear();
        self.host.log(
            "info",
            &format!("linked a Buffer post to article {post_id}"),
        );
        Ok(p)
    }

    // --- the Timeline (buffercalendar.go) ------------------------------

    fn calendar(&self, org: &str, from: &Value, to: &Value, fresh: bool) -> Result<Value, String> {
        let (Some(from), Some(to)) = (time_arg(from), time_arg(to)) else {
            return Err("the calendar window is empty".into());
        };
        if to <= from {
            return Err("the calendar window is empty".into());
        }
        if org.is_empty() {
            return Err("choose a Buffer organization".into());
        }
        let mut lists = self.calendar.lock().unwrap();
        let mut posts = vec![];
        let (mut partial, mut limited, mut loaded_at) = (false, String::new(), None::<Timestamp>);
        let now = Timestamp::now();
        for (name, statuses, upcoming) in [
            (
                "upcoming",
                &["scheduled", "needs_approval", "sending"][..],
                true,
            ),
            ("error", &["error"][..], false),
            ("sent", &["sent"][..], false),
        ] {
            let key = format!("{org}|{name}");
            let stale = lists.get(&key).is_none_or(|l| {
                fresh
                    || l.loaded_at
                        .is_none_or(|t| now.duration_since(t) > CALENDAR_TTL)
            });
            if stale {
                lists.insert(
                    key.clone(),
                    CalendarList {
                        statuses: statuses.iter().map(|s| s.to_string()).collect(),
                        upcoming,
                        more: true,
                        loaded_at: Some(now),
                        ..Default::default()
                    },
                );
            }
            let list = lists.get_mut(&key).unwrap();
            match self.extend(org, list, from, to) {
                Ok(p) => partial |= p,
                Err(e @ Error::RateLimited(_)) if list.pages > 0 => limited = e.to_string(),
                Err(e) => {
                    if list.pages == 0 {
                        lists.remove(&key);
                    }
                    return Err(e.to_string());
                }
            }
            if loaded_at.is_none_or(|t| list.loaded_at.is_some_and(|l| l < t)) {
                loaded_at = list.loaded_at;
            }
            for p in &list.posts {
                if let Some(at) = calendar_time(p)
                    && at >= from
                    && at < to
                {
                    let mut p = p.clone();
                    p["organizationId"] = json!(org);
                    posts.push(p);
                }
            }
        }
        Ok(
            json!({"posts": posts, "partial": partial, "limited": limited, "loadedAt": loaded_at.map(rfc)}),
        )
    }

    fn extend(
        &self,
        org: &str,
        list: &mut CalendarList,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<bool, Error> {
        let mut added = 0;
        while list.more && !list.covers(from, to) {
            if added == CALENDAR_PAGES || list.pages == CALENDAR_MAX_PAGES {
                return Ok(true);
            }
            let page = self.client.posts(org, &list.statuses, &[], &list.cursor)?;
            list.posts
                .extend(page["posts"].as_array().cloned().unwrap_or_default());
            list.cursor = s(&page, "cursor");
            list.more = page["more"] == true && !list.cursor.is_empty();
            list.pages += 1;
            added += 1;
        }
        Ok(false)
    }

    // --- failed posts (bufferwatch.go) ---------------------------------

    /// Finds failed posts in every organization; `new` lists the ones not
    /// reported since launch.
    pub fn check_failed(&self) -> Result<Value, Error> {
        let a = self.client.account()?;
        let mut all = vec![];
        for org in a["organizations"].as_array().into_iter().flatten() {
            let page = self
                .client
                .posts(&s(org, "id"), &["error".to_string()], &[], "")?;
            for p in page["posts"].as_array().into_iter().flatten() {
                all.push(json!({
                    "id": s(p, "id"), "organizationId": s(org, "id"), "channelId": s(p, "channelId"), "channelService": s(p, "channelService"),
                    "dueAt": s(p, "dueAt"), "error": s(p, "error"), "errorHelp": s(p, "errorHelp"),
                }));
            }
        }
        let mut f = self.failed.lock().unwrap();
        let new: Vec<Value> = all
            .iter()
            .filter(|p| f.seen.insert(s(p, "id")))
            .cloned()
            .collect();
        f.last = all.clone();
        if !new.is_empty() {
            self.host.log(
                "info",
                &format!("failed posts found: {} ({} new)", all.len(), new.len()),
            );
        }
        Ok(json!({"all": all, "new": new}))
    }

    /// Sets `firstReport` on each row: false when an earlier launch already
    /// announced that failure, so it isn't delivered outside Relay twice. A
    /// retried post that fails again has another due time, so it counts.
    fn mark_reported(&self, rows: &mut [Value]) {
        let mut reported: Vec<String> = self
            .host
            .load(REPORTED_KEY)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        for p in rows {
            let key = format!("{} {}", s(p, "id"), s(p, "dueAt"));
            let first = !reported.contains(&key);
            p["firstReport"] = json!(first);
            if first {
                reported.push(key);
            }
        }
        let old = reported.len().saturating_sub(MAX_REPORTED);
        reported.drain(..old);
        self.host
            .store(REPORTED_KEY, Some(json!(reported).to_string().as_bytes()));
    }

    /// One check of the watch: emits `buffer:failed` for failures new since
    /// launch.
    pub fn watch_once(&self) {
        if !self.client.connected() {
            return;
        }
        match self.check_failed() {
            Ok(mut found) => {
                if let Some(new) = found["new"].as_array_mut().filter(|n| !n.is_empty()) {
                    self.mark_reported(new);
                    self.host.emit("buffer:failed", found)
                }
            }
            Err(e) => self
                .host
                .log("debug", &format!("failed-post check skipped: {e}")),
        }
    }

    // --- insights (insights.go) ----------------------------------------

    fn insights(&self, post_id: &str, refresh: bool) -> Result<Value, String> {
        let p = self.host.articles("Get", vec![json!(post_id)])?;
        let mut out = json!({"devto": null, "promotions": [], "buffer": "none", "bufferError": "", "fetchedAt": rfc(Timestamp::now())});
        if let Some(dev) = p["devtoId"].as_i64().filter(|d| *d != 0) {
            let a = self.host.articles("Article", vec![json!(dev)])?;
            if a.is_object() {
                out["devto"] = json!({
                    "published": a["published"].as_bool().unwrap_or(false), "views": a["page_views_count"].as_i64().unwrap_or(0),
                    "reactions": a["public_reactions_count"].as_i64().unwrap_or(0), "comments": a["comments_count"].as_i64().unwrap_or(0),
                    "url": s(&a, "url"),
                });
            }
        }
        let promos = p["promotions"].as_array().cloned().unwrap_or_default();
        if promos.is_empty() {
            return Ok(out);
        }
        if !self.client.connected() {
            out["buffer"] = json!("not-connected");
            return Ok(out);
        }
        let ids: Vec<String> = promos
            .iter()
            .map(|p| s(p, "bufferId"))
            .filter(|i| !i.is_empty())
            .collect();
        let metrics = match self.metrics(post_id, &ids, refresh) {
            Err(e) if e.to_string() == ERR_NO_INSIGHTS => {
                out["buffer"] = json!("needs-key");
                Map::new()
            }
            Err(Error::BadKey) => {
                out["buffer"] = json!("bad-key");
                Map::new()
            }
            Err(e) => {
                (out["buffer"], out["bufferError"]) = (json!("error"), json!(e.to_string()));
                Map::new()
            }
            Ok(m) => {
                out["buffer"] = json!("ok");
                m
            }
        };
        let rows: Vec<Value> = promos
            .iter()
            .map(|pr| {
                let m = metrics.get(&s(pr, "bufferId"));
                json!({
                    "bufferId": s(pr, "bufferId"), "channel": s(pr, "channel"), "service": s(pr, "service"), "at": pr["at"].clone(),
                    "metrics": m.and_then(|m| m["metrics"].as_array().cloned()).unwrap_or_default(),
                    "updatedAt": m.map(|m| m["updatedAt"].clone()).unwrap_or(Value::Null),
                    "found": m.is_some_and(|m| m["found"] == true),
                })
            })
            .collect();
        out["promotions"] = Value::from(rows);
        Ok(out)
    }

    fn metrics(
        &self,
        post_id: &str,
        ids: &[String],
        refresh: bool,
    ) -> Result<Map<String, Value>, Error> {
        let now = Timestamp::now();
        if !refresh
            && let Some((at, m)) = self.insights.lock().unwrap().get(post_id)
            && now.duration_since(*at) < INSIGHTS_TTL
            // A promotion made since isn't in them, and would show as deleted.
            && ids.iter().take(MAX_METRICS_POSTS).all(|id| m.contains_key(id))
        {
            return Ok(m.clone());
        }
        let key = self.host.secret("buffer-insights-key");
        let m = self.client.post_metrics(key.trim(), ids).inspect_err(|e| {
            let why = match e {
                Error::BadKey => "key refused",
                e if e.to_string() == ERR_NO_INSIGHTS => "needs a personal key",
                _ => "error",
            };
            self.host.log(
                "info",
                &format!("insights unavailable for {post_id}: {why}"),
            );
        })?;
        self.insights
            .lock()
            .unwrap()
            .insert(post_id.to_string(), (now, m.clone()));
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(
            with_link(" hi ", "https://dev.to/a"),
            "hi\n\nhttps://dev.to/a"
        );
        assert_eq!(
            with_link("see https://dev.to/a", "https://dev.to/a"),
            "see https://dev.to/a"
        );
        assert!(mentions_article(
            "Read dev.to/me/my-long-article-slug-1a2b now",
            "https://dev.to/me/my-long-article-slug-1a2b"
        ));
        assert!(mentions_article(
            "…my-long-article-slug-1a2b",
            "https://dev.to/me/my-long-article-slug-1a2b"
        ));
        assert!(!mentions_article("short", "https://dev.to/me/short"));
        assert_eq!(time_arg(&json!("0001-01-01T00:00:00Z")), None);
        assert!(time_arg(&json!("2026-12-13T10:00:00Z")).is_some());
    }

    #[test]
    fn pending_is_all_or_nothing() {
        let rows = vec![
            json!({"bufferId": "a", "found": true, "status": "scheduled", "lookupError": ""}),
            json!({"bufferId": "b", "found": true, "status": "sent", "lookupError": ""}),
        ];
        assert_eq!(pending_promotions(&rows).unwrap(), ["a"]);
        let mut bad = rows.clone();
        bad.push(json!({"bufferId": "c", "lookupError": "offline"}));
        assert!(pending_promotions(&bad).unwrap_err().contains("offline"));
    }
}
