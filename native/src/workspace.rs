//! The terminal view, arranged like tmux: sessions in the sidebar, each a
//! set of tabs along the top, each tab a tree of split panes. A pane shows
//! one shell, which relay-term-host runs (the host calls shells "sessions";
//! here a session is the group).
//!
//! A session has a working directory, and every tab and pane it opens starts
//! there. It changes from the palette, or by itself while the session has
//! one tab: it follows that tab's shell, so `cd` and then ⌘T opens tabs there.
//!
//! The arrangement is handed to the host (in memory only) whenever it
//! changes, so a UI that crashed comes back to the same tabs and panes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use std::sync::Arc;

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, CursorStyle, DragMoveEvent, Entity, Focusable, SharedString, SpringAnimation, SpringConfig,
    SpringPlayback, Window, div, ease_out_quint, prelude::*, px, relative, rgb, rgba,
};
use serde::{Deserialize, Serialize};
use term_proto::{Info, Status};

use crate::layout::{self, Dir, Node, Tab, Zone};
use crate::terminal::{self, Restart, TerminalView};
use crate::termhost::{HostEvent, TermHost};
use crate::theme::{self as t, icon, win};
use crate::{Relay, Route, sessions};

/// A session: tabs that start in its directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: u64,
    pub cwd: String,
    pub tabs: Vec<Tab>,
    /// The tab shown.
    pub active: usize,
}

impl Group {
    pub fn shells(&self) -> Vec<String> {
        self.tabs.iter().flat_map(|t| t.root.panes()).collect()
    }

    fn focused(&self) -> Option<&str> {
        self.tabs.get(self.active).map(|t| t.focused.as_str())
    }
}

/// What the host keeps for the next UI.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    groups: Vec<Group>,
    active: usize,
    next: u64,
}

/// Where a shell asked for goes once the host has made it.
#[derive(Clone, Debug)]
pub enum Place {
    NewGroup,
    NewTab { group: u64 },
    /// Beside `target`, if it's still open; else a new tab.
    Split { target: String, dir: Dir },
    /// In `old`'s pane (Enter on an ended shell).
    Replace { old: String },
}

#[derive(Default)]
pub struct Workspace {
    pub host: Option<Arc<TermHost>>,
    pub error: Option<String>,
    /// The host's shells, oldest first.
    pub sessions: Vec<Info>,
    /// Closed, or ended and not wanted: hidden, gone once the host drops them.
    pub closing: HashSet<String>,
    /// The first shells list has come (and the layout with it).
    pub started: bool,
    /// [terminal] CLOSE_ON_EXIT, on until Settings says otherwise.
    pub close_on_exit: bool,
    pub groups: Vec<Group>,
    /// The session shown.
    pub active: usize,
    next_group: u64,
    /// A view per shell that's in a tab.
    pub views: HashMap<String, Entity<TerminalView>>,
    pub pending: HashMap<u64, Place>,
    /// Focus the shown pane at the next frame.
    pub needs_focus: bool,
    /// The layout the last UI left, until the first shells list.
    restore: Option<serde_json::Value>,
    /// The layout last handed to the host.
    sent: String,
    /// Panes closing: they shrink away before they're removed.
    pub leaving: HashSet<String>,
    /// The panes drawn last frame, so a new one grows in beside them.
    seen: RefCell<HashSet<String>>,
    /// While a pane is dragged: the pane under it and where it would land.
    pub drop: Option<(String, Zone)>,
}

/// Dragging the gap after child `index` of the split at `path`.
pub struct SplitDrag {
    pub path: Vec<usize>,
    pub index: usize,
}

/// Dragging a pane by its header.
pub struct PaneDrag {
    pub id: String,
}

/// What follows the pointer while dragging: nothing for a divider, the
/// pane's name for a pane.
struct DragGhost(Option<SharedString>);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match &self.0 {
            None => div(),
            Some(label) => div()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(rgb(win::PILL))
                .border_1()
                .border_color(rgb(win::EDGE_FOCUS))
                .text_color(rgb(win::TITLE))
                .text_size(px(12.))
                .child(label.clone()),
        }
    }
}

/// A pane never gets narrower or shorter than this while dragging.
const MIN_PANE: f32 = 120.0;

/// Split shares are drawn ×1000 as flex-grow, so a pane growing from zero
/// never leaves the row's grow total under 1 (where flex stops filling).
const GROW: f32 = 1000.0;
/// Fluid but quick: settles in about a quarter of a second, a touch under
/// critically damped.
const PANE_SPRING: SpringConfig = SpringConfig::new(700.0, 48.0, 1.0);
/// How long a closing pane shrinks before it's removed.
const LEAVE: Duration = Duration::from_millis(240);

