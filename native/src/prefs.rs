//! What the app remembers between launches (the view, the sidebar rail),
//! kept by relay-core's PrefsService: vault-encrypted, IDs only. Go refuses
//! to store a private project's board, as lib/prefs.ts keeps those for the
//! session only.

use serde::{Deserialize, Serialize};

use crate::Route;

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub route: String,
    pub project_id: String,
    pub rail: bool,
}

impl Prefs {
    pub fn new(route: &Route, rail: bool) -> Self {
        let (name, project) = match route {
            Route::Attention => ("attention", ""),
            Route::Project(id) => ("project", id.as_str()),
            Route::Posts => ("editor", ""),
            Route::Buffer => ("buffer", ""),
            Route::Timeline => ("timeline", ""),
            Route::Terminal => ("terminal", ""),
            Route::Settings => ("settings", ""),
        };
        Self { route: name.into(), project_id: project.into(), rail }
    }

    pub fn route(&self) -> Option<Route> {
        Some(match self.route.as_str() {
            "attention" => Route::Attention,
            "project" if !self.project_id.is_empty() => Route::Project(self.project_id.clone()),
            "editor" => Route::Posts,
            "buffer" => Route::Buffer,
            "timeline" => Route::Timeline,
            "terminal" => Route::Terminal,
            "settings" => Route::Settings,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_round_trip_with_go_names() {
        for r in [
            Route::Attention,
            Route::Project("p1".into()),
            Route::Posts,
            Route::Buffer,
            Route::Timeline,
            Route::Terminal,
            Route::Settings,
        ] {
            assert_eq!(Prefs::new(&r, false).route(), Some(r));
        }
        let json = serde_json::to_value(Prefs::new(&Route::Project("p1".into()), true)).unwrap();
        assert_eq!(json, serde_json::json!({"route": "project", "projectId": "p1", "rail": true}));
        assert_eq!(Prefs { route: "project".into(), ..Default::default() }.route(), None);
    }
}
