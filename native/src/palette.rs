//! ⌘K, "Quick capture and go to", as frontend/src/components/Capture.tsx:
//! typed text can become a Plane item in the capture project (Tab picks
//! another), and the views and commands are listed below it, filtered by the
//! text. Buffer ideas come with the Buffer view (step 6).

use gpui::{ClickEvent, Context, Entity, Focusable, Subscription, Window, div, prelude::*, px, rgb, rgba};

use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};
use crate::{Relay, Route, plane, plugins};
use relay_plugin::manifest::Command;

pub struct Palette {
    pub input: Entity<TextInput>,
    pub active: usize,
    /// The project a new item goes to.
    pub target: Option<String>,
    pub busy: bool,
    _sub: Subscription,
}

#[derive(Clone)]
pub enum Action {
    Create { project: String, state: Option<String> },
    Go(Route),
    Sync,
    /// Sets the shown terminal session's folder.
    SessionDir(String),
    /// Picks the session's folder in a dialog.
    PickSessionDir,
    NewSession,
    NewTab,
    /// Calls a method of an installed plugin.
    PluginCall { plugin: String, method: String },
    /// Opens the setup guide.
    Guide,
}

/// The terminal's session in the palette: its folder, and the focused
/// pane's, when there is a session.
pub struct TermCtx<'a> {
    pub session_cwd: &'a str,
    pub pane_cwd: Option<&'a str>,
    pub home: &'a str,
}

/// A typed path, with ~ expanded, when it looks like one.
fn typed_path(text: &str, home: &str) -> Option<String> {
    let t = text.trim();
    match t.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => Some(format!("{home}{rest}")),
        _ if t.starts_with('/') => Some(t.to_string()),
        _ => None,
    }
}

/// The terminal's choices: a typed folder first, then the session commands
/// that match.
pub fn terminal_choices(text: &str, term: Option<&TermCtx>, is_dir: impl Fn(&str) -> bool) -> (Vec<Choice>, Vec<Choice>) {
    let q = text.trim().to_lowercase();
    let mut first = vec![];
    let mut rest = vec![
        Choice { label: "New terminal session".into(), hint: String::new(), keys: "⌘ N", action: Action::NewSession },
        Choice { label: "New terminal tab".into(), hint: String::new(), keys: "⌘ T", action: Action::NewTab },
    ];
    if let Some(term) = term {
        let tilde = |p: &str| match p.strip_prefix(term.home) {
            Some(r) if r.is_empty() || r.starts_with('/') => format!("~{r}"),
            _ => p.to_string(),
        };
        let path = typed_path(text, term.home).map(|p| match p.trim_end_matches('/') {
            "" => "/".to_string(),
            p => p.to_string(),
        });
        if let Some(path) = path.filter(|p| is_dir(p)) {
            first.push(Choice {
                label: format!("Start new tabs in {}", tilde(&path)),
                hint: "session folder".into(),
                keys: "↵",
                action: Action::SessionDir(path),
            });
        }
        if let Some(pane) = term.pane_cwd.filter(|p| !p.is_empty() && *p != term.session_cwd) {
            rest.push(Choice {
                label: "Start new tabs in this pane's folder".into(),
                hint: tilde(pane),
                keys: "",
                action: Action::SessionDir(pane.to_string()),
            });
        }
        rest.push(Choice { label: "Choose the session's folder…".into(), hint: tilde(term.session_cwd), keys: "", action: Action::PickSessionDir });
    }
    // Matched on the words people use for it too.
    let words = |c: &Choice| format!("{} terminal session folder directory cwd", c.label.to_lowercase());
    rest.retain(|c| q.is_empty() || words(c).contains(&q));
    (first, rest)
}

#[derive(Clone)]
pub struct Choice {
    pub label: String,
    pub hint: String,
    pub keys: &'static str,
    pub action: Action,
}

