//! The Plane data the spike shows, as relay-core sends it (internal/plane).
//! Only the fields the spike uses; the rest are ignored.

use serde::Deserialize;

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Snapshot {
    pub connected: bool,
    pub cached: bool,
    pub syncing: bool,
    pub error: String,
    pub projects: Vec<Project>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub identifier: String,
    pub name: String,
    pub locked: bool,
    pub states: Vec<State>,
    pub items: Vec<Item>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub project_id: String,
    pub key: String,
    pub name: String,
    pub state_id: String,
    pub updated_at: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct Detail {
    pub description_html: String,
}

impl Snapshot {
    /// Every item, most recently updated first, with its project and state.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .projects
            .iter()
            .filter(|p| !p.locked)
            .flat_map(|p| {
                p.items.iter().map(move |i| Row {
                    item: i.clone(),
                    state: p.states.iter().find(|s| s.id == i.state_id).cloned().unwrap_or_default(),
                })
            })
            .collect();
        rows.sort_by(|a, b| b.item.updated_at.cmp(&a.item.updated_at));
        rows
    }
}

#[derive(Clone)]
pub struct Row {
    pub item: Item,
    pub state: State,
}

/// "#a1b2c3" → 0xa1b2c3; grey when it isn't a colour.
pub fn color(hex: &str) -> u32 {
    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0x71717a)
}
