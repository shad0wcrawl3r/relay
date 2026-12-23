//! A plugin's settings page (`contributes.settings_page`): Relay calls the
//! plugin's `Relay.SettingsPage` with its settings and draws the blocks it
//! returns. Blocks are data, not code: text, the plugin's own setting
//! fields, and buttons that call the plugin's own methods. Relay checks a
//! page (`check`) before drawing it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::manifest::Manifest;

/// The method Relay calls for the page, with the settings map.
pub const METHOD: &str = "Relay.SettingsPage";
const MAX_BLOCKS: usize = 300;
const MAX_DEPTH: usize = 4;
const MAX_TEXT: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Dim,
    Ok,
    Warn,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Heading { text: String },
    Text { text: String },
    /// A short status line.
    Note { text: String, #[serde(default)] tone: Tone },
    /// One of the plugin's own settings, by key, drawn like the generic form.
    Field { key: String },
    /// Calls one of the plugin's own methods (`Service.Method`); a string
    /// reply shows as a notice. The page is asked for again afterwards.
    Button { label: String, call: String, #[serde(default)] primary: bool },
    /// Monospace text: examples, previews.
    Code { text: String },
    Card { children: Vec<Block> },
    Row { children: Vec<Block> },
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub blocks: Vec<Block>,
}

/// Parses and checks a page against the plugin's manifest: fields must be
/// its settings, buttons its own services, and it must stay small.
pub fn check(m: &Manifest, v: &Value) -> Result<Page, String> {
    let page: Page = serde_json::from_value(v.clone()).map_err(|e| format!("settings page: {e}"))?;
    let mut count = 0;
    fn walk(m: &Manifest, blocks: &[Block], depth: usize, count: &mut usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("settings page: nested too deep".into());
        }
        for b in blocks {
            *count += 1;
            if *count > MAX_BLOCKS {
                return Err("settings page: too many blocks".into());
            }
            match b {
                Block::Heading { text } | Block::Text { text } | Block::Note { text, .. } | Block::Code { text } if text.len() > MAX_TEXT => {
                    return Err("settings page: a text is too long".into());
                }
                Block::Field { key } if !m.contributes.settings.iter().any(|s| &s.key == key) => {
                    return Err(format!("settings page: {key:?} isn't one of its settings"));
                }
                Block::Button { call, .. } => {
                    let service = call.split_once('.').map(|(s, _)| s).unwrap_or("");
                    if !m.services.iter().any(|s| s == service) {
                        return Err(format!("settings page: {call:?} isn't one of its own methods"));
                    }
                }
                Block::Card { children } | Block::Row { children } => walk(m, children, depth + 1, count)?,
                _ => {}
            }
        }
        Ok(())
    }
    walk(m, &page.blocks, 0, &mut count)?;
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Manifest {
        Manifest::parse(
            r#"{"id":"x.p","name":"P","publisher":"X","version":"0.1.0","min_relay":"0.0.0","exec":"x","services":["PService"],
               "contributes":{"settings_page":{"title":"P"},"settings":[{"key":"url","title":"URL","kind":"secret"}]}}"#,
        )
        .unwrap()
    }

    #[test]
    fn pages_are_checked() {
        let m = manifest();
        let ok = json!({"blocks": [
            {"type": "heading", "text": "Hooks"},
            {"type": "card", "children": [{"type": "field", "key": "url"}, {"type": "note", "text": "ok", "tone": "ok"}]},
            {"type": "button", "label": "Test", "call": "PService.Test", "primary": true}
        ]});
        assert_eq!(check(&m, &ok).unwrap().blocks.len(), 3);
        assert!(check(&m, &json!({"blocks": [{"type": "field", "key": "other"}]})).unwrap_err().contains("isn't one of its settings"));
        assert!(check(&m, &json!({"blocks": [{"type": "button", "label": "x", "call": "Relay.Quit"}]})).unwrap_err().contains("own methods"));
        assert!(check(&m, &json!({"blocks": [{"type": "script", "src": "x"}]})).is_err());
        let deep = (0..6).fold(json!({"type": "text", "text": "x"}), |b, _| json!({"type": "card", "children": [b]}));
        assert!(check(&m, &json!({"blocks": [deep]})).unwrap_err().contains("deep"));
    }

    #[test]
    fn titles_are_checked() {
        let bad = r#"{"id":"x.p","name":"P","publisher":"X","version":"0.1.0","min_relay":"0.0.0","exec":"x","contributes":{"settings_page":{"title":""}}}"#;
        assert!(Manifest::parse(bad).unwrap().validate(false, "0.1.4").unwrap_err().contains("1-24"));
        manifest().validate(false, "0.1.4").unwrap();
    }
}
