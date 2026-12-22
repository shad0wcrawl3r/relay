//! The Plane data the app shows, as relay-core sends it (internal/plane), and
//! the derived values the sidebar and views need. Ports of
//! frontend/src/lib/plane.ts; keep the two in step until the webview goes.

use serde::Deserialize;

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Snapshot {
    pub connected: bool,
    pub cached: bool,
    pub syncing: bool,
    pub error: String,
    pub buffer_plan_error: String,
    /// RFC 3339; Go's zero time ("0001-…") before the first sync.
    pub synced_at: String,
    /// The project ⌘K creates in (Settings → Plane), by ID.
    pub capture_project: String,
    pub projects: Vec<Project>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub identifier: String,
    pub name: String,
    pub private: bool,
    pub locked: bool,
    /// A palette name (blue, purple, …); empty picks one from the identifier.
    pub color: String,
    /// "buffer" for the experimental Buffer planning board.
    pub source: String,
    pub states: Vec<State>,
    pub items: Vec<Item>,
    pub cycles: Vec<Cycle>,
    /// Modules (sub-projects); a locked project sends none.
    pub modules: Vec<Module>,
}

/// A Plane module, with whether it's lockable (`private`) and locked now.
#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Module {
    pub id: String,
    pub name: String,
    pub private: bool,
    pub locked: bool,
}

/// A Plane cycle: dates only (YYYY-MM-DD, possibly with a time).
#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Cycle {
    pub id: String,
    pub name: String,
    pub start_date: String,
    pub end_date: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub id: String,
    pub name: String,
    pub color: String,
    pub group: String,
    pub default: bool,
}

#[derive(Deserialize, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub project_id: String,
    pub key: String,
    pub name: String,
    pub state_id: String,
    pub updated_at: String,
    pub target_date: String,
    /// -1 when unknown (only fetched for Needs Review / In Debate).
    pub comment_count: i64,
    pub last_comment_by_agent: bool,
}

impl Default for Item {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            key: String::new(),
            name: String::new(),
            state_id: String::new(),
            updated_at: String::new(),
            target_date: String::new(),
            comment_count: -1,
            last_comment_by_agent: false,
        }
    }
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Detail {
    pub description_html: String,
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

impl Project {
    pub fn state(&self, id: &str) -> Option<&State> {
        self.states.iter().find(|s| s.id == id)
    }

    /// Items not in a completed or cancelled state.
    pub fn open_count(&self) -> usize {
        self.items.iter().filter(|i| !self.state(&i.state_id).is_some_and(State::is_done)).count()
    }

    pub fn find_state(&self, name: &str) -> Option<&State> {
        self.states.iter().find(|s| norm(&s.name) == norm(name))
    }

    pub fn default_state(&self) -> Option<&State> {
        self.states
            .iter()
            .find(|s| s.default)
            .or_else(|| ["backlog", "unstarted"].iter().find_map(|g| self.states.iter().find(|s| s.group == *g)))
            .or(self.states.first())
    }

    /// An ideas project: one with an Idea state.
    pub fn has_ideas(&self) -> bool {
        self.find_state("Idea").is_some()
    }

    /// Where quick capture puts a new item: Idea in an ideas project, else
    /// Backlog, else the default state.
    pub fn capture_state(&self) -> Option<&State> {
        let preferred = if self.has_ideas() { "Idea" } else { "Backlog" };
        self.find_state(preferred).or_else(|| self.default_state())
    }

    /// The sidebar glyph: first letter on the project's palette colour.
    pub fn glyph(&self) -> Glyph {
        let name = if self.color.is_empty() || palette(&self.color).is_none() {
            if self.identifier.is_empty() { "zinc".to_string() } else { auto_color(&self.identifier).to_string() }
        } else {
            self.color.clone()
        };
        let (bg, fg) = palette(&name).unwrap_or((0x27272a, 0xd4d4d8));
        let letter = self.name.chars().chain(self.identifier.chars()).next().unwrap_or('?');
        Glyph { letter: letter.to_uppercase().collect(), bg, fg }
    }
}

impl State {
    pub fn is_done(&self) -> bool {
        self.group == "completed" || self.group == "cancelled"
    }

    /// The design's colour for known state names, else Plane's.
    pub fn color(&self) -> u32 {
        let known = match norm(&self.name).as_str() {
            "backlog" | "todo" => Some(0x60646c),
            "ready for agent" => Some(0x3b82f6),
            "agent working" => Some(0x6366f1),
            "in progress" | "building" => Some(0xf59e0b),
            "blocked" | "waiting on student" => Some(0xef4444),
            "needs review" | "in debate" => Some(0xec4899),
            "done" => Some(0x46a758),
            "cancelled" => Some(0x9aa4bc),
            "idea" => Some(0xa855f7),
            "approved" => Some(0x14b8a6),
            _ => None,
        };
        known.unwrap_or_else(|| hex(&self.color).unwrap_or(0x60646c))
    }
}

pub struct Glyph {
    pub letter: String,
    pub bg: u32,
    pub fg: u32,
}

/// Background and foreground of a project palette colour
/// (internal/plane/arrange.go names them).
fn palette(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "blue" => (0x1e293b, 0x93c5fd),
        "purple" => (0x2e1a47, 0xd8b4fe),
        "teal" => (0x123534, 0x5eead4),
        "green" => (0x16301d, 0x86efac),
        "amber" => (0x3a2a0d, 0xfcd34d),
        "orange" => (0x3b1f0f, 0xfdba74),
        "rose" => (0x3b1220, 0xfda4af),
        "zinc" => (0x27272a, 0xd4d4d8),
        _ => return None,
    })
}