/// Where a cell's spring starts when it's first drawn: a new pane beside
/// ones already shown grows from nothing, and the pane it split from starts
/// with all the room. Otherwise (a tab shown again) it starts settled.
pub fn grow_from(fresh: bool, sibling_seen: bool, sibling_fresh: bool) -> Option<f32> {
    match (fresh, sibling_seen, sibling_fresh) {
        (true, true, _) => Some(0.0),
        (false, _, true) => Some(GROW),
        _ => None,
    }
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

impl Workspace {
    /// The shells to show: all but the ones closed.
    pub fn visible(&self) -> Vec<Info> {
        self.sessions.iter().filter(|s| !self.closing.contains(&s.id)).cloned().collect()
    }

    pub fn info(&self, id: &str) -> Option<&Info> {
        self.sessions.iter().find(|s| s.id == id)
    }

    /// The session and tab a shell is in.
    fn locate(&self, shell: &str) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(g, grp)| grp.tabs.iter().position(|t| t.root.contains(shell)).map(|t| (g, t)))
    }

    fn group(&self, id: u64) -> Option<usize> {
        self.groups.iter().position(|g| g.id == id)
    }

    pub fn current(&self) -> Option<&Group> {
        self.groups.get(self.active)
    }

    /// The shell with focus in the shown tab.
    pub fn focused(&self) -> Option<String> {
        self.current().and_then(|g| g.focused()).map(str::to_string)
    }

    fn new_group(&mut self, cwd: String, shell: String) -> usize {
        self.next_group += 1;
        self.groups.push(Group { id: self.next_group, cwd, tabs: vec![Tab::new(shell)], active: 0 });
        self.groups.len() - 1
    }

    /// Takes a shell out of its tab; an empty tab goes, and an empty session.
    fn remove_shell(&mut self, shell: &str) {
        let Some((g, t)) = self.locate(shell) else { return };
        let grp = &mut self.groups[g];
        if !grp.tabs[t].remove(shell) {
            grp.tabs.remove(t);
            if grp.active > t || grp.active >= grp.tabs.len() {
                grp.active = grp.active.saturating_sub(1);
            }
        }
        if grp.tabs.is_empty() {
            self.groups.remove(g);
            if self.active > g || self.active >= self.groups.len() {
                self.active = self.active.saturating_sub(1);
            }
        }
    }

    /// A session with one tab follows that tab's shell's directory.
    fn follow_cwds(&mut self) {
        for i in 0..self.groups.len() {
            if let [tab] = self.groups[i].tabs.as_slice() {
                if let Some(cwd) = self.info(&tab.focused).map(|s| s.cwd.clone()).filter(|c| !c.is_empty()) {
                    self.groups[i].cwd = cwd;
                }
            }
        }
    }

    /// Takes the last UI's layout: drops shells that are gone, and puts
    /// shells no session holds (an older UI's) in a session of their own.
    fn restore(&mut self, saved: Option<serde_json::Value>) {
        let live: HashSet<String> = self.visible().into_iter().map(|s| s.id).collect();
        if let Some(saved) = saved.and_then(|v| serde_json::from_value::<Saved>(v).ok()) {
            self.next_group = saved.next;
            self.active = saved.active;
            self.groups = saved
                .groups
                .into_iter()
                .filter_map(|mut g| {
                    g.tabs = std::mem::take(&mut g.tabs)
                        .into_iter()
                        .filter_map(|tab| {
                            let root = tab.root.retain(&|id| live.contains(id))?;
                            let focused = if root.contains(&tab.focused) { tab.focused } else { root.panes()[0].clone() };
                            Some(Tab { root, focused })
                        })
                        .collect();
                    g.active = g.active.min(g.tabs.len().saturating_sub(1));
                    (!g.tabs.is_empty()).then_some(g)
                })
                .collect();
            self.active = self.active.min(self.groups.len().saturating_sub(1));
        }
        let held: HashSet<String> = self.groups.iter().flat_map(Group::shells).collect();
        let orphans: Vec<Info> = self.visible().into_iter().filter(|s| !held.contains(&s.id)).collect();
        if let Some(first) = orphans.first() {
            let cwd = if first.cwd.is_empty() { home() } else { first.cwd.clone() };
            let g = self.new_group(cwd, first.id.clone());
            for s in &orphans[1..] {
                self.groups[g].tabs.push(Tab::new(s.id.clone()));
            }
        }
    }

    fn saved(&self) -> serde_json::Value {
        serde_json::to_value(Saved { groups: self.groups.clone(), active: self.active, next: self.next_group }).unwrap_or_default()
    }
}

impl Relay {
    /// Connects to relay-term-host (starting it if needed).
    pub(crate) fn connect_terminal(cx: &mut Context<Self>) -> Workspace {
        let mut ws = Workspace { close_on_exit: true, ..Default::default() };
        match TermHost::connect() {
            Ok((host, events)) => {
                ws.host = Some(Arc::new(host));
                Self::watch_terminal(events, cx);
            }
            Err(e) => ws.error = Some(format!("{e:#}")),
        }
        ws
    }

