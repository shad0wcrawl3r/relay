//! PostService, as Go's postservice.go: local posts mirrored to Dev.to.
//! Method names, arguments and JSON are Go's, so callers don't change.
//!
//! - Sending makes an unpublished draft, or updates the article without
//!   touching whether it's published; an update edited on Dev.to since the
//!   last send is held back as a drift unless the user overwrites.
//! - Publishing and unpublishing only run on the user's request, and
//!   publishing is refused while image placeholders remain on Dev.to.
//! - Logs carry ids and counts, never titles or text.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value, json};

use crate::disclosure;
use crate::drift::{self, Drift};
use crate::forem::{Article, Forem, NO_KEY, Payload};
use crate::posts::{PlaneLink, Post, Promotion, Store};

const REMOTE_PREFIX: &str = "devto-";
const IMAGE_PLACEHOLDER: &str = "<INSERT IMAGE HERE:";

#[derive(Default)]
struct Remote {
    articles: BTreeMap<i64, Article>,
    synced_at: Option<Timestamp>,
    error: String,
}

type Log = Box<dyn Fn(&str, &str) + Send + Sync>;
type Key = Box<dyn Fn() -> String + Send + Sync>;

pub struct PostService {
    pub store: Store,
    forem: Forem,
    remote: Mutex<Remote>,
    /// Held while a post file is read and written back; never across a
    /// request to Dev.to.
    writes: Mutex<()>,
    key: Key,
    log: Log,
}

fn arg_str(args: &[Value], i: usize) -> Result<String, String> {
    args.get(i).and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("argument {} must be a string", i + 1))
}

fn ok<T: Into<Value>>(v: T) -> Result<Value, String> {
    Ok(v.into())
}

impl PostService {
    pub fn new(store: Store, forem: Forem, key: Key, log: Log) -> PostService {
        PostService { store, forem, remote: Mutex::default(), writes: Mutex::default(), key, log }
    }

    fn remote(&self) -> std::sync::MutexGuard<'_, Remote> {
        self.remote.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn writing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.writes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes a post as it is on disk now. The editor may have saved while
    /// a request was out, so the copy read before it is never written back.
    fn change(&self, id: &str, f: impl FnOnce(&mut Post)) -> Result<Post, String> {
        let _g = self.writing();
        let mut p = self.store.get(id)?;
        f(&mut p);
        self.store.save(p)
    }

    /// Answers `PostService.<method>`.
    pub fn handle(&self, method: &str, args: &[Value]) -> Result<Value, String> {
        let id = || arg_str(args, 0);
        match method {
            "List" => self.list(),
            "Sync" => self.sync(),
            "Get" => self.get(&id()?).map(|p| post_json(&p)),
            "Create" => self.create().map(|p| post_json(&p)),
            "CreateFromIdea" => self.create_from_idea(&id()?, &arg_str(args, 1)?).map(|p| post_json(&p)),
            "CreateDraft" => self.create_draft(args.first().ok_or("missing post")?).map(|p| post_json(&p)),
            "Save" => self.save(post_from_json(args.first().ok_or("missing post")?)?).map(|p| post_json(&p)),
            "Delete" => self.delete(&id()?).map(|_| Value::Null),
            "Send" => self.send(&id()?, args.get(1).and_then(Value::as_bool).unwrap_or(false)),
            "Publish" => self.publish(&id()?).map(|p| post_json(&p)),
            "PublishedURL" => self.published_url(&id()?).map(Value::from),
            "PromotionURL" => ok(self.promotion_url(&id()?)),
            "RecordPromotion" => {
                let promo = promotion_from_json(args.get(1).ok_or("missing promotion")?)?;
                self.record_promotion(&id()?, promo).map(|p| post_json(&p))
            }
            "Series" => self.series().map(Value::from),
            "Unpublish" => self.unpublish(&id()?).map(|p| post_json(&p)),
            "DeleteURL" => self.delete_url(&id()?).map(Value::from),
            "Unlink" => self.unlink(&id()?).map(|p| post_json(&p)),
            "Drift" => self.drift_of(&id()?).map(|d| d.map_or(Value::Null, |d| json!(d))),
            "PullDevto" => self.pull(&id()?).map(|p| post_json(&p)),
            // For relay-core (Buffer, AI, Insights), not the UI.
            "ArticleBody" => self.store.get(&id()?).map(|p| Value::from(self.article_body(&p))),
            "Article" => {
                let dev = args.first().and_then(Value::as_i64).ok_or("argument 1 must be a Dev.to id")?;
                Ok(self.remote().articles.get(&dev).map_or(Value::Null, |a| json!(a)))
            }
            _ => Err(format!("PostService has no method {method}")),
        }
    }

