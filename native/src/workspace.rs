//! The terminal view (design/README.md, Terminal canvas): tabs, each a tree
//! of split panes showing relay-term-host sessions, beside the Sessions
//! sidebar. Sessions not in any tab keep running in the background.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{AnyElement, ClickEvent, Context, Entity, Focusable, SharedString, Window, div, prelude::*, px, relative, rgb};
use term_proto::{Info, Status};

use crate::layout::{Dir, Node, Tab};
use crate::terminal::{self, Restart, TerminalView};
use crate::termhost::{HostEvent, TermHost};
use crate::theme::{self as t, icon};
use crate::{Relay, Route, sessions};

/// Where a session asked for goes once the host has made it.
#[derive(Clone, Debug)]
pub enum Place {
    NewTab,
    /// Beside `target`, if it's still open; else a new tab.
    Split { target: String, dir: Dir },
    /// In `old`'s pane (Enter on an ended session).
    Replace { old: String },
}

#[derive(Default)]
pub struct Workspace {
    pub host: Option<Arc<TermHost>>,
    pub error: Option<String>,
    /// The host's sessions, oldest first.
    pub sessions: Vec<Info>,
    /// Closed, or ended and not wanted: hidden, removed once the host has.
    pub closing: HashSet<String>,
    /// The first sessions list has come: from then on, no tab left means an
    /// empty view, not a new shell.
    pub started: bool,
    /// [terminal] CLOSE_ON_EXIT, on until Settings says otherwise.
    pub close_on_exit: bool,
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// A view per session that's in a tab.
    pub views: HashMap<String, Entity<TerminalView>>,
    pub pending: HashMap<u64, Place>,
    /// Focus the active tab's focused pane at the next frame.
    pub needs_focus: bool,
}

impl Workspace {
    /// The sessions to list: all but the ones the user closed.
    pub fn visible(&self) -> Vec<Info> {
        self.sessions.iter().filter(|s| !self.closing.contains(&s.id)).cloned().collect()
    }