    fn watch_terminal(events: async_channel::Receiver<HostEvent>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                let alive = this.update(cx, |this, cx| match ev {
                    HostEvent::Layout(v) => this.term.restore = Some(v),
                    HostEvent::Sessions(list) => this.sessions_changed(list, cx),
                    HostEvent::Created { req, info } => {
                        if let Some(place) = this.term.pending.remove(&req) {
                            this.place(info.id, place, cx);
                        }
                    }
                    HostEvent::Output { id, data } | HostEvent::Snapshot { id, data } => {
                        if let Some(v) = this.term.views.get(&id) {
                            v.update(cx, |v, cx| v.feed(&data, cx));
                        }
                    }
                    HostEvent::Error(e) => {
                        this.term.pending.clear();
                        this.toast(format!("Terminal: {e}"), true, true, cx);
                    }
                    HostEvent::Closed => {
                        this.term.error = Some("relay-term-host stopped. Restart Relay to get your terminal back.".into());
                        this.term.host = None;
                        this.term.views.clear();
                        this.term.groups.clear();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Settings the terminal follows, from SettingsService.Get or Save.
    pub(crate) fn apply_terminal_settings(&mut self, v: &serde_json::Value) {
        if let Some(on) = v.get("terminalCloseOnExit").and_then(serde_json::Value::as_bool) {
            self.term.close_on_exit = on;
        }
    }

    /// A new shells list. A closed shell is removed once it ends, and one
    /// that exited by itself when the setting says so; a crashed one stays
    /// with its output. Panes whose shell went close. At launch the last
    /// UI's layout comes back, or a first session starts.
    fn sessions_changed(&mut self, list: Vec<Info>, cx: &mut Context<Self>) {
        let ws = &mut self.term;
        let gone: Vec<String> = list
            .iter()
            .filter(|s| s.status == Status::Exited && (ws.closing.contains(&s.id) || sessions::remove_when_ended(s, ws.close_on_exit)))
            .map(|s| s.id.clone())
            .collect();
        if let Some(h) = &ws.host {
            for id in &gone {
                let _ = h.kill(id);
            }
        }
        ws.closing.extend(gone);
        ws.closing.retain(|id| list.iter().any(|s| &s.id == id));
        ws.sessions = list;

        if !ws.started {
            ws.started = true;
            let saved = ws.restore.take();
            ws.restore(saved);
            for id in ws.groups.iter().flat_map(Group::shells).collect::<Vec<_>>() {
                self.view_for(&id, cx);
            }
            if self.term.groups.is_empty() && self.term.pending.is_empty() {
                self.open_shell(Place::NewGroup, cx);
                self.spike_splits(cx);
            }
            self.term.needs_focus = true;
        }

        let visible: HashSet<String> = self.term.visible().into_iter().map(|s| s.id).collect();
        let shown: Vec<String> = self.term.groups.iter().flat_map(Group::shells).collect();
        for id in shown.iter().filter(|id| !visible.contains(*id)) {
            self.drop_pane(id, cx);
        }
        self.term.follow_cwds();
        for (id, view) in self.term.views.clone() {
            let why = self.term.info(&id).and_then(sessions::ended);
            view.update(cx, |v, cx| {
                if v.ended != why {
                    v.ended = why;
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    /// RELAY_SPIKE_SPLITS=1 splits right then down at launch (screenshots);
    /// =tabs also opens a second tab, then a second session with a tab.
    fn spike_splits(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = std::env::var_os("RELAY_SPIKE_SPLITS") else { return };
        let tabs = mode == "tabs";
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let wait = || executor.timer(std::time::Duration::from_millis(700));
            for dir in [Dir::Row, Dir::Column] {
                wait().await;
                if this.update(cx, |this, cx| this.split(dir, cx)).is_err() {
                    return;
                }
            }
            if !tabs {
                return;
            }
            let new_tab = |this: &mut Self, cx: &mut Context<Self>| {
                if let Some(group) = this.term.current().map(|g| g.id) {
                    this.open_shell(Place::NewTab { group }, cx);
                }
            };
            wait().await;
            this.update(cx, |this, cx| new_tab(this, cx)).ok();
            wait().await;
            this.update(cx, |this, cx| this.open_shell(Place::NewGroup, cx)).ok();
            wait().await;
            this.update(cx, |this, cx| new_tab(this, cx)).ok();
        })
        .detach();
    }

    /// Asks the host for a shell, in the directory of the session it goes to.
    fn open_shell(&mut self, place: Place, cx: &mut Context<Self>) {
        let ws = &self.term;
        let Some(host) = &ws.host else { return };
        let (cwd, name) = match &place {
            Place::NewGroup => (home(), String::new()),
            Place::NewTab { group } => (ws.group(*group).map(|g| ws.groups[g].cwd.clone()).unwrap_or_else(home), String::new()),
            Place::Split { target, .. } => (ws.locate(target).map(|(g, _)| ws.groups[g].cwd.clone()).unwrap_or_else(home), String::new()),
            Place::Replace { old } => (
                ws.locate(old).map(|(g, _)| ws.groups[g].cwd.clone()).unwrap_or_else(home),
                ws.info(old).map(|s| s.name.clone()).unwrap_or_default(),
            ),
        };
        match host.create(term_proto::Options { name, cwd, ..Default::default() }) {
            Ok(req) => {
                self.term.pending.insert(req, place);
            }
            Err(e) => self.toast(format!("Couldn't start a shell: {e:#}"), true, true, cx),
        }
    }

    fn view_for(&mut self, id: &str, cx: &mut Context<Self>) -> Option<Entity<TerminalView>> {
        if let Some(v) = self.term.views.get(id) {
            return Some(v.clone());
        }
        let host = self.term.host.clone()?;
        let view = TerminalView::new(host, id.to_string(), cx);
        cx.subscribe(&view, |this, view, _: &Restart, cx| {
            // The ended shell goes; a new one takes its pane.
            let old = view.read(cx).id.clone();
            this.open_shell(Place::Replace { old }, cx);
        })
        .detach();
        self.term.views.insert(id.to_string(), view.clone());
        Some(view)
    }

    /// Shows shell `id` at `place` and focuses it.
    fn place(&mut self, id: String, place: Place, cx: &mut Context<Self>) {
        if self.view_for(&id, cx).is_none() {
            return;
        }
        let ws = &mut self.term;
        let (g, t) = match place {
            Place::Split { target, dir } if ws.locate(&target).is_some() => {
                let (g, t) = ws.locate(&target).unwrap();
                ws.groups[g].tabs[t].root.split(&target, id.clone(), dir);
                (g, t)
            }
            Place::Replace { old } if ws.locate(&old).is_some() => {
                let (g, t) = ws.locate(&old).unwrap();
                ws.groups[g].tabs[t].root.replace(&old, &id);
                ws.closing.insert(old.clone());
                if let Some(h) = &ws.host {
                    let _ = h.kill(&old);
                }
                if let Some(v) = ws.views.remove(&old) {
                    v.read(cx).release();
                }
                (g, t)
            }
            Place::NewTab { group } if ws.group(group).is_some() => {
                let g = ws.group(group).unwrap();
                ws.groups[g].tabs.push(Tab::new(id.clone()));
                (g, ws.groups[g].tabs.len() - 1)
            }
            Place::Split { .. } | Place::Replace { .. } | Place::NewTab { .. } if !ws.groups.is_empty() => {
                let g = ws.active.min(ws.groups.len() - 1);
                ws.groups[g].tabs.push(Tab::new(id.clone()));
                (g, ws.groups[g].tabs.len() - 1)
            }
            _ => (ws.new_group(home(), id.clone()), 0),
        };
        ws.groups[g].tabs[t].focused = id;
        ws.groups[g].active = t;
        ws.active = g;
        ws.needs_focus = true;
        cx.notify();
    }

    /// Takes a shell's pane out and drops its view; the shell is untouched.
    fn drop_pane(&mut self, id: &str, cx: &mut Context<Self>) {
        self.term.remove_shell(id);
        self.term.needs_focus = true;
        if let Some(v) = self.term.views.remove(id) {
            v.read(cx).release();
        }
        cx.notify();
    }

    /// Closes a shell: its pane goes now, the shell is hung up.
    pub(crate) fn close_shell(&mut self, id: &str, cx: &mut Context<Self>) {
        self.term.closing.insert(id.to_string());
        if let Some(h) = &self.term.host {
            let _ = h.kill(id);
        }
        self.drop_pane(id, cx);
    }

    /// Closes a pane the user closed: it shrinks away, then goes. A pane
    /// alone in its tab has nothing to give its room to, so it goes now.
    pub(crate) fn close_shell_animated(&mut self, id: &str, cx: &mut Context<Self>) {
        let alone = self.term.current().and_then(|g| g.tabs.get(g.active)).is_none_or(|t| !t.root.contains(id) || t.root.panes().len() < 2);
        if alone || self.term.leaving.contains(id) {
            if !self.term.leaving.contains(id) {
                self.close_shell(id, cx);
            }
            return;
        }
        self.term.leaving.insert(id.to_string());
        cx.notify();
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEAVE).await;
            this.update(cx, |this, cx| {
                this.term.leaving.remove(&id);
                this.close_shell(&id, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Closes a session: every shell in it.
    pub(crate) fn close_group(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(g) = self.term.group(id) {
            for shell in self.term.groups[g].shells() {
                self.close_shell(&shell, cx);
            }
        }
    }

    /// Sets the shown session's directory: its new tabs start there.
    pub(crate) fn set_session_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(g) = self.term.groups.get_mut(self.term.active) else { return };
        g.cwd = dir.clone();
        let name = sessions::group_name(&dir);
        self.toast(format!("New tabs in {name} start in {}", sessions::tilde(&dir)), false, false, cx);
    }

    /// Each frame: apply a pending focus, note which pane has focus, and
    /// hand a changed layout to the host.
    pub(crate) fn sync_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route == Route::Terminal {
            if std::mem::take(&mut self.term.needs_focus) {
                self.focus_terminal(window, cx);
            } else {
                let ws = &mut self.term;
                if let Some(g) = ws.groups.get_mut(ws.active) {
                    if let Some(tab) = g.tabs.get_mut(g.active) {
                        let has_focus = |id: &String| ws.views.get(id).is_some_and(|v| v.read(cx).focus.is_focused(window));
                        if let Some(id) = tab.root.panes().into_iter().find(has_focus) {
                            tab.focused = id;
                        }
                    }
                }
            }
        }
        if self.term.started {
            let saved = self.term.saved();
            let text = saved.to_string();
            if text != self.term.sent {
                if let Some(h) = &self.term.host {
                    let _ = h.set_layout(saved);
                }
                self.term.sent = text;
            }
        }
    }

    /// Focuses the shown pane; false when there's none.
    pub(crate) fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.term.focused().and_then(|id| self.term.views.get(&id).cloned()) {
            Some(v) => {
                v.read(cx).focus_handle(cx).focus(window, cx);
                true
            }
            None => {
                self.focus.focus(window, cx);
                false
            }
        }
    }

    pub(crate) fn select(&mut self, group: usize, tab: Option<usize>, cx: &mut Context<Self>) {
        let ws = &mut self.term;
        let Some(g) = ws.groups.get_mut(group) else { return };
        if let Some(t) = tab.filter(|t| *t < g.tabs.len()) {
            g.active = t;
        }
        ws.active = group;
        ws.needs_focus = true;
        cx.notify();
    }

    fn focus_shell(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some((g, t)) = self.term.locate(id) {
            self.term.groups[g].tabs[t].focused = id.to_string();
            self.select(g, Some(t), cx);
        }
    }

    // ---- Actions ----

    /// ⌘N: a new session, in the home folder.
    pub(crate) fn new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            self.go(Route::Terminal, window, cx);
        }
        self.open_shell(Place::NewGroup, cx);
    }

    /// ⌘T: a new tab in the shown session, in its directory.
    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            self.go(Route::Terminal, window, cx);
        }
        match self.term.current().map(|g| g.id) {
            Some(group) => self.open_shell(Place::NewTab { group }, cx),
            None => self.open_shell(Place::NewGroup, cx),
        }
    }

    /// ⌘D / ⌘⇧D: a new pane beside the focused one.
    pub(crate) fn split(&mut self, dir: Dir, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        match self.term.focused() {
            Some(target) => self.open_shell(Place::Split { target, dir }, cx),
            None => self.open_shell(Place::NewGroup, cx),
        }
    }

    /// ⌘W: closes the focused pane. Only in the terminal, so it can't close
    /// the window (and quit Relay) by surprise elsewhere.
    pub(crate) fn close_pane(&mut self, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        if let Some(id) = self.term.focused() {
            self.close_shell_animated(&id, cx);
        }
    }

    pub(crate) fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(g) = self.term.current() else { return };
        let n = g.tabs.len() as isize;
        if self.route == Route::Terminal && n > 0 {
            let t = (g.active as isize + by).rem_euclid(n) as usize;
            self.select(self.term.active, Some(t), cx);
        }
    }

    pub(crate) fn step_group(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.term.groups.len() as isize;
        if self.route == Route::Terminal && n > 0 {
            self.select((self.term.active as isize + by).rem_euclid(n) as usize, None, cx);
        }
    }

    pub(crate) fn step_pane(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        let next = self.term.current().and_then(|g| g.tabs.get(g.active)).map(|t| t.step(by));
        if let Some(next) = next {
            self.focus_shell(&next, cx);
        }
    }

    pub(crate) fn pick_group(&mut self, i: usize, cx: &mut Context<Self>) {
        self.select(i, None, cx);
    }

    // ---- Drawing ----

    pub(crate) fn terminal_view(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.term.host.is_none() {
            return div()
                .p(px(20.))
                .text_color(rgb(t::DANGER))
                .child(format!("Terminal failed to start: {}", self.term.error.clone().unwrap_or_default()))
                .into_any_element();
        }
        let shown = self.term.current().map(|g| (g.id, g.active));
        let body = match self.term.current().and_then(|g| g.tabs.get(g.active)) {
            Some(tab) => {
                let panes = div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .pr(px(win::GAP))
                    .pb(px(win::GAP))
                    .child(self.node_view(&tab.root, &tab.focused, &[], cx));
                *self.term.seen.borrow_mut() = tab.root.panes().into_iter().collect();
                // Another tab or session fades in rather than snapping.
                let (g, t) = shown.unwrap_or_default();
                panes
                    .with_animation(SharedString::from(format!("tab-{g}-{t}")), Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()), |d, v| {
                        d.opacity(0.35 + 0.65 * v)
                    })
                    .into_any_element()
            }
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .pr(px(win::GAP))
                .pb(px(win::GAP))
                .child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .rounded(px(win::R_PANE))
                        .bg(rgb(win::PANE))
                        .border_1()
                        .border_color(rgb(win::EDGE))
                        .child(div().text_color(rgb(win::TITLE)).child("No sessions"))
                        .child(div().text_color(rgb(win::DIM)).child("Press ⌘N or + for a new one.")),
                )
                .into_any_element(),
        };
        div()
            .flex()
            .size_full()
            .bg(rgb(win::BG))
            .child(self.sessions_view(cx))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().pt(px(win::GAP)).child(body))
            .into_any_element()
    }

    fn node_view(&self, node: &Node, focused: &str, path: &[usize], cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Pane(id) => self.pane_view(id, id == focused, cx),
            Node::Split { dir, children, sizes } => {
                let row = *dir == Dir::Row;
                let id = SharedString::from(format!("split-{path:?}"));
                let here = path.to_vec();
                // Dragging a divider: the shares follow the pointer.
                let mut d = div().id(id).size_full().flex().when(!row, |d| d.flex_col()).on_drag_move(cx.listener(
                    move |this, ev: &DragMoveEvent<SplitDrag>, _, cx| {
                        let drag = ev.drag(cx);
                        if drag.path != here {
                            return;
                        }
                        let (pos, origin, size) = if row {
                            (ev.event.position.x, ev.bounds.origin.x, ev.bounds.size.width)
                        } else {
                            (ev.event.position.y, ev.bounds.origin.y, ev.bounds.size.height)
                        };
                        let size = f32::from(size);
                        if size <= 0.0 {
                            return;
                        }
                        let at = f32::from(pos - origin) / size;
                        let index = drag.index;
                        let ws = &mut this.term;
                        if let Some(tab) = ws.groups.get_mut(ws.active).and_then(|g| g.tabs.get_mut(g.active))
                            && let Some(Node::Split { sizes, .. }) = tab.root.split_at_mut(&here)
                        {
                            layout::drag_boundary(sizes, index, at, MIN_PANE / size);
                            cx.notify();
                        }
                    },
                ));
                // While a divider is dragged the panes follow it exactly; the
                // springs are for splits, closes and moves.
                let dragging = cx.has_active_drag();
                let seen = self.term.seen.borrow();
                let fresh: Vec<bool> = children.iter().map(|c| c.panes().iter().all(|p| !seen.contains(p))).collect();
                for (i, (child, share)) in children.iter().zip(sizes).enumerate() {
                    if i > 0 {
                        d = d.child(divider(path, i - 1, row));
                    }
                    let panes = child.panes();
                    let key = panes.first().cloned().unwrap_or_default();
                    let leaving = panes.iter().all(|p| self.term.leaving.contains(p));
                    let others = fresh.iter().enumerate().filter(|(j, _)| *j != i);
                    let sibling_seen = others.clone().any(|(_, f)| !f);
                    let sibling_fresh = others.clone().any(|(_, f)| *f);
                    let target = if leaving { 0.0 } else { share * GROW };
                    let mut spring = SpringAnimation::new(PANE_SPRING).to(target).with_epsilon(0.5);
                    if dragging && !leaving {
                        spring = spring.playback(SpringPlayback::Completed);
                    }
                    if let Some(from) = grow_from(fresh[i], sibling_seen, sibling_fresh) {
                        spring = spring.from(from);
                    }
                    let mut sub = path.to_vec();
                    sub.push(i);
                    let cell = div().flex_basis(relative(0.)).min_w_0().min_h_0().flex().overflow_hidden().child(self.node_view(child, focused, &sub, cx));
                    d = d.child(cell.with_spring(SharedString::from(format!("cell-{key}")), spring, |mut cell, grow: f32| {
                        cell.style().flex_grow = Some(grow.max(0.0));
                        cell
                    }));
                }
                d.into_any_element()
            }
        }
    }

    /// Drops a dragged pane where the pointer shows: beside the pane under
    /// it, or swapped with it.
    fn drop_pane_on(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((target, zone)) = self.term.drop.take() else { return };
        let ws = &mut self.term;
        if let Some(tab) = ws.groups.get_mut(ws.active).and_then(|g| g.tabs.get_mut(g.active))
            && tab.move_pane(id, &target, zone)
        {
            ws.needs_focus = true;
        }
        cx.notify();
    }

    /// A pane is a card with a slim header: what runs in it and where, and,
    /// on the focused or hovered pane, split and close.
    fn pane_view(&self, id: &str, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(view) = self.term.views.get(id).cloned() else { return div().into_any_element() };
        let info = self.term.info(id);
        let label = info.map(sessions::tab_label).unwrap_or_default();
        let cwd = info.map(|s| sessions::tilde(&s.cwd)).unwrap_or_default();
        let (pick, close, right, down) = (id.to_string(), id.to_string(), id.to_string(), id.to_string());
        let hover: SharedString = format!("pane-{id}").into();
        // The split buttons give up their room first on a narrow pane; close
        // always stays.
        let splits = div()
            .flex_shrink(4.)
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(icon_button(format!("pane-right-{id}"), icon::SPLIT_RIGHT, "Split right  ⌘D", 22.).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.focus_shell(&right, cx);
                    this.split(Dir::Row, cx);
                },
            )))
            .child(icon_button(format!("pane-down-{id}"), icon::SPLIT_DOWN, "Split down  ⌘⇧D", 22.).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.focus_shell(&down, cx);
                    this.split(Dir::Column, cx);
                },
            )))
            ;
        let tools = div()
            .flex_shrink(4.)
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(2.))
            .when(!focused, |d| d.invisible().group_hover(hover.clone(), |d| d.visible()))
            .child(splits)
            .child(icon_button(format!("pane-close-{id}"), icon::CLOSE, "Close  ⌘W", 22.).flex_none().on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.close_shell_animated(&close, cx);
                },
            )));
        // Where a pane dragged over this one would land, shown while it's
        // over it.
        let drop_zone = match &self.term.drop {
            Some((target, zone)) if target == id && cx.has_active_drag() => Some(zone_overlay(*zone)),
            _ => None,
        };
        let (me, dropped_on) = (id.to_string(), id.to_string());
        div()
            .id(SharedString::from(format!("pane-{id}")))
            .group(hover)
            .relative()
            .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<PaneDrag>, _, cx| {
                let inside = ev.bounds.contains(&ev.event.position) && ev.drag(cx).id != me;
                let next = inside.then(|| {
                    let w = f32::from(ev.bounds.size.width).max(1.0);
                    let h = f32::from(ev.bounds.size.height).max(1.0);
                    let x = f32::from(ev.event.position.x - ev.bounds.origin.x) / w;
                    let y = f32::from(ev.event.position.y - ev.bounds.origin.y) / h;
                    (me.clone(), layout::zone_at(x, y))
                });
                let ours = this.term.drop.as_ref().is_some_and(|(t, _)| *t == me);
                if next.is_some() && this.term.drop != next {
                    this.term.drop = next;
                    cx.notify();
                } else if next.is_none() && ours {
                    this.term.drop = None;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |this, d: &PaneDrag, _, cx| {
                if d.id != dropped_on {
                    this.drop_pane_on(&d.id, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(win::R_PANE))
            .overflow_hidden()
            .bg(rgb(win::PANE))
            .border_1()
            .border_color(rgb(if focused { win::EDGE_FOCUS } else { win::EDGE }))
            .child(
                div()
                    .id(SharedString::from(format!("pane-head-{id}")))
                    .h(px(34.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(terminal::PADDING))
                    .pr(px(6.))
                    .child(
                        div()
                            .flex_none()
                            .font(t::icon_font())
                            .text_size(px(12.))
                            .text_color(rgb(if focused { win::MUTED } else { win::GLYPH }))
                            .child(icon::TERMINAL),
                    )
                    .child(
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(if focused { win::TITLE } else { win::MUTED }))
                            .child(label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(rgb(win::DIM))
                            .child(cwd),
                    )
                    .child(tools)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.focus_shell(&pick, cx)))
                    // Drag a pane by its header onto another.
                    .on_drag(PaneDrag { id: id.to_string() }, move |_, _, _, cx| {
                        let ghost: SharedString = label.clone().into();
                        cx.new(|_| DragGhost(Some(ghost)))
                    }),
            )
            .child(div().flex_1().min_h_0().child(view))
            .children(drop_zone)
            .into_any_element()
    }
}

/// The gap between two panes of a split; drag it to resize them.
fn divider(path: &[usize], index: usize, row: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("divider-{path:?}-{index}")))
        .flex_none()
        .when(row, |d| d.w(px(win::GAP)).h_full().cursor(CursorStyle::ResizeColumn))
        .when(!row, |d| d.h(px(win::GAP)).w_full().cursor(CursorStyle::ResizeRow))
        .on_drag(SplitDrag { path: path.to_vec(), index }, |_, _, _, cx| cx.new(|_| DragGhost(None)))
}