    /// Local posts merged with the last-fetched Dev.to articles.
    pub fn list(&self) -> Result<Value, String> {
        let local = self.store.list()?;
        let no_key = (self.key)().is_empty();
        let r = self.remote();
        let mut seen = BTreeSet::new();
        let mut rows: Vec<Row> = vec![];
        for p in local {
            let m = &p.meta;
            let mut row = Row {
                id: p.id.clone(),
                title: m.title.clone(),
                local: true,
                devto_id: m.devto_id,
                url: m.devto_url.clone(),
                updated_at: m.updated_at,
                sent_at: m.sent_at,
                plane_items: m.plane_items.clone(),
                promotions: m.promotions.len(),
                ..Default::default()
            };
            match r.articles.get(&m.devto_id).filter(|_| m.devto_id != 0) {
                Some(a) => {
                    seen.insert(m.devto_id);
                    (row.published, row.published_at, row.views) = (a.published, a.published_at.clone(), a.page_views_count);
                    row.remote_changed = drift::remote_changed(&p, a).0;
                    if !a.url.is_empty() {
                        row.url = a.url.clone();
                    }
                }
                None => {
                    // A draft made moments ago can be missing from Dev.to's
                    // list for a while; only a sync well after the send counts.
                    if let (true, Some(synced), true) = (m.devto_id != 0, r.synced_at, r.error.is_empty()) {
                        let since = m.sent_at.map(|s| synced.duration_since(s)).unwrap_or(SignedDuration::MAX);
                        row.gone = since > SignedDuration::from_mins(2);
                    }
                }
            }
            rows.push(row);
        }
        for (id, a) in &r.articles {
            if seen.contains(id) {
                continue;
            }
            rows.push(Row {
                id: format!("{REMOTE_PREFIX}{id}"),
                title: a.title.clone(),
                devto_id: *id,
                published: a.published,
                published_at: a.published_at.clone(),
                views: a.page_views_count,
                url: a.url.clone(),
                sent_at: parse_time(&a.created_at),
                updated_at: parse_time(first_non_empty(&[&a.edited_at, &a.published_at, &a.created_at])),
                ..Default::default()
            });
        }
        // Drafts first, newest edit first; then published, newest first.
        rows.sort_by(|a, b| {
            a.published.cmp(&b.published).then_with(|| {
                if a.published { b.published_at.cmp(&a.published_at) } else { b.updated_at.cmp(&a.updated_at) }
            })
        });
        Ok(json!({
            "posts": rows.iter().map(Row::json).collect::<Vec<_>>(),
            "syncedAt": time_json(r.synced_at),
            "error": r.error,
            "noKey": no_key,
            "dir": self.store.dir.to_string_lossy(),
        }))
    }

    /// Refreshes the Dev.to article list. No key isn't an error: Relay
    /// works locally until a post is sent.
    pub fn sync(&self) -> Result<Value, String> {
        // A failure is reported in the list's "error".
        let _ = self.refresh();
        self.list()
    }

    /// Fetches the article list into the cache and returns it. A failure
    /// keeps what was cached.
    fn refresh(&self) -> Result<BTreeMap<i64, Article>, String> {
        let fetched = self.forem.mine(&(self.key)());
        let mut r = self.remote();
        match fetched {
            Err(e) => {
                if e == NO_KEY {
                    r.error.clear();
                } else {
                    (self.log)("warn", "sync failed");
                    r.error = e.clone();
                }
                Err(e)
            }
            Ok(arts) => {
                (self.log)("debug", &format!("synced {} articles", arts.len()));
                r.error.clear();
                r.synced_at = Some(Timestamp::now());
                r.articles = arts.into_iter().map(|a| (a.id, a)).collect();
                Ok(r.articles.clone())
            }
        }
    }

