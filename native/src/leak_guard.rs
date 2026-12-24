//! The Leak check plugin's guard on what leaves Relay: before a Dev.to
//! send, a publish or a Buffer promotion, the text is scanned
//! (LeakCheckService.Scan, relay.leakcheck), and Relay adds its own check
//! for mentions of lockable Plane projects (their keys, like TEACH-12, and
//! their names). Findings show in a dialog: go back, or send anyway. With
//! the plugin off nothing changes. Never log the text or the findings.

use gpui::{ClickEvent, Context, SharedString, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::plane::Project;
use crate::posts_view::{Dialog, button, str_of};
use crate::theme as t;
use crate::{Relay, plugins};

const PLUGIN: &str = "relay.leakcheck";

/// What was about to happen when the check stepped in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    Send { overwrite: bool },
    Publish,
    Promote,
}

impl Pending {
    fn verb(self) -> &'static str {
        match self {
            Pending::Send { .. } => "Send anyway",
            Pending::Publish => "Publish anyway",
            Pending::Promote => "Promote anyway",
        }
    }
}

pub struct LeakReview {
    pub findings: Vec<Value>,
    pub then: Pending,
}

/// The 1-based line of byte `at` in `text`.
fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

/// Mentions of lockable projects: their item keys (KEY-123) and names.
pub fn private_mentions(text: &str, projects: &[Project]) -> Vec<Value> {
    let mut out = vec![];
    let lower = text.to_lowercase();
    for p in projects.iter().filter(|p| p.private && p.source != "buffer") {
        let ident = p.identifier.trim();
        let mut hit = None;
        if !ident.is_empty()
            && let Ok(re) = regex::Regex::new(&format!(r"\b{}-\d+\b", regex::escape(ident)))
            && let Some(m) = re.find(text)
        {
            hit = Some((line_of(text, m.start()), m.as_str().to_string()));
        }
        let name = p.name.trim().to_lowercase();
        if hit.is_none() && name.chars().count() >= 4 {
            let mut from = 0;
            while let Some(i) = lower[from..].find(&name) {
                let at = from + i;
                let before = lower[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
                let after = lower[at + name.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
                if before && after {
                    // `at` indexes `lower`: lowercasing can change byte lengths.
                    hit = Some((line_of(&lower, at), p.name.clone()));
                    break;
                }
                from = at + name.len().max(1);
            }
        }
        if let Some((line, found)) = hit {
            out.push(json!({
                "kind": "private-project", "label": format!("Names a private Plane project ({})", p.name),
                "line": line, "excerpt": found,
            }));
        }
    }
    out
}

impl Relay {
    /// The text an action sends.
    fn leak_text(&self, then: Pending, cx: &Context<Self>) -> String {
        match then {
            Pending::Send { .. } | Pending::Publish => self
                .posts
                .as_ref()
                .and_then(|v| Some((v, v.open.as_ref()?)))
                .map(|(v, o)| format!("{}\n{}\n{}", o.title.read(cx).text(), v.description.read(cx).text(), o.body.read(cx).text()))
                .unwrap_or_default(),
            Pending::Promote => self.promote_texts(cx).join("\n\n"),
        }
    }

    /// Whether `then` may go ahead now. When the Leak check is on and this
    /// action hasn't been checked, it scans and returns false; the action
    /// runs again on its own when nothing is found.
    pub(crate) fn leak_cleared(&mut self, then: Pending, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(v) = self.posts.as_mut() else { return true };
        if v.leak_pass == Some(then) {
            v.leak_pass = None;
            return true;
        }
        if !plugins::enabled(PLUGIN) {
            return true;
        }
        let Some(core) = self.plane.core.clone() else { return true };
        if v.leak_scanning {
            return false;
        }
        v.leak_scanning = true;
        let text = self.leak_text(then, cx);
        let own = private_mentions(&text, &self.plane.snapshot.projects);
        cx.notify();
        let call = core.call("LeakCheckService.Scan", vec![json!(text)]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let Some(v) = this.posts.as_mut() else { return };
                    v.leak_scanning = false;
                    let mut findings = own;
                    match res {
                        Ok(l) => findings.extend(l.as_array().cloned().unwrap_or_default()),
                        // The check couldn't run: say so, and let the user choose.
                        Err(e) => findings.push(json!({"kind": "unchecked", "label": "The leak check couldn't run", "line": 0, "excerpt": format!("{e:#}")})),
                    }
                    if findings.is_empty() {
                        v.leak_pass = Some(then);
                        this.leak_go(then, window, cx);
                    } else {
                        findings.sort_by_key(|f| f["line"].as_u64().unwrap_or(0));
                        v.leaks = Some(LeakReview { findings, then });
                        v.dialog = Some(Dialog::Leaks);
                        this.focus.focus(window, cx);
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
        false
    }

    fn leak_go(&mut self, then: Pending, window: &mut Window, cx: &mut Context<Self>) {
        match then {
            Pending::Send { overwrite } => self.send_post(overwrite, window, cx),
            Pending::Publish => self.publish_post(window, cx),
            Pending::Promote => {
                if let Some(v) = self.posts.as_mut() {
                    v.dialog = Some(Dialog::Promote);
                }
                self.promote_send(window, cx)
            }
        }
    }

    fn leak_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        let then = v.leaks.take().map(|l| l.then);
        if then == Some(Pending::Promote) {
            v.dialog = Some(Dialog::Promote);
            cx.notify();
        } else {
            self.close_post_dialog(window, cx);
        }
    }

    fn leak_anyway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        let Some(then) = v.leaks.take().map(|l| l.then) else { return };
        v.dialog = None;
        v.leak_pass = Some(then);
        self.leak_go(then, window, cx);
    }

    pub(crate) fn leak_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let r = self.posts.as_ref()?.leaks.as_ref()?;
        let rows = r.findings.iter().take(20).enumerate().map(|(i, f)| {
            div()
                .id(SharedString::from(format!("leak-{i}")))
                .flex()
                .gap(px(10.))
                .text_size(px(13.))
                .child(div().w(px(56.)).flex_none().text_color(rgb(t::TEXT_DIM)).child(match f["line"].as_u64().unwrap_or(0) {
                    0 => String::new(),
                    n => format!("line {n}"),
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_color(rgb(t::TEXT)).child(str_of(f, "label").to_string()))
                        .child(div().font_family(crate::ui::editor::FONT_FAMILY).text_size(px(12.)).text_color(rgb(t::WARN)).truncate().child(str_of(f, "excerpt").to_string())),
                )
        });
        let more = r.findings.len().saturating_sub(20);
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_color(rgb(t::TEXT_MUTED)).child("The leak check found things that may be private. Check them before this goes out."))
            .child(div().flex().flex_col().gap(px(8.)).children(rows))
            .when(more > 0, |d| d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(format!("…and {more} more."))))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("leak-anyway", r.then.verb(), false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.leak_anyway(window, cx))))
                    .child(button("leak-back", "Go back and fix", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.leak_back(window, cx)))),
            );
        Some(self.dialog_frame_w("Possible leaks", 520., body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(ident: &str, name: &str, private: bool) -> Project {
        Project { identifier: ident.into(), name: name.into(), private, ..Default::default() }
    }

    #[test]
    fn lowercasing_that_grows_text_does_not_panic() {
        // Each İ is 2 bytes, and 3 once lowercased.
        let ps = [project("TEACH", "Teaching", true)];
        let f = private_mentions(&format!("{}\n teaching", "İ".repeat(20)), &ps);
        assert_eq!(f[0]["line"], 2);
    }

    #[test]
    fn private_projects_are_named() {
        let ps = [project("TEACH", "Teaching", true), project("RELAY", "Relay", false)];
        let f = private_mentions("Fixed RELAY-3 and TEACH-12 today", &ps);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["excerpt"], "TEACH-12");
        let f = private_mentions("intro\nmy teaching notes", &ps);
        assert_eq!((f[0]["line"].as_u64(), f[0]["excerpt"].as_str()), (Some(2), Some("Teaching")));
        // Part of another word doesn't count; public projects never do.
        assert!(private_mentions("reteachings and TEACHX-1", &ps).is_empty());
        assert!(private_mentions("Relay RELAY-1", &ps).is_empty());
    }
}