/// What the palette offers for `text`. Pure, so it's tested without a window.
pub fn choices(snap: &plane::Snapshot, text: &str, target: Option<&str>) -> Vec<Choice> {
    let q = text.trim().to_lowercase();
    let plane_on = snap.boards_on();
    let mut out = vec![];
    if let Some(p) = target.and_then(|id| snap.projects.iter().find(|p| p.id == id)).filter(|_| !q.is_empty()) {
        let state = p.capture_state();
        out.push(Choice {
            label: format!("Create {}", if p.has_ideas() { "idea" } else { "item" }),
            hint: format!("in {} → {}", p.name, state.map(|s| s.name.as_str()).unwrap_or("default")),
            keys: "↵",
            action: Action::Create { project: p.id.clone(), state: state.map(|s| s.id.clone()) },
        });
    }
    const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    // The built-in plugins' commands, in load order.
    let commands = || plugins::commands().into_iter();
    let keys = |c: &'static Command| c.keys.as_deref().unwrap_or("");
    let mut nav = vec![];
    if plane_on {
        if let Some(c) = commands().find(|c| c.view.as_deref() == Some("attention")) {
            nav.push((c.title.clone(), keys(c), Action::Go(Route::Attention)));
        }
        for (i, p) in snap.projects.iter().take(9).enumerate() {
            nav.push((format!("{} board", p.name), DIGITS[i], Action::Go(Route::Project(p.id.clone()))));
        }
    }
    for c in commands() {
        let view = c.view.as_deref();
        if matches!(view, None | Some("attention") | Some("board")) {
            continue;
        }
        if let Some(route) = view.and_then(plugins::route_for_view) {
            nav.push((c.title.clone(), keys(c), Action::Go(route)));
        }
    }
    nav.push(("Settings".to_string(), "⌘ ,", Action::Go(Route::Settings)));
    nav.push(("Set up Relay".to_string(), "", Action::Guide));
    for (plugin, c) in plugins::installed_commands() {
        let method = c.call.clone().unwrap_or_default();
        nav.push((c.title.clone(), keys(c), Action::PluginCall { plugin: plugin.to_string(), method }));
    }
    if plane_on && let Some(c) = commands().find(|c| c.action.as_deref() == Some("sync")) {
        nav.push((c.title.clone(), keys(c), Action::Sync));
    }
    out.extend(
        nav.into_iter()
            .filter(|(label, _, _)| q.is_empty() || label.to_lowercase().contains(&q))
            .map(|(label, keys, action)| Choice { label, hint: String::new(), keys, action }),
    );
    out
}