    /// A post; a Dev.to-only article is imported into a local file first,
    /// once: asking for it again returns that file.
    pub fn get(&self, id: &str) -> Result<Post, String> {
        let Some(dev) = id.strip_prefix(REMOTE_PREFIX) else { return self.store.get(id) };
        let dev: i64 = dev.parse().map_err(|_| format!("bad id {id:?}"))?;
        // Held from the look for a local copy until the import is saved, so
        // two opens of one row (a double-click) can't both import it.
        let _g = self.writing();
        // Newest first, should there already be more than one.
        if let Some(p) = self.store.list()?.into_iter().find(|p| p.meta.devto_id == dev) {
            return Ok(p);
        }
        let a = self.remote().articles.get(&dev).cloned().ok_or("article not found; sync with Dev.to")?;
        let (body, level) = disclosure::remote_body(&a.body_markdown, &a.ai_disclosure_level);
        let mut p = Post { body, ..Default::default() };
        let m = &mut p.meta;
        m.ai = if level.is_empty() { disclosure::NONE } else { level }.to_string();
        (m.title, m.tags, m.description) = (a.title.clone(), a.tag_list.clone(), a.description.clone());
        m.canonical_url = if a.canonical_url == a.url { String::new() } else { a.canonical_url.clone() };
        (m.devto_id, m.devto_url, m.sent_at) = (a.id, a.url.clone(), parse_time(&a.created_at));
        m.devto_hash = drift::fingerprint(&a.title, &a.body_markdown);
        m.series = a.series.clone().unwrap_or_default();
        (self.log)("info", &format!("imported Dev.to article {}", a.id));
        self.store.save(p)
    }

    pub fn create(&self) -> Result<Post, String> {
        let mut p = Post::default();
        p.meta.title = "Untitled post".into();
        p.meta.ai = disclosure::ASSISTED.into();
        self.store.save(p)
    }

    /// A post from a Buffer idea: its title, or the text's first line, and
    /// the text as opening notes.
    pub fn create_from_idea(&self, title: &str, text: &str) -> Result<Post, String> {
        let (title, body) = idea_post(title, text);
        let mut p = Post { body, ..Default::default() };
        p.meta.title = title;
        p.meta.ai = disclosure::ASSISTED.into();
        let p = self.store.save(p)?;
        (self.log)("info", &format!("post {} started from a Buffer idea", p.id));
        Ok(p)
    }

    /// A new local post another plugin wrote (Ship's draft): only its
    /// title, tags, AI disclosure, Plane links and body are taken, so it can
    /// never overwrite a post or carry Dev.to or Buffer state.
    pub fn create_draft(&self, v: &Value) -> Result<Post, String> {
        let from = post_from_json(v)?;
        let mut p = Post { body: from.body, ..Default::default() };
        p.meta.title = if from.meta.title.trim().is_empty() { "Untitled post".into() } else { from.meta.title };
        p.meta.tags = from.meta.tags;
        p.meta.tags.truncate(4);
        p.meta.ai = from.meta.ai;
        p.meta.plane_items = from.meta.plane_items;
        let p = self.store.save(p)?;
        (self.log)("info", &format!("post {} drafted by a plugin", p.id));
        Ok(p)
    }

    /// Saves the editor's copy. Promotions and the Dev.to fields are this
    /// side's: the editor's copy may predate a promotion or a send.
    pub fn save(&self, mut p: Post) -> Result<Post, String> {
        p.meta.tags.truncate(4);
        let _g = self.writing();
        if let Ok(old) = self.store.get(&p.id) {
            p.meta.promotions = old.meta.promotions;
            p.meta.devto_hash = old.meta.devto_hash;
            (p.meta.devto_id, p.meta.devto_url, p.meta.sent_at) = (old.meta.devto_id, old.meta.devto_url, old.meta.sent_at);
            // Keys a newer app wrote survive an editor save.
            for (k, v) in old.meta.extra {
                p.meta.extra.entry(k).or_insert(v);
            }
        }
        self.store.save(p)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        (self.log)("info", &format!("deleted post {id}"));
        let _g = self.writing();
        self.store.delete(id)
    }