/// The colour a project shows without one picked: stable per identifier.
fn auto_color(identifier: &str) -> &'static str {
    const AUTO: [&str; 7] = ["blue", "purple", "teal", "green", "amber", "orange", "rose"];
    let mut h: u32 = 0;
    for ch in identifier.to_uppercase().encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(ch as u32);
    }
    AUTO[h as usize % AUTO.len()]
}

/// Items that want the user: Needs Review, In Debate with the agent's reply
/// (or an unknown thread), Blocked / Waiting on Student, and overdue work.
/// `today` is the local date, YYYY-MM-DD.
pub fn wants_attention(it: &Item, s: Option<&State>, today: &str) -> bool {
    let name = s.map(|s| norm(&s.name)).unwrap_or_default();
    let flagged = match name.as_str() {
        "needs review" | "blocked" | "waiting on student" => true,
        "in debate" => it.last_comment_by_agent || it.comment_count < 0,
        _ => false,
    };
    flagged || is_overdue(it, s, today)
}

pub fn attention_count(projects: &[Project], today: &str) -> usize {
    projects
        .iter()
        .filter(|p| !p.locked)
        .map(|p| p.items.iter().filter(|it| wants_attention(it, p.state(&it.state_id), today)).count())
        .sum()
}

pub fn is_overdue(it: &Item, s: Option<&State>, today: &str) -> bool {
    // target_date may carry a time; its date part is what counts.
    let date = it.target_date.get(..10).unwrap_or("");
    !date.is_empty() && !s.is_some_and(State::is_done) && date < today
}

/// The local date as YYYY-MM-DD.
pub fn today() -> String {
    jiff::Zoned::now().date().to_string()
}

/// "just now", "4m ago", "2h ago", "3d ago" for an RFC 3339 time; empty for
/// Go's zero time or anything unparseable.
pub fn synced_ago(at: &str, now: jiff::Timestamp) -> String {
    let Ok(t) = at.parse::<jiff::Timestamp>() else { return String::new() };
    if at.starts_with("0001") {
        return String::new();
    }
    let s = now.as_second() - t.as_second();
    match s {
        ..60 => "just now".into(),
        60..3600 => format!("{}m ago", s / 60),
        3600..86400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86400),
    }
}

impl Snapshot {
    /// The items of one project, or of every unlocked project, most recently
    /// updated first, with their state.
    pub fn rows(&self, project: Option<&str>) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .projects
            .iter()
            .filter(|p| !p.locked && project.is_none_or(|id| p.id == id))
            .flat_map(|p| {
                p.items.iter().map(move |i| Row {
                    item: i.clone(),
                    state: p.state(&i.state_id).cloned().unwrap_or_default(),
                })
            })
            .collect();
        rows.sort_by(|a, b| b.item.updated_at.cmp(&a.item.updated_at));
        rows
    }

    /// Attention's rows, most recently updated first.
    pub fn attention_rows(&self, today: &str) -> Vec<Row> {
        let mut rows = self.rows(None);
        rows.retain(|r| wants_attention(&r.item, Some(&r.state).filter(|s| !s.id.is_empty()), today));
        rows
    }

    /// Whether there is anything live to show: connected, or a cached board.
    pub fn boards_on(&self) -> bool {
        self.connected || !self.projects.is_empty()
    }
}

#[derive(Clone)]
pub struct Row {
    pub item: Item,
    pub state: State,
}

impl Snapshot {
    /// The row for one item, if its project is shown and unlocked.
    pub fn row_for(&self, project_id: &str, item_id: &str) -> Option<Row> {
        let p = self.projects.iter().find(|p| p.id == project_id && !p.locked)?;
        let item = p.items.iter().find(|i| i.id == item_id)?.clone();
        Some(Row { state: p.state(&item.state_id).cloned().unwrap_or_default(), item })
    }

