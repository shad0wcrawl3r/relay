//! Planning in Buffer (experimental, as Buffer's content item API is), as
//! bufferplan.go and internal/planning: Buffer content items shown as a
//! board project (`buffer-plan`, source "buffer"). Columns before posting
//! are "Relay: …" tags Relay creates; untagged items are ideas, and items
//! that already hold channel posts are Scheduled or Published, from their
//! posts. Buffer is reached through the Buffer plugin's `buffer-planning`
//! capability. Card text stays in memory: never stored or logged.

use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config;
use crate::host::Host;
use crate::model::{Cycle, Item, ItemDetail, ItemPatch, Label, Module, NewItem, Project, Snapshot, State};

/// The board project's ID; never a Plane UUID.
pub const PROJECT_ID: &str = "buffer-plan";
/// Prefixes card keys and keys the project in Settings.
pub const IDENTIFIER: &str = "BUF";
/// Marks the tags Relay uses as columns.
pub const TAG_PREFIX: &str = "Relay: ";
pub const CAPABILITY: &str = "buffer-planning";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub color: &'static str,
    /// The Buffer tag that puts a draft here; derived columns have none.
    pub tag: &'static str,
}

pub const IDEA: Column = Column { id: "buffer:idea", name: "Idea", group: "backlog", color: "#a855f7", tag: "" };
pub const TODO: Column = Column { id: "buffer:todo", name: "Todo", group: "unstarted", color: "#60646c", tag: "Relay: To do" };
pub const DOING: Column = Column { id: "buffer:doing", name: "In Progress", group: "started", color: "#f59e0b", tag: "Relay: In progress" };
pub const READY: Column = Column { id: "buffer:ready", name: "Ready", group: "started", color: "#3b82f6", tag: "Relay: Ready" };
pub const SCHEDULED: Column = Column { id: "buffer:scheduled", name: "Scheduled", group: "started", color: "#14b8a6", tag: "" };
pub const PUBLISHED: Column = Column { id: "buffer:published", name: "Published", group: "completed", color: "#46a758", tag: "" };
pub const COLUMNS: [Column; 6] = [IDEA, TODO, DOING, READY, SCHEDULED, PUBLISHED];

impl Column {
    pub fn by_id(id: &str) -> Option<Column> {
        COLUMNS.iter().copied().find(|c| c.id == id)
    }

    /// Scheduled and Published follow the item's posts, which Buffer manages.
    pub fn movable(&self) -> bool {
        *self != SCHEDULED && *self != PUBLISHED
    }
}

/// A content item, as the Buffer plugin sends it (internal/buffer/plan.go).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ContentItem {
    pub id: String,
    pub title: String,
    pub target_date: String,
    pub created_at: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub tags: Vec<OrgTag>,
    pub can_delete: bool,
    pub draft: Option<ItemDraft>,
    /// Go sends null for a draft's.
    #[serde(deserialize_with = "null_as_empty")]
    pub posts: Vec<ItemPost>,
}