    /// Creates an unpublished draft or updates the article. An article
    /// edited on Dev.to since the last send comes back as a drift, and
    /// nothing is sent, unless `overwrite`.
    pub fn send(&self, id: &str, overwrite: bool) -> Result<Value, String> {
        let p = self.store.get(id)?;
        if p.meta.devto_id != 0
            && !overwrite
            && let Some(d) = self.check_drift(&p)?
        {
            (self.log)("notice", &format!("send of {id} held: changed on Dev.to"));
            return Ok(json!({ "post": post_json(&p), "drift": d }));
        }
        let key = (self.key)();
        let payload = payload(&p);
        let sent = if p.meta.devto_id != 0 {
            self.forem.update(&key, p.meta.devto_id, payload.clone())
        } else {
            self.forem.create_draft(&key, payload.clone())
        };
        let a = sent.inspect_err(|_| (self.log)("warn", &format!("send of {id} failed")))?;
        (self.log)("notice", &format!("sent {id} as Dev.to article {}", a.id));
        let (dev, url) = (a.id, a.url.clone());
        // What Dev.to now holds, as it reports it (it may normalise the text).
        let hash = drift::fingerprint(&a.title, first_non_empty(&[&a.body_markdown, &payload.body_markdown]));
        self.remote().articles.insert(a.id, a);
        let saved = self.change(id, |p| {
            p.meta.devto_id = dev;
            p.meta.sent_at = Some(Timestamp::now());
            if !url.is_empty() {
                p.meta.devto_url = url;
            }
            p.meta.devto_hash = hash;
        })?;
        Ok(json!({ "post": post_json(&saved), "drift": null }))
    }

    /// Makes a post live, as it stands on Dev.to: the placeholder check
    /// reads Dev.to's copy, where images are usually swapped in. It must be
    /// fetched now; neither the cache nor the local file will do.
    pub fn publish(&self, id: &str) -> Result<Post, String> {
        let p = self.store.get(id)?;
        if p.meta.devto_id == 0 {
            return Err("send this post to Dev.to first".into());
        }
        let unchecked = |why: &str| {
            (self.log)("notice", &format!("publish of {id} refused: Dev.to's copy couldn't be checked"));
            format!("couldn't check Dev.to's copy before publishing: {why}")
        };
        let live = self.refresh().map_err(|e| unchecked(&e))?;
        let body = live.get(&p.meta.devto_id).map(|a| a.body_markdown.as_str()).filter(|b| !b.is_empty());
        let body = body.ok_or_else(|| unchecked("it didn't list the article's text; try again shortly"))?;
        if body.contains(IMAGE_PLACEHOLDER) {
            (self.log)("notice", &format!("publish of {id} refused: image placeholders remain"));
            return Err("replace the image placeholders on Dev.to before publishing".into());
        }
        let a = self.forem.publish(&(self.key)(), p.meta.devto_id)?;
        (self.log)("notice", &format!("published {id}"));
        let url = a.url.clone();
        self.remote().articles.insert(a.id, a);
        self.change(id, |p| {
            if !url.is_empty() {
                p.meta.devto_url = url;
            }
        })
    }

    /// The article as Dev.to has it, else the local copy.
    pub fn article_body(&self, p: &Post) -> String {
        match self.remote().articles.get(&p.meta.devto_id) {
            Some(a) if p.meta.devto_id != 0 && !a.body_markdown.is_empty() => a.body_markdown.clone(),
            _ => p.body.clone(),
        }
    }

    /// The live article's link; an error until Dev.to has published it.
    pub fn published_url(&self, id: &str) -> Result<String, String> {
        let p = self.store.get(id)?;
        let r = self.remote();
        match r.articles.get(&p.meta.devto_id) {
            Some(a) if p.meta.devto_id != 0 && a.published && !a.url.is_empty() => Ok(a.url.clone()),
            _ => Err("this post isn't published on Dev.to yet".into()),
        }
    }