    /// Whether an item's pane lists the posts linked to it: never for a
    /// private project (posts never link to one) or the Buffer board.
    pub fn shows_posts(&self, project_id: &str) -> bool {
        self.projects.iter().any(|p| p.id == project_id && !p.private && p.source != "buffer")
    }
}

/// An item finished in the last week that no post links to yet
/// (`ShipLogService.ReadyToWrite`, Attention's "Ready to write about").
/// Lockable projects never appear, unlocked or not: the plugin leaves them out.
#[derive(Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ReadyItem {
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    pub key: String,
    pub name: String,
    pub done_at: String,
}

/// Attention lists this many; the rest are counted.
pub const READY_SHOWN: usize = 8;

/// A post linked to an item, with where it is.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedPost {
    pub id: String,
    pub title: String,
    pub status: &'static str,
    pub color: u32,
}

const STEP_LABELS: [&str; 4] = ["Local draft", "Draft on Dev.to", "Published", "Promoted"];
const STEP_COLORS: [u32; 4] = [0xa1a1aa, 0x60a5fa, 0x4ade80, 0xc4b5fd];

/// The local posts in a `PostService.List` reply that link to an item, as
/// the Wails app's LinkedPosts lists them.
pub fn linked_posts(list: &serde_json::Value, item_id: &str) -> Vec<LinkedPost> {
    use serde_json::Value;
    let rows = list.get("posts").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .filter(|r| r["local"].as_bool() == Some(true))
        .filter(|r| r["planeItems"].as_array().is_some_and(|l| l.iter().any(|l| l["itemId"].as_str() == Some(item_id))))
        .map(|r| {
            let title = r["title"].as_str().unwrap_or("").trim();
            let (status, color) = if r["gone"].as_bool() == Some(true) {
                ("Gone from Dev.to", 0xf87171)
            } else {
                let promotions = r["promotions"].as_u64().unwrap_or(0) as usize;
                let n = crate::posts_view::step(r["devtoId"].as_i64().unwrap_or(0) != 0, r["published"].as_bool() == Some(true), promotions);
                (STEP_LABELS[n], STEP_COLORS[n])
            };
            LinkedPost {
                id: r["id"].as_str().unwrap_or("").to_string(),
                title: if title.is_empty() { "Untitled post".into() } else { title.to_string() },
                status,
                color,
            }
        })
        .collect()
}