/// The part of a pane a dropped pane would take, tinted.
fn zone_overlay(zone: Zone) -> gpui::Div {
    let d = div().absolute().rounded(px(win::R_PANE)).bg(rgba(0x60a5fa26)).border_1().border_color(rgba(0x60a5fa99));
    match zone {
        Zone::Left => d.top_0().bottom_0().left_0().w(relative(0.5)),
        Zone::Right => d.top_0().bottom_0().right_0().w(relative(0.5)),
        Zone::Top => d.left_0().right_0().top_0().h(relative(0.5)),
        Zone::Bottom => d.left_0().right_0().bottom_0().h(relative(0.5)),
        Zone::Center => d.inset_0(),
    }
}

/// A square, borderless glyph button in the terminal's window style.
pub(crate) fn icon_button(id: impl Into<SharedString>, glyph: &'static str, tip: &'static str, size: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(rgb(win::GLYPH))
        .hover(|d| d.bg(rgb(win::HOVER)).text_color(rgb(win::TITLE)))
        .font(t::icon_font())
        .text_size(px(if size < 24. { 11. } else { 13. }))
        .child(glyph)
        .tooltip(move |_, cx| sessions::tooltip(tip, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(id: &str, cwd: &str) -> Info {
        Info {
            id: id.into(),
            name: String::new(),
            shell: "zsh".into(),
            title: String::new(),
            process: "zsh".into(),
            cwd: cwd.into(),
            status: Status::Idle,
            exit_code: None,
            signal: None,
            cols: 80,
            rows: 24,
            created: 0,
        }
    }

    fn ws(shells: &[(&str, &str)]) -> Workspace {
        Workspace { sessions: shells.iter().map(|(id, cwd)| shell(id, cwd)).collect(), ..Default::default() }
    }

    #[test]
    fn a_new_pane_grows_in_beside_the_one_it_split() {
        // Split: the new pane from nothing, the old one from all the room.
        assert_eq!(grow_from(true, true, false), Some(0.0));
        assert_eq!(grow_from(false, false, true), Some(GROW));
        // A tab shown again: everything starts settled.
        assert_eq!(grow_from(true, false, true), None);
        assert_eq!(grow_from(false, true, false), None);
    }

    #[test]
    fn a_one_tab_session_follows_its_shell() {
        let mut w = ws(&[("a", "/src"), ("b", "/tmp")]);
        let g = w.new_group("/home".into(), "a".into());
        w.follow_cwds();
        assert_eq!(w.groups[g].cwd, "/src", "one tab: follows");
        w.groups[g].tabs.push(Tab::new("b".into()));
        w.groups[g].cwd = "/set".into();
        w.follow_cwds();
        assert_eq!(w.groups[g].cwd, "/set", "two tabs: stays where it was set");
    }

    #[test]
    fn removing_the_last_shell_removes_the_tab_then_the_session() {
        let mut w = ws(&[("a", ""), ("b", ""), ("c", "")]);
        let g1 = w.new_group("/".into(), "a".into());
        w.groups[g1].tabs.push(Tab::new("b".into()));
        w.groups[g1].active = 1;
        w.new_group("/".into(), "c".into());
        w.active = 1;
        w.remove_shell("b");
        assert_eq!((w.groups[0].tabs.len(), w.groups[0].active), (1, 0));
        w.remove_shell("c");
        assert_eq!((w.groups.len(), w.active), (1, 0));
        w.remove_shell("a");
        assert!(w.groups.is_empty());
    }

    #[test]
    fn restoring_drops_gone_shells_and_gathers_orphans() {
        let mut old = ws(&[]);
        let g = old.new_group("/src".into(), "a".into());
        old.groups[g].tabs[0].root.split("a", "gone".into(), Dir::Row);
        old.groups[g].tabs[0].focused = "gone".into();
        old.groups[g].tabs.push(Tab::new("also-gone".into()));
        let saved = old.saved();

        let mut w = ws(&[("a", "/src"), ("stray", "/tmp")]);
        w.restore(Some(saved));
        assert_eq!(w.groups.len(), 2);
        assert_eq!(w.groups[0].tabs, vec![Tab::new("a".into())], "gone panes and tabs pruned, focus moved");
        assert_eq!((w.groups[1].cwd.as_str(), w.groups[1].shells()), ("/tmp", vec!["stray".to_string()]));
        assert!(w.groups[1].id > w.groups[0].id, "ids keep counting");
    }
}