    /// The article link of the post that promoted `buffer_id`, or "".
    pub fn promotion_url(&self, buffer_id: &str) -> String {
        if buffer_id.is_empty() {
            return String::new();
        }
        let Ok(local) = self.store.list() else { return String::new() };
        local
            .iter()
            .find(|p| p.meta.promotions.iter().any(|pr| pr.buffer_id == buffer_id))
            .map(|p| self.published_url(&p.id).unwrap_or_else(|_| p.meta.devto_url.clone()))
            .unwrap_or_default()
    }

    pub fn record_promotion(&self, id: &str, promo: Promotion) -> Result<Post, String> {
        self.change(id, |p| p.meta.promotions.push(promo))
    }

    /// Series in use, across local posts and Dev.to.
    pub fn series(&self) -> Result<Vec<String>, String> {
        let mut seen: BTreeSet<String> = self.store.list()?.into_iter().map(|p| p.meta.series).filter(|s| !s.is_empty()).collect();
        seen.extend(self.remote().articles.values().filter_map(|a| a.series.clone()).filter(|s| !s.is_empty()));
        Ok(seen.into_iter().collect())
    }

    /// Back to a Dev.to draft; only on the user's confirmed request.
    pub fn unpublish(&self, id: &str) -> Result<Post, String> {
        let p = self.store.get(id)?;
        if p.meta.devto_id == 0 {
            return Err("this post isn't on Dev.to".into());
        }
        let a = self.forem.unpublish(&(self.key)(), p.meta.devto_id)?;
        (self.log)("notice", &format!("unpublished {id}"));
        let url = a.url.clone();
        if a.id != 0 {
            self.remote().articles.insert(a.id, a);
        }
        self.change(id, |p| {
            if !url.is_empty() {
                p.meta.devto_url = url;
            }
        })
    }

    /// Dev.to's page that deletes the article: the API can't.
    pub fn delete_url(&self, id: &str) -> Result<String, String> {
        let p = self.store.get(id)?;
        if p.meta.devto_id == 0 {
            return Err("this post isn't on Dev.to".into());
        }
        let link = match self.remote().articles.get(&p.meta.devto_id) {
            Some(a) if !a.url.is_empty() => a.url.clone(),
            _ => p.meta.devto_url.clone(),
        };
        Ok(delete_link(&link))
    }

    /// Makes a post local again, forgetting its article and promotions.
    pub fn unlink(&self, id: &str) -> Result<Post, String> {
        (self.log)("notice", &format!("unlinked {id} from Dev.to"));
        self.change(id, |p| {
            let m = &mut p.meta;
            (m.devto_id, m.devto_url, m.devto_hash, m.sent_at) = (0, String::new(), String::new(), None);
            m.promotions.clear();
        })
    }

    fn check_drift(&self, p: &Post) -> Result<Option<Drift>, String> {
        let _ = self.sync();
        let r = self.remote();
        match r.articles.get(&p.meta.devto_id) {
            Some(a) => Ok(drift::drift(p, a)),
            None if !r.error.is_empty() => Err(format!("couldn't check Dev.to's copy before updating: {}", r.error)),
            // Gone from Dev.to: the update will say so.
            None => Ok(None),
        }
    }

    pub fn drift_of(&self, id: &str) -> Result<Option<Drift>, String> {
        let p = self.store.get(id)?;
        if p.meta.devto_id == 0 {
            return Ok(None);
        }
        self.check_drift(&p)
    }

    /// Replaces Relay's title and body with Dev.to's copy.
    pub fn pull(&self, id: &str) -> Result<Post, String> {
        let p = self.store.get(id)?;
        if p.meta.devto_id == 0 {
            return Err("this post isn't on Dev.to yet".into());
        }
        let _ = self.sync();
        let a = self.remote().articles.get(&p.meta.devto_id).cloned().ok_or("couldn't load Dev.to's copy; sync and try again")?;
        let (body, level) = disclosure::remote_body(&a.body_markdown, &a.ai_disclosure_level);
        (self.log)("notice", &format!("pulled {id} from Dev.to"));
        self.change(id, |p| {
            p.meta.title = a.title.clone();
            p.body = body;
            if !level.is_empty() {
                p.meta.ai = level.to_string();
            }
            p.meta.devto_hash = drift::fingerprint(&a.title, &a.body_markdown);
        })
    }
}

