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
const TAGS: &str = "Tags";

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

/// One part of what goes out, scanned by itself so that a finding's line is
/// a line of that field.
#[derive(Debug, PartialEq)]
struct Field {
    name: String,
    text: String,
    /// Whether it can run over lines; if not, findings show no line number.
    lines: bool,
}

impl Field {
    fn new(name: impl Into<String>, text: impl Into<String>, lines: bool) -> Self {
        Field { name: name.into(), text: text.into(), lines }
    }
}

/// Every field of the edited post that a send gives Dev.to (the devto
/// plugin's `payload`; the AI disclosure is one of three fixed values). The
/// body comes last, so its findings don't push the others off the dialog.
fn post_fields(post: &Value) -> Vec<Field> {
    let tags: Vec<&str> = post["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut fields = vec![
        Field::new("Title", str_of(post, "title"), false),
        Field::new("Description", str_of(post, "description"), true),
        Field::new("Series", str_of(post, "series"), false),
        Field::new("Canonical URL", str_of(post, "canonicalUrl"), false),
        Field::new(TAGS, tags.join(", "), false),
        Field::new("Body", str_of(post, "body"), true),
    ];
    fields.retain(|f| !f.text.is_empty());
    fields
}

/// A promotion and its follow-ups.
fn promote_fields(texts: Vec<String>) -> Vec<Field> {
    texts
        .into_iter()
        .enumerate()
        .map(|(i, text)| match i {
            0 => Field::new("Post", text, true),
            n => Field::new(format!("Follow-up {n}"), text, true),
        })
        .filter(|f| !f.text.is_empty())
        .collect()
}

/// What was found in one field: Relay's own mentions and the plugin's
/// findings, each marked with the field, in line order.
fn field_findings(field: &Field, projects: &[Project], scanned: Vec<Value>) -> Vec<Value> {
    let mut found = private_mentions(&field.text, projects);
    if field.name == TAGS {
        found.extend(tag_mentions(&field.text, projects));
    }
    found.extend(scanned);
    for f in &mut found {
        f["field"] = json!(field.name);
        if !field.lines {
            f["line"] = json!(0);
        }
    }
    found.sort_by_key(|f| f["line"].as_u64().unwrap_or(0));
    found
}

/// Where a finding is, for the dialog.
fn place(finding: &Value) -> String {
    let field = str_of(finding, "field");
    match finding["line"].as_u64().unwrap_or(0) {
        0 => field.to_string(),
        n => format!("{field} line {n}"),
    }
}

/// Tags are only letters and digits, so "Acme Corp" is named by the tag
/// "acmecorp", which [`private_mentions`] can't see.
fn tag_mentions(tags: &str, projects: &[Project]) -> Vec<Value> {
    let tags: Vec<&str> = tags.split(',').map(str::trim).collect();
    projects
        .iter()
        .filter(|p| p.private && p.source != "buffer")
        .filter_map(|p| {
            let name = p.name.trim().to_lowercase();
            let squashed: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
            // A name that is its own tag is already found as a mention.
            if squashed == name || squashed.len() < 4 {
                return None;
            }
            let tag = tags.iter().find(|t| t.eq_ignore_ascii_case(&squashed))?;
            Some(mention(p, 1, tag))
        })
        .collect()
}

fn mention(p: &Project, line: usize, found: &str) -> Value {
    json!({
        "kind": "private-project", "label": format!("Names a private Plane project ({})", p.name),
        "line": line, "excerpt": found,
    })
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
            out.push(mention(p, line, &found));
        }
    }
    out
}

impl Relay {
    /// What an action sends, field by field.
    fn leak_fields(&self, then: Pending, cx: &Context<Self>) -> Vec<Field> {
        match then {
            // The post as it's about to be saved and sent, not the Details
            // dialog's editors, which may hold another post's text.
            Pending::Send { .. } | Pending::Publish => self.edited_post(cx).map(|p| post_fields(&p)).unwrap_or_default(),
            Pending::Promote => promote_fields(self.promote_texts(cx)),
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
        let fields = self.leak_fields(then, cx);
        let projects = self.plane.snapshot.projects.clone();
        cx.notify();
        let calls: Vec<_> = fields.iter().map(|f| core.call("LeakCheckService.Scan", vec![json!(f.text)])).collect();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let mut findings = vec![];
            let mut failed = None;
            for (field, call) in fields.iter().zip(calls) {
                let scanned = match call.await {
                    Ok(l) => l.as_array().cloned().unwrap_or_default(),
                    Err(e) => {
                        failed.get_or_insert(e);
                        vec![]
                    }
                };
                findings.extend(field_findings(field, &projects, scanned));
            }
            // The check couldn't run: say so, and let the user choose.
            if let Some(e) = failed {
                findings.insert(0, json!({"kind": "unchecked", "label": "The leak check couldn't run", "line": 0, "excerpt": format!("{e:#}")}));
            }
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let Some(v) = this.posts.as_mut() else { return };
                    v.leak_scanning = false;
                    if findings.is_empty() {
                        v.leak_pass = Some(then);
                        this.leak_go(then, window, cx);
                    } else {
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
                .child(div().w(px(130.)).flex_none().text_color(rgb(t::TEXT_DIM)).child(place(f)))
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

    #[test]
    fn every_field_sent_to_devto_is_checked() {
        let ps = [project("TEACH", "Teaching", true)];
        for (key, value, name) in [
            ("title", json!("Teaching"), "Title"),
            ("description", json!("Teaching"), "Description"),
            ("series", json!("Teaching"), "Series"),
            ("canonicalUrl", json!("https://teaching.example.com/a"), "Canonical URL"),
            ("tags", json!(["rust", "teaching"]), "Tags"),
            ("body", json!("Teaching"), "Body"),
        ] {
            let mut post = json!({});
            post[key] = value;
            let fields = post_fields(&post);
            assert_eq!(fields.len(), 1, "{key}");
            let f = field_findings(&fields[0], &ps, vec![]);
            assert_eq!(f.len(), 1, "{key}");
            assert_eq!(f[0]["field"], name);
        }
    }

    #[test]
    fn lines_are_counted_within_the_field() {
        let ps = [project("TEACH", "Teaching", true)];
        let post = json!({"title": "T", "description": "D", "series": "Teaching", "body": "intro\nTEACH-12"});
        let found: Vec<String> = post_fields(&post)
            .iter()
            .flat_map(|field| {
                // As the plugin replies, with its line in the text it was given.
                let scanned = if field.name == "Series" { vec![json!({"line": 1})] } else { vec![] };
                field_findings(field, &ps, scanned)
            })
            .map(|f| place(&f))
            .collect();
        assert_eq!(found, ["Series", "Series", "Body line 2"]);
        let fields = promote_fields(vec!["a".into(), "b\nTEACH-1".into()]);
        assert_eq!(place(&field_findings(&fields[1], &ps, vec![])[0]), "Follow-up 1 line 2");
    }

    #[test]
    fn tags_name_projects_without_spaces() {
        let ps = [project("AC", "Acme Corp", true), project("PUB", "Open Source", false)];
        let fields = post_fields(&json!({"tags": ["opensource", "acmecorp"]}));
        let f = field_findings(&fields[0], &ps, vec![]);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["excerpt"], "acmecorp");
        assert!(tag_mentions("acmecorps, acme", &ps).is_empty());
    }
}