impl Relay {
    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return;
        }
        let snap = &self.plane.snapshot;
        let has_projects = !snap.projects.is_empty();
        let input = cx.new(|cx| {
            TextInput::new(if has_projects { "Capture an idea or run a command" } else { "Go to…" }, cx)
        });
        // The project picked in Settings → Plane, unless it's locked right now.
        let target = snap
            .projects
            .iter()
            .find(|p| p.id == snap.capture_project && !p.locked)
            .or_else(|| snap.projects.iter().find(|p| !p.locked && p.source != "buffer"))
            .map(|p| p.id.clone());
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| this.palette_event(ev, window, cx));
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.palette = Some(Palette { input, active: 0, target, busy: false, _sub: sub });
        self.inbox_open = false;
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        let route = self.route.clone();
        self.go(route, window, cx); // refocuses the view
    }

    fn palette_choices(&self, cx: &Context<Self>) -> Vec<Choice> {
        let Some(p) = &self.palette else { return vec![] };
        let text = p.input.read(cx).text();
        let home = crate::workspace::home();
        let pane = self.term.focused().and_then(|id| self.term.info(&id).map(|s| s.cwd.clone()));
        let term = self.term.current().map(|g| TermCtx { session_cwd: &g.cwd, pane_cwd: pane.as_deref(), home: &home });
        let (first, rest) = terminal_choices(text, term.as_ref(), |p| std::path::Path::new(p).is_dir());
        let mut out = first;
        out.extend(choices(&self.plane.snapshot, text, p.target.as_deref()));
        out.extend(rest);
        out
    }

    fn palette_event(&mut self, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.palette_choices(cx).len();
        let projects: Vec<String> =
            self.plane.snapshot.projects.iter().filter(|p| !p.locked && p.source != "buffer").map(|p| p.id.clone()).collect();
        let Some(p) = self.palette.as_mut() else { return };
        match ev {
            InputEvent::Changed => p.active = 0,
            InputEvent::Up => p.active = p.active.saturating_sub(1),
            InputEvent::Down => p.active = (p.active + 1).min(n.saturating_sub(1)),
            InputEvent::Tab { back } => {
                if !projects.is_empty() {
                    let i = p.target.as_ref().and_then(|t| projects.iter().position(|id| id == t)).unwrap_or(0);
                    let len = projects.len();
                    p.target = Some(projects[if *back { (i + len - 1) % len } else { (i + 1) % len }].clone());
                }
            }
            InputEvent::Cancel => return self.close_palette(window, cx),
            InputEvent::Submit => {
                let active = p.active;
                if let Some(c) = self.palette_choices(cx).get(active).cloned() {
                    self.run_choice(c, window, cx);
                }
                return;
            }
        }
        cx.notify();
    }

    fn run_choice(&mut self, c: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match c.action {
            Action::Go(r) => {
                self.palette = None;
                self.go(r, window, cx);
            }
            Action::Sync => {
                self.close_palette(window, cx);
                self.sync_now(cx);
            }
            Action::Create { project, state } => self.create_item(project, state, window, cx),
            Action::SessionDir(dir) => {
                self.close_palette(window, cx);
                self.set_session_dir(dir, cx);
            }
            Action::NewSession => {
                self.close_palette(window, cx);
                self.new_group(window, cx);
            }
            Action::NewTab => {
                self.close_palette(window, cx);
                self.new_tab(window, cx);
            }
            Action::Guide => {
                self.close_palette(window, cx);
                self.open_guide(window, cx);
            }
            Action::PluginCall { plugin, method } => {
                self.close_palette(window, cx);
                self.call_plugin(&plugin, &method, cx);
            }
            Action::PickSessionDir => {
                self.close_palette(window, cx);
                let pick = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Start new tabs here".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = pick.await {
                        if let Some(dir) = paths.first() {
                            let dir = dir.to_string_lossy().into_owned();
                            this.update(cx, |this, cx| this.set_session_dir(dir, cx)).ok();
                        }
                    }
                })
                .detach();
            }
        }
    }

    fn create_item(&mut self, project: String, state: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else {
            self.toast("relay-core isn't running, so nothing can be created.", true, false, cx);
            return;
        };
        let Some(p) = self.palette.as_mut() else { return };
        if p.busy {
            return;
        }
        let name = p.input.read(cx).text().trim().to_string();
        p.busy = true;
        cx.notify();
        let call = core.get::<plane::Item>(
            "PlaneService.Create",
            vec![serde_json::json!({ "projectId": project, "name": name, "stateId": state.unwrap_or_default() })],
        );
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(window_handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    if let Some(p) = this.palette.as_mut() {
                        p.busy = false;
                    }
                    match res {
                        Ok(it) => {
                            this.close_palette(window, cx);
                            this.toast(format!("Created {}", it.key), false, false, cx);
                        }
                        // Not kept: it can name the project.
                        Err(e) => this.toast(format!("Couldn't create the item: {e:#}"), true, false, cx),
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn palette_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let p = self.palette.as_ref()?;
        let choices = self.palette_choices(cx);
        let target = p.target.as_ref().and_then(|id| self.plane.snapshot.projects.iter().find(|x| &x.id == id));
        let rows = choices.into_iter().enumerate().map(|(i, c)| {
            let active = i == p.active;
            let run = c.clone();
            div()
                .id(("choice", i))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(7.))
                .mx(px(6.))
                .rounded(px(t::R_BUTTON))
                .cursor_pointer()
                .when(active, |d| d.bg(rgb(t::NAV_ACTIVE)))
                .text_color(rgb(if active { t::TEXT_STRONG } else { t::TEXT }))
                .child(c.label)
                .when(!c.hint.is_empty(), |d| d.child(div().text_color(rgb(t::TEXT_DIM)).child(c.hint)))
                .child(div().flex_1())
                .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(c.keys))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.run_choice(run.clone(), window, cx)))
        });
        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .bg(rgba(0x00000080))
                .flex()
                .justify_center()
                .pt(px(110.))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_palette(window, cx)))
                .child(
                    div()
                        .id("palette")
                        .w(px(580.))
                        .max_h(px(460.))
                        .flex()
                        .flex_col()
                        .rounded(px(t::R_DIALOG))
                        .bg(rgb(t::POPOVER))
                        .border_1()
                        .border_color(rgb(t::BORDER_STRONG))
                        .overflow_hidden()
                        // Clicks inside don't close it.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().px(px(16.)).py(px(14.)).border_b_1().border_color(rgb(t::BORDER)).child(p.input.clone()))
                        .when_some(target, |d, tp| {
                            d.child(
                                div()
                                    .px(px(16.))
                                    .py(px(6.))
                                    .text_size(px(12.))
                                    .text_color(rgb(t::TEXT_DIM))
                                    .child(format!("Create in {} · Tab for another project", tp.name)),
                            )
                        })
                        .child(div().id("choices").flex().flex_col().py(px(6.)).overflow_y_scroll().children(rows))
                        .when(p.busy, |d| d.child(div().px(px(16.)).py(px(8.)).text_color(rgb(t::TEXT_DIM)).child("Creating…"))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> plane::Snapshot {
        plane::Snapshot {
            connected: true,
            projects: vec![
                plane::Project {
                    id: "p1".into(),
                    name: "Lab".into(),
                    states: vec![plane::State { id: "idea".into(), name: "Idea".into(), ..Default::default() }],
                    ..Default::default()
                },
                plane::Project { id: "p2".into(), name: "Relay".into(), ..Default::default() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn lists_views_and_commands_when_empty() {
        let labels: Vec<_> = choices(&snap(), "", Some("p1")).into_iter().map(|c| c.label).collect();
        assert_eq!(
            labels,
            ["Attention", "Lab board", "Relay board", "Posts", "Buffer", "Timeline", "Terminal", "Settings", "Set up Relay", "Sync now"]
        );
    }

    #[test]
    fn text_offers_create_first_then_matches() {
        let c = choices(&snap(), "rel", Some("p1"));
        assert_eq!(c[0].label, "Create idea");
        assert_eq!(c[0].hint, "in Lab → Idea");
        assert!(matches!(&c[0].action, Action::Create { project, state } if project == "p1" && state.as_deref() == Some("idea")));
        let rest: Vec<_> = c[1..].iter().map(|c| c.label.as_str()).collect();
        assert_eq!(rest, ["Relay board", "Set up Relay"]);
    }

    #[test]
    fn no_plane_means_no_boards_or_create() {
        let c = choices(&plane::Snapshot::default(), "post", None);
        assert_eq!(c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Posts"]);
    }

    #[test]
    fn a_typed_folder_comes_first_and_session_commands_match_their_words() {
        let term = TermCtx { session_cwd: "/Users/a", pane_cwd: Some("/Users/a/src"), home: "/Users/a" };
        let dirs = |p: &str| ["/Users/a/src", "/tmp", "/"].contains(&p);
        let (first, _) = terminal_choices("~/src/", Some(&term), dirs);
        assert_eq!(first[0].label, "Start new tabs in ~/src");
        assert!(matches!(&first[0].action, Action::SessionDir(d) if d == "/Users/a/src"));
        assert!(terminal_choices("/nope", Some(&term), dirs).0.is_empty(), "only folders that exist");
        assert!(terminal_choices("~/src", None, dirs).0.is_empty(), "no session, nothing to set");

        let (_, rest) = terminal_choices("", Some(&term), dirs);
        let labels: Vec<_> = rest.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["New terminal session", "New terminal tab", "Start new tabs in this pane's folder", "Choose the session's folder…"]);
        let (_, rest) = terminal_choices("cwd", Some(&term), dirs);
        assert_eq!(rest.len(), 4, "cwd finds them all");
        let same = TermCtx { pane_cwd: Some("/Users/a"), ..term };
        assert!(!terminal_choices("", Some(&same), dirs).1.iter().any(|c| c.label.contains("this pane")), "nothing to offer when they agree");
    }
}