fn payload(p: &Post) -> Payload {
    let m = &p.meta;
    Payload {
        title: m.title.clone(),
        body_markdown: p.body.clone(),
        series: m.series.clone(),
        canonical_url: m.canonical_url.clone(),
        description: m.description.clone(),
        tags: m.tags.join(","),
        ai_disclosure_level: disclosure::devto_level(&m.ai).to_string(),
        published: None,
    }
}

/// `https://dev.to/<user>/<slug>/delete_confirm`, or the dashboard when the
/// link isn't an article on dev.to.
pub fn delete_link(link: &str) -> String {
    let fallback = "https://dev.to/dashboard".to_string();
    let Ok(mut u) = url::Url::parse(link) else { return fallback };
    let host = u.host_str().unwrap_or("");
    let path = u.path().trim_matches('/').to_string();
    if u.scheme() != "https" || (host != "dev.to" && !host.ends_with(".dev.to")) || path.matches('/').count() != 1 {
        return fallback;
    }
    u.set_query(None);
    u.set_fragment(None);
    u.set_path(&format!("/{path}/delete_confirm"));
    u.to_string()
}

fn idea_post(title: &str, text: &str) -> (String, String) {
    let (mut title, mut text) = (title.trim().to_string(), text.trim().to_string());
    if title.is_empty() {
        let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
        let first = first.trim_start_matches(['#', ' ']).trim().to_string();
        if first.chars().count() <= 100 {
            (title, text) = (first, rest.trim().to_string());
        } else {
            title = format!("{}…", first.chars().take(80).collect::<String>().trim());
        }
    }
    if title.is_empty() {
        title = "Untitled post".into();
    }
    if !text.is_empty() {
        text.push('\n');
    }
    (title, text)
}

fn parse_time(s: &str) -> Option<Timestamp> {
    s.parse().ok()
}

fn first_non_empty<'a>(v: &[&'a str]) -> &'a str {
    v.iter().copied().find(|s| !s.is_empty()).unwrap_or("")
}

/// A time as Go's JSON writes it; none is Go's zero time.
fn time_json(t: Option<Timestamp>) -> Value {
    Value::from(t.map(|t| t.to_string()).unwrap_or_else(|| "0001-01-01T00:00:00Z".into()))
}

fn time_from(v: Option<&Value>) -> Option<Timestamp> {
    v.and_then(Value::as_str).filter(|s| !s.starts_with("0001-01-01")).and_then(|s| s.parse().ok())
}

/// One row of the posts list (Go's PostSummary).
#[derive(Default)]
struct Row {
    id: String,
    title: String,
    local: bool,
    devto_id: i64,
    published: bool,
    published_at: String,
    views: i64,
    url: String,
    updated_at: Option<Timestamp>,
    sent_at: Option<Timestamp>,
    remote_changed: bool,
    gone: bool,
    plane_items: Vec<PlaneLink>,
    promotions: usize,
}

impl Row {
    fn json(&self) -> Value {
        json!({
            "id": self.id, "title": self.title, "local": self.local, "devtoId": self.devto_id,
            "published": self.published, "publishedAt": self.published_at, "views": self.views,
            "url": self.url, "updatedAt": time_json(self.updated_at), "sentAt": time_json(self.sent_at),
            "remoteChanged": self.remote_changed, "gone": self.gone,
            "planeItems": self.plane_items.iter().map(plane_json).collect::<Vec<_>>(),
            "promotions": self.promotions,
        })
    }
}

fn plane_json(l: &PlaneLink) -> Value {
    json!({ "projectId": l.project_id, "itemId": l.item_id })
}

fn promotion_json(p: &Promotion) -> Value {
    json!({
        "bufferId": p.buffer_id, "channel": p.channel, "channelId": p.channel_id, "service": p.service,
        "timing": p.timing, "dueAt": time_json(p.due_at), "at": time_json(p.at),
    })
}

