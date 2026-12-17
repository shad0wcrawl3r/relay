//! What PlaneService sends the UI, with internal/plane's JSON (plane.go).

use serde::{Deserialize, Serialize};

/// Go's zero time, which the UI reads as "never synced".
pub const ZERO_TIME: &str = "0001-01-01T00:00:00Z";

fn zero_time() -> String {
    ZERO_TIME.to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Snapshot {
    pub connected: bool,
    pub workspace: String,
    pub app_url: String,
    pub me: Member,
    pub projects: Vec<Project>,
    /// RFC 3339; ZERO_TIME before the first sync.
    pub synced_at: String,
    pub error: String,
    /// Set while showing the display cache, before the first live sync of
    /// this run. Writes are refused then.
    pub cached: bool,
    /// Sent ahead of a sync that's still running (right after connecting).
    pub syncing: bool,
    /// The project ID quick capture starts in; set by arrange.
    pub capture_project: String,
    /// The Buffer planning board is on; its last load error.
    pub buffer_plan: bool,
    pub buffer_plan_error: String,
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            connected: false,
            workspace: String::new(),
            app_url: String::new(),
            me: Member::default(),
            projects: Vec::new(),
            synced_at: zero_time(),
            error: String::new(),
            cached: false,
            syncing: false,
            capture_project: String::new(),
            buffer_plan: false,
            buffer_plan_error: String::new(),
        }
    }
}

impl Snapshot {
    pub fn synced(&self) -> bool {
        !self.synced_at.is_empty() && self.synced_at != ZERO_TIME
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub name: String,
    pub is_bot: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub identifier: String,
    /// Lockable; locked right now (then items and the rest are empty).
    pub private: bool,
    pub locked: bool,
    /// A palette name from Settings, or empty for automatic.
    pub color: String,
    /// "buffer" for the Buffer planning board; empty for Plane.
    pub source: String,
    /// Items held back because their module is locked.
    pub hidden_items: usize,
    pub states: Vec<State>,
    pub labels: Vec<Label>,
    pub modules: Vec<Module>,
    pub cycles: Vec<Cycle>,
    pub items: Vec<Item>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub id: String,
    pub name: String,
    pub color: String,
    pub group: String,
    pub default: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Label {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Module {
    pub id: String,
    pub name: String,
    pub status: String,
    pub private: bool,
    pub locked: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Cycle {
    pub id: String,
    pub name: String,
    pub start_date: String,
    pub end_date: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub project_id: String,
    pub key: String,
    pub name: String,
    pub state_id: String,
    pub priority: String,
    pub label_ids: Vec<String>,
    pub module_ids: Vec<String>,
    pub cycle_ids: Vec<String>,
    pub target_date: String,
    pub created_at: String,
    pub updated_at: String,
    /// When Plane last moved the item to a completed state.
    pub completed_at: String,
    pub created_by: String,
    /// Carries the agent label, or the agent commented on it.
    pub agent: bool,
    /// Thread fields are filled only for THREAD_STATES; -1 when unknown.
    pub comment_count: i64,
    pub last_comment_at: String,
    pub last_comment_by_agent: bool,
}

impl Default for Item {
    fn default() -> Self {
        Item {
            id: String::new(),
            project_id: String::new(),
            key: String::new(),
            name: String::new(),
            state_id: String::new(),
            priority: String::new(),
            label_ids: Vec::new(),
            module_ids: Vec::new(),
            cycle_ids: Vec::new(),
            target_date: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
            completed_at: String::new(),
            created_by: String::new(),
            agent: false,
            comment_count: -1,
            last_comment_at: String::new(),
            last_comment_by_agent: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ItemDetail {
    #[serde(flatten)]
    pub item: Item,
    pub description_html: String,
    pub comments: Vec<Comment>,
    pub activity: Vec<Activity>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Comment {
    pub id: String,
    pub html: String,
    pub created_at: String,
    pub author: Member,
    pub agent: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Activity {
    pub id: String,
    pub actor: Member,
    pub verb: String,
    pub field: String,
    pub old_value: String,
    pub new_value: String,
    pub created_at: String,
}

/// A partial update; None fields are left alone.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ItemPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_ids: Option<Vec<String>>,
    /// Some("") clears the date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_date: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct NewItem {
    pub project_id: String,
    pub name: String,
    pub state_id: String,
    pub priority: String,
    pub description_html: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_matches_go() {
        let s = Snapshot::default();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["syncedAt"], ZERO_TIME);
        assert_eq!(v["projects"], json!([]));
        assert_eq!(v["appUrl"], "");
        assert!(!s.synced());
        let it: Item = serde_json::from_value(json!({"id": "a", "projectId": "p"})).unwrap();
        assert_eq!(it.comment_count, -1);
        let d = ItemDetail { item: it, description_html: "<p>x</p>".into(), ..Default::default() };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["id"], "a");
        assert_eq!(v["descriptionHtml"], "<p>x</p>");
        let p: ItemPatch = serde_json::from_value(json!({"stateId": "s", "targetDate": ""})).unwrap();
        assert_eq!(p.state_id.as_deref(), Some("s"));
        assert_eq!(p.target_date.as_deref(), Some(""));
        assert_eq!(p.name, None);
        let s: Snapshot = serde_json::from_value(json!({"connected": true, "projects": []})).unwrap();
        assert!(s.connected);
    }
}