fn null_as_empty<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ItemDraft {
    pub text: String,
    pub ai_assisted: bool,
    pub has_assets: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ItemPost {
    pub id: String,
    pub status: String,
    pub text: String,
    pub due_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct OrgTag {
    pub id: String,
    pub name: String,
    pub color: String,
    pub is_locked: bool,
}

pub fn is_column_tag(t: &OrgTag) -> bool {
    t.name.starts_with(TAG_PREFIX)
}

/// Where a content item sits on the board.
pub fn column_of(it: &ContentItem) -> Column {
    if it.draft.is_none() {
        if !it.posts.is_empty() && it.posts.iter().all(|p| p.status == "sent") {
            return PUBLISHED;
        }
        return SCHEDULED;
    }
    // The last column tag wins, if someone added two in Buffer.
    for t in it.tags.iter().rev() {
        if let Some(c) = COLUMNS.iter().find(|c| !c.tag.is_empty() && t.name == c.tag) {
            return *c;
        }
    }
    IDEA
}

fn tag_ids(it: &ContentItem, column: bool) -> Vec<String> {
    it.tags.iter().filter(|t| is_column_tag(t) == column).map(|t| t.id.clone()).collect()
}

/// The item's tag IDs that aren't column tags.
pub fn label_tags(it: &ContentItem) -> Vec<String> {
    tag_ids(it, false)
}

/// Its column tag IDs: normally one, none for an idea.
pub fn column_tags(it: &ContentItem) -> Vec<String> {
    tag_ids(it, true)
}

/// A short, stable card key from the content item ID.
pub fn key(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    let short: String = chars[chars.len().saturating_sub(6)..].iter().collect();
    format!("{IDENTIFIER}-{}", short.to_uppercase())
}

/// The title, or the first line of the content.
pub fn name(it: &ContentItem) -> String {
    let t = it.title.trim();
    if !t.is_empty() {
        return t.to_string();
    }
    let text = match &it.draft {
        Some(d) => d.text.as_str(),
        None => it.posts.first().map_or("", |p| p.text.as_str()),
    };
    let line = text.trim().split('\n').next().unwrap_or("");
    let chars: Vec<char> = line.chars().collect();
    let line = if chars.len() > 80 { chars[..79].iter().collect::<String>() + "…" } else { line.to_string() };
    if line.is_empty() { "Untitled".into() } else { line }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}

fn paragraphs(text: &str) -> String {
    text.trim()
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| format!("<p>{}</p>", escape(p).replace('\n', "<br>")))
        .collect()
}

/// The card's content as HTML: the draft, or each post.
pub fn description(it: &ContentItem) -> String {
    match &it.draft {
        Some(d) => paragraphs(&d.text),
        None => it.posts.iter().map(|p| format!("<p><strong>{}</strong></p>{}", escape(&p.status), paragraphs(&p.text))).collect(),
    }
}

fn day(dt: &str) -> String {
    dt.get(..10).map_or(dt.to_string(), str::to_string)
}

/// A content item as a card.
pub fn item(it: &ContentItem) -> Item {
    Item {
        id: it.id.clone(),
        project_id: PROJECT_ID.into(),
        key: key(&it.id),
        name: name(it),
        state_id: column_of(it).id.into(),
        priority: "none".into(),
        label_ids: label_tags(it),
        target_date: day(&it.target_date),
        created_at: it.created_at.clone(),
        updated_at: it.created_at.clone(),
        ..Default::default()
    }
}

/// The board project from an organization's items and tags.
pub fn project(name: &str, items: &[ContentItem], tags: &[OrgTag]) -> Project {
    Project {
        id: PROJECT_ID.into(),
        identifier: IDENTIFIER.into(),
        name: name.into(),
        source: "buffer".into(),
        states: COLUMNS
            .iter()
            .enumerate()
            .map(|(i, c)| State { id: c.id.into(), name: c.name.into(), color: c.color.into(), group: c.group.into(), default: i == 0 })
            .collect(),
        labels: tags
            .iter()
            .filter(|t| !is_column_tag(t))
            .map(|t| Label { id: t.id.clone(), name: t.name.clone(), color: t.color.clone() })
            .collect(),
        modules: Vec::<Module>::new(),
        cycles: Vec::<Cycle>::new(),
        items: items.iter().map(item).collect(),
        ..Default::default()
    }
}

fn unescape(s: &str) -> String {
    static ENTITY: OnceLock<Regex> = OnceLock::new();
    let re = ENTITY.get_or_init(|| Regex::new(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z]+);").unwrap());
    re.replace_all(s, |c: &regex::Captures| {
        let e = &c[1];
        let ch = match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            _ if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        ch.map_or(c[0].to_string(), |ch| ch.to_string())
    })
    .into_owned()
}

/// A description's HTML as plain text, as ideasync.go's htmlToText.
pub fn html_to_text(s: &str) -> String {
    static BLOCK_END: OnceLock<Regex> = OnceLock::new();
    static ANY_TAG: OnceLock<Regex> = OnceLock::new();
    static BLANK_RUN: OnceLock<Regex> = OnceLock::new();
    let block = BLOCK_END.get_or_init(|| Regex::new(r"(?i)</(p|div|li|h[1-6]|blockquote|pre)>|<br\s*/?>").unwrap());
    let tag = ANY_TAG.get_or_init(|| Regex::new(r"<[^>]*>").unwrap());
    let blank = BLANK_RUN.get_or_init(|| Regex::new(r"\n{3,}").unwrap());
    let s = block.replace_all(s, "\n\n");
    let s = unescape(&tag.replace_all(&s, ""));
    let lines: Vec<&str> = s.split('\n').map(|l| l.trim_end_matches([' ', '\t'])).collect();
    blank.replace_all(&lines.join("\n"), "\n\n").trim().to_string()
}

#[derive(Default)]
struct Board {
    org_id: String,
    org_name: String,
    items: Vec<ContentItem>,
    tags: Vec<OrgTag>,
    err: String,
    loaded: bool,
}

/// The last load of the board.
pub struct BufferPlan {
    host: Arc<dyn Host>,
    board: Mutex<Board>,
}

fn decode<T: for<'de> Deserialize<'de>>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("Buffer planning: bad reply: {e}"))
}

impl BufferPlan {
    pub fn new(host: Arc<dyn Host>) -> BufferPlan {
        BufferPlan { host, board: Mutex::new(Board::default()) }
    }

    fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.host.call(CAPABILITY, method, args)
    }

    /// `{enabled, orgId}`, as Go's BufferPlanning.
    pub fn setting(&self) -> Value {
        let c = config::planning(&*self.host);
        json!({"enabled": c.buffer, "orgId": c.buffer_org})
    }

    /// Turned on, and Buffer is signed in.
    pub fn on(&self) -> bool {
        config::planning(&*self.host).buffer && self.call("Connected", vec![]).ok().and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// Reloads the organization's content items and tags.
    pub fn refresh(&self) {
        if !self.on() {
            *self.board.lock().unwrap() = Board::default();
            return;
        }
        let loaded = (|| {
            let (org_id, org_name) = self.organization()?;
            let items: Vec<ContentItem> = decode(self.call("ContentItems", vec![json!(org_id)])?)?;
            let tags: Vec<OrgTag> = decode(self.call("Tags", vec![json!(org_id)])?)?;
            Ok::<_, String>(Board { org_id, org_name, items, tags, err: String::new(), loaded: true })
        })();
        let mut b = self.board.lock().unwrap();
        match loaded {
            Ok(next) => {
                self.host.log("debug", &format!("planning board loaded: {} cards", next.items.len()));
                *b = next;
            }
            Err(e) => {
                self.host.log("warn", &format!("planning board load failed: {e}"));
                b.err = e;
            }
        }
    }

    fn organization(&self) -> Result<(String, String), String> {
        let orgs = self.call("Organizations", vec![])?;
        let want = config::planning(&*self.host).buffer_org;
        orgs.as_array()
            .into_iter()
            .flatten()
            .find(|o| want.is_empty() || o["id"].as_str() == Some(&want))
            .map(|o| (o["id"].as_str().unwrap_or("").to_string(), o["name"].as_str().unwrap_or("").to_string()))
            .ok_or_else(|| {
                "the Buffer organization chosen for planning isn't on this account any more; pick another in Settings → Publishing".to_string()
            })
    }

    /// The snapshot with the board added, when it's on.
    pub fn apply(&self, mut snap: Snapshot) -> Snapshot {
        if !self.on() {
            return snap;
        }
        let b = self.board.lock().unwrap();
        snap.buffer_plan = true;
        snap.buffer_plan_error = b.err.clone();
        if !b.loaded {
            return snap;
        }
        let name = if b.org_name.is_empty() { "Buffer plan".to_string() } else { format!("{} plan", b.org_name) };
        snap.projects.push(project(&name, &b.items, &b.tags));
        snap
    }

    fn find(&self, id: &str) -> Result<ContentItem, String> {
        self.board
            .lock()
            .unwrap()
            .items
            .iter()
            .find(|it| it.id == id)
            .cloned()
            .ok_or_else(|| "that card isn't on the Buffer board any more; sync and try again".to_string())
    }

    pub fn detail(&self, id: &str) -> Result<ItemDetail, String> {
        if !self.on() {
            return Err("planning in Buffer is off".into());
        }
        let it = self.find(id)?;
        Ok(ItemDetail { item: item(&it), description_html: description(&it), comments: vec![], activity: vec![] })
    }

    /// The Buffer tag for a column, made on first use.
    fn column_tag(&self, c: Column) -> Result<String, String> {
        if c.tag.is_empty() {
            return Ok(String::new());
        }
        let org = {
            let b = self.board.lock().unwrap();
            if let Some(t) = b.tags.iter().find(|t| t.name == c.tag) {
                return Ok(t.id.clone());
            }
            b.org_id.clone()
        };
        let t: OrgTag = decode(self.call("CreateTag", vec![json!(org), json!(c.tag), json!(c.color)])?)?;
        let id = t.id.clone();
        self.board.lock().unwrap().tags.push(t);
        Ok(id)
    }

    pub fn update(&self, id: &str, patch: &ItemPatch) -> Result<(), String> {
        let it = self.find(id)?;
        if patch.priority.as_deref().is_some_and(|p| p != "none") {
            return Err("Buffer cards don't have priorities".into());
        }
        if patch.name.is_some() || patch.target_date.is_some() {
            let mut edit = json!({"id": id});
            if let Some(n) = &patch.name {
                edit["title"] = json!(n);
            }
            if let Some(d) = &patch.target_date {
                edit["targetDate"] = json!(d);
            }
            self.call("EditContentItem", vec![edit])?;
        }
        if patch.state_id.is_none() && patch.label_ids.is_none() {
            return Ok(());
        }
        // The tags to keep: labels (the new ones if given), then the column
        // tag (the new column's if moving).
        let mut tags = patch.label_ids.clone().unwrap_or_else(|| label_tags(&it));
        let mut column = column_tags(&it);
        if let Some(to) = &patch.state_id
            && *to != column_of(&it).id
        {
            let to = Column::by_id(to).ok_or("not a Buffer board column")?;
            if !to.movable() || !column_of(&it).movable() {
                return Err("Scheduled and Published follow the card's posts in Buffer: schedule or publish it there".into());
            }
            let tag = self.column_tag(to)?;
            column = if tag.is_empty() { vec![] } else { vec![tag] };
        }
        tags.extend(column);
        self.call("SetContentItemTags", vec![json!(it), json!(tags)]).map(drop)
    }

    pub fn create(&self, n: &NewItem) -> Result<Item, String> {
        let col = if n.state_id.is_empty() {
            IDEA
        } else {
            Column::by_id(&n.state_id)
                .filter(Column::movable)
                .ok_or("new Buffer cards start in Idea, Todo, In Progress or Ready")?
        };
        let tag = self.column_tag(col)?;
        let org = self.board.lock().unwrap().org_id.clone();
        let tags: Vec<String> = if tag.is_empty() { vec![] } else { vec![tag] };
        let new = json!({"organizationId": org, "title": n.name, "text": html_to_text(&n.description_html), "tagIds": tags});
        let it: ContentItem = decode(self.call("CreateContentItem", vec![new])?)?;
        let card = item(&it);
        self.board.lock().unwrap().items.push(it);
        Ok(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(id: &str, name: &str) -> OrgTag {
        OrgTag { id: id.into(), name: name.into(), ..Default::default() }
    }

    #[test]
    fn columns_from_tags_and_posts() {
        let draft = Some(ItemDraft { text: "Hello\nworld".into(), ..Default::default() });
        let mut it = ContentItem { id: "abcdef123456".into(), draft: draft.clone(), ..Default::default() };
        assert_eq!(column_of(&it), IDEA);
        it.tags = vec![tag("t1", "Relay: To do"), tag("l1", "launch"), tag("t2", "Relay: Ready")];
        assert_eq!(column_of(&it), READY, "the last column tag wins");
        assert_eq!(label_tags(&it), ["l1"]);
        assert_eq!(column_tags(&it), ["t1", "t2"]);
        assert_eq!(key(&it.id), "BUF-123456");
        assert_eq!(key("ab"), "BUF-AB");
        assert_eq!(name(&it), "Hello");
        let posted = ContentItem { draft: None, posts: vec![ItemPost { status: "sent".into(), ..Default::default() }], ..it.clone() };
        assert_eq!(column_of(&posted), PUBLISHED);
        let queued = ContentItem { posts: vec![ItemPost { status: "sent".into(), ..Default::default() }, ItemPost::default()], ..posted.clone() };
        assert_eq!(column_of(&queued), SCHEDULED);
        assert_eq!(column_of(&ContentItem::default()), SCHEDULED);
        assert!(!SCHEDULED.movable() && TODO.movable());
    }

    #[test]
    fn cards_and_project() {
        let it = ContentItem {
            id: "x1".into(),
            title: "  ".into(),
            target_date: "2026-12-20T12:00:00Z".into(),
            draft: Some(ItemDraft { text: "<b>One</b> & two\n\nThree".into(), ..Default::default() }),
            ..Default::default()
        };
        let c = item(&it);
        assert_eq!((c.name.as_str(), c.state_id.as_str(), c.target_date.as_str()), ("<b>One</b> & two", "buffer:idea", "2026-12-20"));
        assert_eq!(description(&it), "<p>&lt;b&gt;One&lt;/b&gt; &amp; two</p><p>Three</p>");
        let p = project("Acme plan", &[it], &[tag("t1", "Relay: Ready"), tag("l1", "launch")]);
        assert_eq!(p.states.len(), 6);
        assert!(p.states[0].default);
        assert_eq!(p.labels.len(), 1);
        assert_eq!(p.source, "buffer");
        assert_eq!(name(&ContentItem::default()), "Untitled");
        let long = ContentItem { title: String::new(), draft: Some(ItemDraft { text: "é".repeat(100), ..Default::default() }), ..Default::default() };
        assert_eq!(name(&long).chars().count(), 80);
    }

    #[test]
    fn html_to_plain_text() {
        assert_eq!(html_to_text("<p>One &amp; <b>two</b></p><p>Three<br>four</p>\n\n\n<ul><li>a</li></ul>"), "One & two\n\nThree\n\nfour\n\na");
        assert_eq!(html_to_text("<p>&#39;x&#x27; &lt;y&gt; &bogus;</p>"), "'x' <y> &bogus;");
    }
}