fn s(v: &Map<String, Value>, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn promotion_from_json(v: &Value) -> Result<Promotion, String> {
    let o = v.as_object().ok_or("a promotion must be an object")?;
    Ok(Promotion {
        buffer_id: s(o, "bufferId"),
        channel: s(o, "channel"),
        channel_id: s(o, "channelId"),
        service: s(o, "service"),
        timing: s(o, "timing"),
        due_at: time_from(o.get("dueAt")),
        at: time_from(o.get("at")),
    })
}

/// A post as Go's JSON has it: the meta's fields beside id and body.
pub fn post_json(p: &Post) -> Value {
    let m = &p.meta;
    json!({
        "id": p.id, "title": m.title, "tags": m.tags, "series": m.series, "description": m.description,
        "canonicalUrl": m.canonical_url, "ai": m.ai, "devtoId": m.devto_id, "devtoUrl": m.devto_url,
        "sentAt": time_json(m.sent_at), "devtoHash": m.devto_hash,
        "promotions": m.promotions.iter().map(promotion_json).collect::<Vec<_>>(),
        "planeItems": m.plane_items.iter().map(plane_json).collect::<Vec<_>>(),
        "updatedAt": time_json(m.updated_at), "body": p.body,
    })
}

pub fn post_from_json(v: &Value) -> Result<Post, String> {
    let o = v.as_object().ok_or("a post must be an object")?;
    let strings = |k: &str| -> Vec<String> {
        o.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let mut p = Post { id: s(o, "id"), body: s(o, "body"), ..Default::default() };
    let m = &mut p.meta;
    (m.title, m.tags, m.series, m.description) = (s(o, "title"), strings("tags"), s(o, "series"), s(o, "description"));
    (m.canonical_url, m.ai, m.devto_url, m.devto_hash) = (s(o, "canonicalUrl"), s(o, "ai"), s(o, "devtoUrl"), s(o, "devtoHash"));
    m.devto_id = o.get("devtoId").and_then(Value::as_i64).unwrap_or(0);
    m.sent_at = time_from(o.get("sentAt"));
    m.updated_at = time_from(o.get("updatedAt"));
    m.plane_items = o
        .get("planeItems")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_object)
                .map(|l| PlaneLink { project_id: s(l, "projectId"), item_id: s(l, "itemId") })
                .collect()
        })
        .unwrap_or_default();
    m.promotions = match o.get("promotions").and_then(Value::as_array) {
        Some(a) => a.iter().map(promotion_from_json).collect::<Result<_, _>>()?,
        None => vec![],
    };
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ideas_become_posts() {
        assert_eq!(idea_post("", "# A title\nnotes\n"), ("A title".into(), "notes\n".into()));
        assert_eq!(idea_post("Given", "text"), ("Given".into(), "text\n".into()));
        assert_eq!(idea_post("", ""), ("Untitled post".into(), String::new()));
        let long = "x".repeat(120);
        let (t, b) = idea_post("", &long);
        assert_eq!(t.chars().count(), 81);
        assert_eq!(b, format!("{long}\n"));
    }

    #[test]
    fn delete_links() {
        assert_eq!(delete_link("https://dev.to/ashwin/my-post-1abc?x=1#c"), "https://dev.to/ashwin/my-post-1abc/delete_confirm");
        assert_eq!(delete_link("https://evil.example/ashwin/p"), "https://dev.to/dashboard");
        assert_eq!(delete_link("http://dev.to/ashwin/p"), "https://dev.to/dashboard");
        assert_eq!(delete_link("https://dev.to/ashwin"), "https://dev.to/dashboard");
    }

    #[test]
    fn post_json_round_trips() {
        let mut p = Post { id: "20261213-0a0b0c0d".into(), body: "b".into(), ..Default::default() };
        p.meta.title = "T".into();
        p.meta.tags = vec!["rust".into()];
        p.meta.sent_at = Some("2026-12-13T10:00:00Z".parse().unwrap());
        p.meta.promotions.push(Promotion { buffer_id: "b1".into(), at: Some(Timestamp::UNIX_EPOCH), ..Default::default() });
        p.meta.plane_items.push(PlaneLink { project_id: "p".into(), item_id: "i".into() });
        let v = post_json(&p);
        assert_eq!(v["sentAt"], "2026-12-13T10:00:00Z");
        assert_eq!(v["updatedAt"], "0001-01-01T00:00:00Z");
        assert_eq!(post_from_json(&v).unwrap(), p);
    }
}