    fn info(&self, id: &str) -> Option<&Info> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn tab_of(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.root.contains(id))
    }

    pub fn focused(&self) -> Option<String> {
        self.tabs.get(self.active).map(|t| t.focused.clone())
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
                        this.term.tabs.clear();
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

    /// A new sessions list. A closed session is removed once it ends, and
    /// one whose shell exited by itself when the setting says so; a crashed
    /// one stays with its output. Panes whose session went close. At launch
    /// it shows a live shell (one a crashed UI left) or starts one.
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

        let visible: HashSet<String> = ws.visible().into_iter().map(|s| s.id).collect();
        let shown: Vec<String> = ws.tabs.iter().flat_map(|t| t.root.panes()).collect();
        for id in shown.iter().filter(|id| !visible.contains(*id)) {
            self.drop_pane(id, cx);
        }
        for (id, view) in self.term.views.clone() {
            let why = self.term.info(&id).and_then(sessions::ended);
            view.update(cx, |v, cx| {
                if v.ended != why {
                    v.ended = why;
                    cx.notify();
                }
            });
        }
        if !self.term.started {
            self.term.started = true;
            if self.term.tabs.is_empty() && self.term.pending.is_empty() {
                let live = self.term.visible().into_iter().find(|s| s.status != Status::Exited);
                match live {
                    Some(s) => self.place(s.id, Place::NewTab, cx),
                    None => self.open_session(Place::NewTab, String::new(), cx),
                }
                // RELAY_SPIKE_SPLITS=1 splits right then down at launch (for
                // screenshots).
                if std::env::var_os("RELAY_SPIKE_SPLITS").is_some() {
                    cx.spawn(async move |this, cx| {
                        for dir in [Dir::Row, Dir::Column] {
                            cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                            if this.update(cx, |this, cx| this.split(dir, cx)).is_err() {
                                return;
                            }
                        }
                    })
                    .detach();
                }
            }
        }
        cx.notify();
    }

    /// Asks the host for a session, to go at `place`.
    fn open_session(&mut self, place: Place, name: String, cx: &mut Context<Self>) {
        let Some(host) = &self.term.host else { return };
        match host.create(term_proto::Options { name, ..Default::default() }) {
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
            // The ended session goes; a new one with its name takes its pane.
            let old = view.read(cx).id.clone();
            let name = this.term.info(&old).map(|s| s.name.clone()).unwrap_or_default();
            this.open_session(Place::Replace { old }, name, cx);
        })
        .detach();
        self.term.views.insert(id.to_string(), view.clone());
        Some(view)
    }

    /// Shows session `id` at `place` and focuses it.
    fn place(&mut self, id: String, place: Place, cx: &mut Context<Self>) {
        if self.view_for(&id, cx).is_none() {
            return;
        }
        let ws = &mut self.term;
        match place {
            Place::Split { target, dir } if ws.tab_of(&target).is_some() => {
                let i = ws.tab_of(&target).unwrap();
                ws.tabs[i].root.split(&target, id.clone(), dir);
                ws.tabs[i].focused = id;
                ws.active = i;
            }
            Place::Replace { old } if ws.tab_of(&old).is_some() => {
                let i = ws.tab_of(&old).unwrap();
                ws.tabs[i].root.replace(&old, &id);
                ws.tabs[i].focused = id;
                ws.active = i;
                self.term.closing.insert(old.clone());
                if let Some(h) = &self.term.host {
                    let _ = h.kill(&old);
                }
                if let Some(v) = self.term.views.remove(&old) {
                    v.read(cx).release();
                }
            }
            _ => {
                ws.tabs.push(Tab::new(id));
                ws.active = ws.tabs.len() - 1;
            }
        }
        self.term.needs_focus = true;
        cx.notify();
    }

    /// Takes a session's pane out of its tab (a tab left empty goes) and
    /// drops its view. The session itself is untouched.
    fn drop_pane(&mut self, id: &str, cx: &mut Context<Self>) {
        let ws = &mut self.term;
        if let Some(i) = ws.tab_of(id) {
            if !ws.tabs[i].remove(id) {
                ws.tabs.remove(i);
                if ws.active > i || ws.active >= ws.tabs.len() {
                    ws.active = ws.active.saturating_sub(1);
                }
            }
            ws.needs_focus = true;
        }
        if let Some(v) = ws.views.remove(id) {
            v.read(cx).release();
        }
        cx.notify();
    }

    /// Closes a session: its pane goes now, the shell is hung up.
    pub(crate) fn close_session(&mut self, id: &str, cx: &mut Context<Self>) {
        self.term.closing.insert(id.to_string());
        if let Some(h) = &self.term.host {
            let _ = h.kill(id);
        }
        self.drop_pane(id, cx);
    }

    /// The pane that has focus is where new splits go; keep it current.
    pub(crate) fn sync_terminal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        if std::mem::take(&mut self.term.needs_focus) {
            self.focus_terminal(window, cx);
            return;
        }
        let ws = &mut self.term;
        if let Some(tab) = ws.tabs.get_mut(ws.active) {
            if let Some(id) = tab.root.panes().into_iter().find(|id| ws.views.get(id).is_some_and(|v| v.read(cx).focus.is_focused(window))) {
                tab.focused = id;
            }
        }
    }

    /// Focuses the active pane; false when there's none.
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

    fn select_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.term.tabs.len() {
            self.term.active = i;
            self.term.needs_focus = true;
            cx.notify();
        }
    }

    fn focus_pane(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.term.tab_of(id) {
            self.term.tabs[i].focused = id.to_string();
            self.select_tab(i, cx);
        }
    }

    // ---- Actions ----

    /// ⌘T: a new tab with a new session.
    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            self.go(Route::Terminal, window, cx);
        }
        self.open_session(Place::NewTab, String::new(), cx);
    }

    /// ⌘D / ⌘⇧D: a new session beside the focused pane.
    pub(crate) fn split(&mut self, dir: Dir, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        match self.term.focused() {
            Some(target) => self.open_session(Place::Split { target, dir }, String::new(), cx),
            None => self.open_session(Place::NewTab, String::new(), cx),
        }
    }

    /// ⌘W: closes the focused pane's session. Only in the terminal, so it
    /// can't close the window (and quit Relay) by surprise elsewhere.
    pub(crate) fn close_pane(&mut self, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        if let Some(id) = self.term.focused() {
            self.close_session(&id, cx);
        }
    }

    pub(crate) fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.term.tabs.len() as isize;
        if self.route == Route::Terminal && n > 0 {
            self.select_tab((self.term.active as isize + by).rem_euclid(n) as usize, cx);
        }
    }

    pub(crate) fn step_pane(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        if let Some(next) = self.term.tabs.get(self.term.active).map(|t| t.step(by)) {
            self.focus_pane(&next, cx);
        }
    }

    /// A click in the Sessions sidebar: a session in a tab is focused there;
    /// one in the background takes the focused pane's place, and that
    /// pane's session goes to the background.
    pub(crate) fn pick_session(&mut self, id: String, cx: &mut Context<Self>) {
        if self.term.tab_of(&id).is_some() {
            return self.focus_pane(&id, cx);
        }
        if self.view_for(&id, cx).is_none() {
            return;
        }
        let ws = &mut self.term;
        match ws.tabs.get_mut(ws.active) {
            Some(tab) => {
                let old = tab.focused.clone();
                tab.root.replace(&old, &id);
                tab.focused = id;
                if let Some(v) = ws.views.remove(&old) {
                    v.read(cx).release();
                }
            }
            None => {
                ws.tabs.push(Tab::new(id));
                ws.active = ws.tabs.len() - 1;
            }
        }
        ws.needs_focus = true;
        cx.notify();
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
        let body = match self.term.tabs.get(self.term.active) {
            Some(tab) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .bg(rgb(terminal::BG))
                .child(self.node_view(&tab.root, &tab.focused, cx))
                .into_any_element(),
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .bg(rgb(terminal::BG))
                .child(div().text_color(rgb(t::TEXT)).child("No sessions"))
                .child(div().text_color(rgb(t::TEXT_DIM)).child("Press ⌘T or + for a new one."))
                .into_any_element(),
        };
        div()
            .flex()
            .size_full()
            .child(self.sessions_view(cx))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(self.tabs_header(cx)).child(body))
            .into_any_element()
    }

    fn tabs_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = self.term.tabs.iter().enumerate().map(|(i, tab)| {
            let active = i == self.term.active;
            let name = self.term.info(&tab.focused).map(|s| s.name.clone()).unwrap_or_else(|| "…".into());
            let panes = tab.root.panes().len();
            div()
                .id(SharedString::from(format!("tab-{i}")))
                .h_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(14.))
                .border_b_2()
                .cursor_pointer()
                .border_color(rgb(if active { t::TEXT_STRONG } else { t::SIDEBAR }))
                .text_color(rgb(if active { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                .when(!active, |d| d.hover(|d| d.text_color(rgb(t::TEXT_STRONG))))
                .child(name)
                .when(panes > 1, |d| {
                    d.child(
                        div()
                            .px(px(6.))
                            .rounded(px(4.))
                            .bg(rgb(t::SURFACE))
                            .text_size(px(11.))
                            .text_color(rgb(t::TEXT_DIM))
                            .child(format!("{panes} panes")),
                    )
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.select_tab(i, cx)))
        });
        let button = |id: &'static str, glyph: &'static str, tip: &'static str| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t::R_BUTTON))
                .cursor_pointer()
                .text_color(rgb(t::TEXT_MUTED))
                .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
                .font(t::icon_font())
                .text_size(px(13.))
                .child(glyph)
                .tooltip(move |_, cx| sessions::tooltip(tip, cx))
        };
        div()
            .h(px(48.))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(t::SIDEBAR))
            .border_b_1()
            .border_color(rgb(t::HAIRLINE))
            .child(div().id("tabs").h_full().flex().overflow_x_scroll().children(tabs))
            .child(button("new-tab", icon::PLUS, "New tab  ⌘T").ml(px(4.)).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_tab(window, cx))))
            .child(div().flex_1())
            .child(button("split-right", icon::SPLIT_RIGHT, "Split right  ⌘D").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.split(Dir::Row, cx))))
            .child(
                button("split-down", icon::SPLIT_DOWN, "Split down  ⌘⇧D")
                    .mr(px(10.))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.split(Dir::Column, cx))),
            )
    }

    fn node_view(&self, node: &Node, focused: &str, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Pane(id) => self.pane_view(id, id == focused, cx),
            Node::Split { dir, children, sizes } => {
                let row = *dir == Dir::Row;
                let mut d = div().size_full().flex().when(!row, |d| d.flex_col());
                for (i, (child, share)) in children.iter().zip(sizes).enumerate() {
                    if i > 0 {
                        // A 5px gutter with a 1px line down its middle.
                        let line = div().bg(rgb(t::BORDER));
                        d = d.child(
                            div()
                                .flex_none()
                                .flex()
                                .justify_center()
                                .items_center()
                                .when(row, |g| g.w(px(5.)).h_full().child(line.w(px(1.)).h_full()))
                                .when(!row, |g| g.h(px(5.)).w_full().flex_col().child(div().bg(rgb(t::BORDER)).h(px(1.)).w_full())),
                        );
                    }
                    let mut cell = div().flex_basis(relative(0.)).min_w_0().min_h_0().overflow_hidden().flex();
                    cell.style().flex_grow = Some(*share);
                    d = d.child(cell.child(self.node_view(child, focused, cx)));
                }
                d.into_any_element()
            }
        }
    }

    fn pane_view(&self, id: &str, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(view) = self.term.views.get(id).cloned() else { return div().into_any_element() };
        let info = self.term.info(id);
        let name = info.map(|s| s.name.clone()).unwrap_or_default();
        let process = info.map(sessions::subline).unwrap_or_default();
        let (pick, close) = (id.to_string(), id.to_string());
        div()
            .id(SharedString::from(format!("pane-{id}")))
            .size_full()
            .flex()
            .flex_col()
            .border_1()
            .border_color(rgb(if focused { t::BORDER_STRONG } else { terminal::BG }))
            .child(
                div()
                    .id(SharedString::from(format!("pane-head-{id}")))
                    .h(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .bg(rgb(if focused { t::SURFACE } else { t::SIDEBAR }))
                    .border_b_1()
                    .border_color(rgb(t::HAIRLINE))
                    .child(div().flex_none().text_color(rgb(if focused { t::TEXT_STRONG } else { t::TEXT_MUTED })).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(terminal::FONT_FAMILY)
                            .text_size(px(11.))
                            .text_color(rgb(t::TEXT_DIM))
                            .child(process),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("pane-close-{id}")))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(rgb(t::TEXT_DIM))
                            .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
                            .font(t::icon_font())
                            .text_size(px(10.))
                            .child(icon::CLOSE)
                            .tooltip(|_, cx| sessions::tooltip("Close  ⌘W", cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.close_session(&close, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.focus_pane(&pick, cx))),
            )
            .child(div().flex_1().min_h_0().child(view))
            .into_any_element()
    }
}