fn hex(s: &str) -> Option<u32> {
    let h = s.trim_start_matches('#');
    (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten()
}


#[cfg(test)]
mod tests {
    use super::*;

    fn st(id: &str, name: &str, group: &str) -> State {
        State { id: id.into(), name: name.into(), group: group.into(), ..Default::default() }
    }
    fn it(state: &str) -> Item {
        Item { state_id: state.into(), ..Default::default() }
    }

    #[test]
    fn counts_open_and_attention() {
        let mut debate_agent = it("deb");
        debate_agent.last_comment_by_agent = true;
        debate_agent.comment_count = 2;
        let mut debate_mine = it("deb");
        debate_mine.comment_count = 2;
        let mut late = it("todo");
        late.target_date = "2026-12-01".into();
        let mut late_done = it("done");
        late_done.target_date = "2026-12-01".into();
        let mut due_today = it("todo");
        due_today.target_date = "2026-12-12T00:00:00Z".into();
        let p = Project {
            states: vec![
                st("todo", "Todo", "unstarted"),
                st("rev", "Needs Review", "started"),
                st("deb", "In Debate", "started"),
                st("blk", "Blocked", "started"),
                st("done", "Done", "completed"),
            ],
            items: vec![
                it("rev"),     // attention
                debate_agent,  // attention: the agent replied
                debate_mine,   // waiting on the agent
                it("deb"),     // thread unknown: attention
                it("blk"),     // attention
                late,          // overdue
                late_done,     // done, not overdue
                due_today,     // due today, not overdue
                it("done"),
            ],
            ..Default::default()
        };
        assert_eq!(attention_count(std::slice::from_ref(&p), "2026-12-12"), 5);
        assert_eq!(p.open_count(), 7);
    }

    #[test]
    fn glyph_and_colours_match_the_webview() {
        let p = Project { identifier: "RELAY".into(), name: "relay".into(), ..Default::default() };
        let g = p.glyph();
        assert_eq!(g.letter, "R");
        // autoColor("RELAY") in frontend/src/lib/plane.ts.
        assert_eq!(auto_color("RELAY"), "teal");
        assert_eq!((g.bg, g.fg), palette("teal").unwrap());
        let picked = Project { color: "rose".into(), identifier: "X".into(), name: "x".into(), ..Default::default() };
        assert_eq!(picked.glyph().bg, 0x3b1220);
        assert_eq!(st("", "Needs Review", "").color(), 0xec4899);
        assert_eq!(State { name: "Odd".into(), color: "#123456".into(), ..Default::default() }.color(), 0x123456);
    }

    #[test]
    fn capture_state_prefers_idea_then_backlog() {
        let mut p = Project {
            states: vec![st("t", "Todo", "unstarted"), st("b", "Backlog", "backlog"), st("i", "Idea", "backlog")],
            ..Default::default()
        };
        assert_eq!(p.capture_state().unwrap().id, "i");
        p.states.pop();
        assert_eq!(p.capture_state().unwrap().id, "b");
        p.states.pop();
        p.states[0].default = true;
        assert_eq!(p.capture_state().unwrap().id, "t");
    }

    #[test]
    fn synced_ago_reads_go_times() {
        let now: jiff::Timestamp = "2026-12-12T12:00:00Z".parse().unwrap();
        assert_eq!(synced_ago("0001-01-01T00:00:00Z", now), "");
        assert_eq!(synced_ago("2026-12-12T11:59:30Z", now), "just now");
        assert_eq!(synced_ago("2026-12-12T17:35:00+05:45", now), "10m ago");
        assert_eq!(synced_ago("2026-12-12T09:00:00.123456Z", now), "3h ago");
    }

    #[test]
    fn rows_for_ready_items_and_where_posts_show() {
        let it = |id: &str| Item { id: id.into(), state_id: "d".into(), ..Default::default() };
        let snap = Snapshot {
            projects: vec![
                Project { id: "p1".into(), states: vec![st("d", "Done", "completed")], items: vec![it("a")], ..Default::default() },
                Project { id: "p2".into(), private: true, locked: true, items: vec![it("b")], ..Default::default() },
                Project { id: "buffer-plan".into(), source: "buffer".into(), items: vec![it("c")], ..Default::default() },
            ],
            ..Default::default()
        };
        let r = snap.row_for("p1", "a").unwrap();
        assert_eq!((r.item.id.as_str(), r.state.name.as_str()), ("a", "Done"));
        assert!(snap.row_for("p2", "b").is_none(), "locked");
        assert!(snap.row_for("p1", "zz").is_none());
        assert!(snap.shows_posts("p1"));
        assert!(!snap.shows_posts("p2") && !snap.shows_posts("buffer-plan") && !snap.shows_posts("nope"));
        let ready: Vec<ReadyItem> = serde_json::from_value(serde_json::json!([
            {"id": "a", "projectId": "p1", "projectName": "Web", "key": "WEB-1", "name": "Ship it", "doneAt": "2026-12-10T09:00:00Z"}
        ]))
        .unwrap();
        assert_eq!((ready[0].project_id.as_str(), ready[0].done_at.as_str()), ("p1", "2026-12-10T09:00:00Z"));
    }

    #[test]
    fn linked_posts_say_where_each_post_is() {
        let list = serde_json::json!({"posts": [
            {"id": "1", "title": "Local", "local": true, "devtoId": 0, "planeItems": [{"projectId": "p", "itemId": "i"}]},
            {"id": "2", "title": " ", "local": true, "devtoId": 5, "planeItems": [{"itemId": "i"}]},
            {"id": "3", "title": "Live", "local": true, "devtoId": 6, "published": true, "promotions": 2, "planeItems": [{"itemId": "i"}]},
            {"id": "4", "title": "Gone", "local": true, "devtoId": 7, "gone": true, "planeItems": [{"itemId": "i"}]},
            {"id": "5", "title": "Other", "local": true, "planeItems": [{"itemId": "j"}]},
            {"id": "devto-8", "title": "Remote", "local": false, "planeItems": [{"itemId": "i"}]}
        ]});
        let got: Vec<(String, String, &str, u32)> =
            linked_posts(&list, "i").into_iter().map(|p| (p.id, p.title, p.status, p.color)).collect();
        assert_eq!(
            got,
            [
                ("1".into(), "Local".into(), "Local draft", 0xa1a1aa),
                ("2".into(), "Untitled post".into(), "Draft on Dev.to", 0x60a5fa),
                ("3".into(), "Live".into(), "Promoted", 0xc4b5fd),
                ("4".into(), "Gone".into(), "Gone from Dev.to", 0xf87171),
            ]
        );
        assert!(linked_posts(&serde_json::json!({}), "i").is_empty());
    }
}
