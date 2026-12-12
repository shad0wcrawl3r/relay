//! Relay on GPUI (design/gpui-migration.md). Step 2, the app frame: the
//! sidebar and routes of the Wails app, its shortcuts, toasts and the
//! notification inbox. The terminal runs here; Plane items load through
//! relay-core (Relay's Go backend, started as a child process) with their
//! description HTML drawn natively. Views not ported yet say which step
//! brings them. Without relay-core the Plane views show a fixture.

mod core;
mod html;
mod palette;
mod plane;
mod prefs;
mod settings;
mod shortcuts;
mod sidebar;
mod sessions;
mod terminal;
mod termhost;
mod theme;
mod timing;
mod toast;
mod ui;

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, KeyBinding, KeyDownEvent, Menu, MenuItem,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use std::sync::Arc;
use std::time::{Duration, Instant};

use terminal::TerminalView;
use theme as t;

actions!(relay, [Quit, CloseWindow, CloseSession, ToggleSidebar, OpenSettings, SyncNow, OpenPalette, ShowShortcuts, NewSession, NextSession, PrevSession]);

pub const SIDEBAR_WIDTH: f32 = 220.0;
pub const RAIL_WIDTH: f32 = 56.0;

/// The views, as App.tsx's Route.
#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    Attention,
    Project(String),
    Posts,
    Buffer,
    Timeline,
    Terminal,
    Settings,
}

impl Route {
    /// The view for a single key, when nothing is being typed into
    /// (lib/shortcuts.ts GO_KEYS).
    fn for_key(key: &str) -> Option<Route> {
        Some(match key {
            "e" => Route::Posts,
            "b" => Route::Buffer,
            "l" => Route::Timeline,
            "t" => Route::Terminal,
            _ => return None,
        })
    }
}

/// G then A within this long goes to Attention.
const CHORD: Duration = Duration::from_millis(1000);

/// What a Plane description looks like (TipTap HTML), checklist included.
pub const SAMPLE_ITEM_HTML: &str = r#"
<h2>Terminal feels slow</h2>
<p>Panes draw with the DOM renderer; switch to the <strong>WebGL renderer</strong> and attach with <code>connect()</code> before fonts load. See <a href="https://xtermjs.org/">xterm.js</a> and <mention-component entity_name="ashwin"></mention-component>.</p>
<ul data-type="taskList">
  <li data-checked="true" data-type="taskItem"><label><input type="checkbox" checked><span></span></label><div><p>Load the WebGL addon</p></div></li>
  <li data-checked="false" data-type="taskItem"><label><input type="checkbox"><span></span></label><div><p>Drop slow clients by <em>bytes</em>, not chunks</p></div></li>
  <li data-checked="false" data-type="taskItem"><label><input type="checkbox"><span></span></label><div><p>Repack the Nerd Font as <s>TTF</s> WOFF2</p></div></li>
</ul>
<h3>Notes</h3>
<ol>
  <li><p>Startup parses a 1.29 MB bundle.</p></li>
  <li><p>Keychain reads run one after another:</p>
    <ul><li><p>about 12 ms each on macOS</p></li><li><p>four before the window opens</p></li></ul>
  </li>
</ol>
<blockquote><p>Plane is the source of truth; Relay writes changes back.</p></blockquote>
<pre><code>go test ./internal/term
ok  	github.com/shad0wcrawl3r/relay/internal/term	3.108s</code></pre>
<hr>
<image-component src="https://example.invalid/x.png" alt="profile.png"></image-component>
<p>Unsafe bits are dropped: <a href="javascript:alert(1)">not a link</a><script>alert(1)</script></p>
"#;

pub struct Relay {
    route: Route,
    /// The sidebar shows icons only (⌘\).
    rail: bool,
    focus: FocusHandle,
    terminal: Option<Entity<TerminalView>>,
    terminal_error: Option<String>,
    /// relay-term-host, which owns the shells.
    term_host: Option<Arc<termhost::TermHost>>,
    /// A session asked for and not yet made.
    term_pending: Option<u64>,
    /// relay-term-host's sessions, oldest first.
    term_sessions: Vec<term_proto::Info>,
    /// Sessions the user closed that haven't ended yet; hidden, and removed
    /// once they exit.
    term_closing: std::collections::HashSet<String>,
    /// The first sessions list has come: from then on, no session left
    /// means an empty pane, not a new shell.
    term_started: bool,
    /// [terminal] CLOSE_ON_EXIT: a shell that exits is removed (a crashed
    /// one never is). On until Settings says otherwise.
    pub(crate) term_close_on_exit: bool,
    quit: QuitGuard,
    plane: PlaneView,
    toasts: toast::Toasts,
    inbox_open: bool,
    /// ⌘K, while open.
    palette: Option<palette::Palette>,
    /// The ⌘? sheet.
    shortcuts_open: bool,
    /// When G was pressed, for the G A chord.
    g_at: Option<Instant>,
    /// What was last saved, once the saved prefs have loaded; nothing is
    /// saved before then, so a launch can't overwrite them.
    saved: Option<prefs::Prefs>,
    /// The Settings form, once loaded.
    settings: Option<settings::SettingsView>,
    settings_loading: bool,
}

/// Plane data from relay-core, or the fixture without it.
struct PlaneView {
    core: Option<Arc<core::Core>>,
    core_error: Option<String>,
    snapshot: plane::Snapshot,
    /// A sync the user asked for is running.
    syncing: bool,
    /// The current route's items.
    rows: Vec<plane::Row>,
    selected: Option<plane::Row>,
    /// The open item's description; the fixture when there's no core.
    blocks: Vec<html::Block>,
    loading: bool,
    error: Option<String>,
}

/// The sessions to list: all but the ones the user closed.
fn visible(all: &[term_proto::Info], closing: &std::collections::HashSet<String>) -> Vec<term_proto::Info> {
    all.iter().filter(|s| !closing.contains(&s.id)).cloned().collect()
}

impl Relay {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (term_host, terminal, terminal_error) = match termhost::TermHost::connect() {
            Ok((host, events)) => {
                let host = Arc::new(host);
                let view = TerminalView::new(host.clone(), window, cx);
                cx.subscribe(&view, |this, view, _: &terminal::Restart, cx| {
                    // The ended session goes; a new one with its name takes over.
                    let Some(id) = view.read(cx).id.clone() else { return };
                    let name = this.term_sessions.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_default();
                    this.term_closing.insert(id.clone());
                    if let Some(h) = &this.term_host {
                        let _ = h.kill(&id);
                    }
                    this.new_session_named(name, cx);
                })
                .detach();
                Self::watch_terminal(events, cx);
                (Some(host), Some(view), None)
            }
            Err(e) => (None, None, Some(format!("{e:#}"))),
        };
        // RELAY_SPIKE_TAB=item opens on Attention (for screenshots).
        let route = match std::env::var("RELAY_SPIKE_TAB").as_deref() {
            Ok("item") => Route::Attention,
            _ => Route::Terminal,
        };
        let empty = |core, core_error, blocks, loading| PlaneView {
            core,
            core_error,
            snapshot: Default::default(),
            syncing: false,
            rows: vec![],
            selected: None,
            blocks,
            loading,
            error: None,
        };
        let plane = match core::Core::start() {
            Ok((core, events)) => {
                Self::watch(core.clone(), events, cx);
                let get = core.get::<serde_json::Value>("SettingsService.Get", vec![]);
                cx.spawn(async move |this, cx| {
                    if let Ok(v) = get.await {
                        this.update(cx, |this, _| this.apply_terminal_settings(&v)).ok();
                    }
                })
                .detach();
                empty(Some(core), None, vec![], true)
            }
            Err(e) => empty(None, Some(format!("{e:#}")), html::parse(SAMPLE_ITEM_HTML), false),
        };
        // "Synced 3m ago" moves on by itself.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(30)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        // Quitting (⌘Q, the menu, closing the window) ends the shells; a
        // crash doesn't call this, so they survive one.
        cx.on_app_quit(|this: &mut Relay, _| {
            if let Some(h) = &this.term_host {
                h.shutdown();
            }
            async {}
        })
        .detach();
        let mut relay = Self {
            route: Route::Terminal,
            rail: false,
            focus: cx.focus_handle(),
            terminal,
            terminal_error,
            term_host,
            term_pending: None,
            term_sessions: vec![],
            term_closing: Default::default(),
            term_started: false,
            term_close_on_exit: true,
            quit: QuitGuard::default(),
            plane,
            toasts: Default::default(),
            inbox_open: false,
            palette: None,
            shortcuts_open: false,
            g_at: None,
            saved: None,
            settings: None,
            settings_loading: false,
        };
        relay.go(route, window, cx);
        // The saved view and sidebar, unless RELAY_SPIKE_TAB picked one.
        if let Some(core) = relay.plane.core.clone() {
            let forced = std::env::var_os("RELAY_SPIKE_TAB").is_some();
            let get = core.get::<prefs::Prefs>("PrefsService.Get", vec![]);
            let handle = window.window_handle();
            cx.spawn(async move |this, cx| {
                let saved = get.await.unwrap_or_default();
                cx.update_window(handle, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.rail = saved.rail;
                        if let (false, Some(r)) = (forced, saved.route()) {
                            this.go(r, window, cx);
                        }
                        this.saved = Some(saved);
                        this.save_prefs(cx);
                    })
                })
                .ok();
            })
            .detach();
        }
        // RELAY_SPIKE_PALETTE=1 opens ⌘K at launch (for screenshots).
        if std::env::var_os("RELAY_SPIKE_PALETTE").is_some() {
            relay.open_palette(window, cx);
        }
        relay
    }

    /// Routes relay-term-host's events to the pane. On the first sessions
    /// list it reattaches to a live shell (one the last run left, after a
    /// crash) or makes a new one.
    fn watch_terminal(events: async_channel::Receiver<termhost::HostEvent>, cx: &mut Context<Self>) {
        use termhost::HostEvent;
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = events.recv().await {
                let alive = this.update(cx, |this, cx| {
                    let Some(view) = this.terminal.clone() else { return };
                    match ev {
                        HostEvent::Sessions(list) => this.sessions_changed(list, cx),
                        HostEvent::Created { req, info } if this.term_pending == Some(req) => {
                            this.term_pending = None;
                            view.update(cx, |v, cx| v.show(info.id, cx));
                        }
                        HostEvent::Created { .. } => {}
                        HostEvent::Output { id, data } | HostEvent::Snapshot { id, data } => {
                            view.update(cx, |v, cx| {
                                if v.id.as_deref() == Some(id.as_str()) {
                                    v.feed(&data, cx);
                                }
                            });
                        }
                        HostEvent::Error(e) => {
                            this.term_pending = None;
                            this.toast(format!("Terminal: {e}"), true, true, cx);
                        }
                        HostEvent::Closed => {
                            this.terminal_error = Some("relay-term-host stopped. Restart Relay to get your terminal back.".into());
                            this.terminal = None;
                            this.term_host = None;
                            cx.notify();
                        }
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The sessions that are listed: not ones being closed.
    fn visible_sessions(&self) -> Vec<term_proto::Info> {
        visible(&self.term_sessions, &self.term_closing)
    }

    fn shown_session(&self, cx: &App) -> Option<String> {
        self.terminal.as_ref().and_then(|v| v.read(cx).id.clone())
    }

    /// A new sessions list. A closed session is removed once it ends, and
    /// one whose shell exited by itself when the setting says so; a crashed
    /// one stays with its output. The pane stays on its session, or moves to
    /// the nearest live one when that went, or empties when none is left.
    /// At launch it reattaches to a live shell (after a crash) or starts one.
    fn sessions_changed(&mut self, list: Vec<term_proto::Info>, cx: &mut Context<Self>) {
        use term_proto::Status;
        let Some(view) = self.terminal.clone() else { return };
        let old_visible = self.visible_sessions();
        let close_on_exit = self.term_close_on_exit;
        let gone: Vec<String> = list
            .iter()
            .filter(|s| s.status == Status::Exited && (self.term_closing.contains(&s.id) || sessions::remove_when_ended(s, close_on_exit)))
            .map(|s| s.id.clone())
            .collect();
        if let Some(h) = &self.term_host {
            for id in &gone {
                let _ = h.kill(id);
            }
        }
        // Hidden now; the host's next list won't have them.
        self.term_closing.extend(gone);
        self.term_closing.retain(|id| list.iter().any(|s| &s.id == id));
        self.term_sessions = list;
        let visible = self.visible_sessions();
        let shown = view.read(cx).id.clone();
        let shown_live = shown.as_ref().is_some_and(|id| visible.iter().any(|s| &s.id == id));
        if let Some(s) = shown.as_ref().and_then(|id| visible.iter().find(|s| &s.id == id)) {
            let why = sessions::ended(s);
            view.update(cx, |v, cx| {
                if v.ended != why {
                    v.ended = why;
                    cx.notify();
                }
            });
        }
        if !shown_live && self.term_pending.is_none() {
            match sessions::next_to_show(&old_visible, &visible, shown.as_deref()) {
                Some(id) => view.update(cx, |v, cx| v.show(id, cx)),
                None if !self.term_started => self.new_session(cx),
                None => view.update(cx, |v, cx| v.clear(cx)),
            }
        }
        self.term_started = true;
        cx.notify();
    }

    fn show_session(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.terminal.clone() {
            if view.read(cx).id.as_deref() != Some(id.as_str()) {
                view.update(cx, |v, cx| v.show(id, cx));
            }
            view.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// Closes a session: hidden at once, hung up, removed once it ends.
    fn close_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = self.term_host.clone() else { return };
        let before = self.visible_sessions();
        self.term_closing.insert(id.to_string());
        let _ = h.kill(id);
        // Move the pane off it now rather than when the host confirms.
        if self.shown_session(cx).as_deref() == Some(id) {
            match sessions::next_to_show(&before, &self.visible_sessions(), Some(id)) {
                Some(next) => self.show_session(next, window, cx),
                None => {
                    if let Some(v) = &self.terminal {
                        v.update(cx, |v, cx| v.clear(cx));
                    }
                    self.focus.focus(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// ⌘W: closes the session on screen. Only in the terminal, so it can't
    /// close the window (and quit Relay) by surprise elsewhere.
    fn close_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        if let Some(id) = self.shown_session(cx) {
            self.close_session(&id, window, cx);
        }
    }

    /// ⌘T: a new session, shown in the terminal.
    fn new_session_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            self.go(Route::Terminal, window, cx);
        }
        self.new_session(cx);
    }

    fn step_session(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Terminal {
            return;
        }
        if let Some(id) = sessions::step(&self.visible_sessions(), self.shown_session(cx).as_deref(), by) {
            self.show_session(id, window, cx);
        }
    }

    fn new_session(&mut self, cx: &mut Context<Self>) {
        self.new_session_named(String::new(), cx);
    }

    /// Settings the terminal follows, from SettingsService.Get or Save.
    pub(crate) fn apply_terminal_settings(&mut self, v: &serde_json::Value) {
        if let Some(on) = v.get("terminalCloseOnExit").and_then(serde_json::Value::as_bool) {
            self.term_close_on_exit = on;
        }
    }

    fn new_session_named(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(host) = &self.term_host else { return };
        let shell_opts = term_proto::Options { name, ..Default::default() };
        match host.create(shell_opts) {
            Ok(req) => self.term_pending = Some(req),
            Err(e) => self.toast(format!("Couldn't start a shell: {e:#}"), true, true, cx),
        }
    }

    /// Loads the snapshot, then follows "plane:snapshot" events.
    fn watch(core: Arc<core::Core>, events: async_channel::Receiver<core::Event>, cx: &mut Context<Self>) {
        let first = core.get::<plane::Snapshot>("PlaneService.Snapshot", vec![]);
        cx.spawn(async move |this, cx| {
            let snap = first.await;
            crate::timing::mark("plane snapshot");
            let ok = this.update(cx, |this, cx| {
                match snap {
                    Ok(s) => this.set_snapshot(s, cx),
                    Err(e) => this.plane.error = Some(format!("{e:#}")),
                }
                this.plane.loading = false;
                cx.notify();
            });
            if ok.is_err() {
                return;
            }
            while let Ok(ev) = events.recv().await {
                let snap = match ev.name.as_str() {
                    "plane:snapshot" => serde_json::from_value::<plane::Snapshot>(ev.data).ok(),
                    _ => None,
                };
                let Some(snap) = snap else { continue };
                if this.update(cx, |this, cx| this.set_snapshot(snap, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn set_snapshot(&mut self, snap: plane::Snapshot, cx: &mut Context<Self>) {
        // A sync that newly fails says so once; the sidebar keeps showing it.
        if !snap.error.is_empty() && snap.error != self.plane.snapshot.error {
            self.toast(format!("Plane sync failed: {}", snap.error), true, true, cx);
        }
        self.plane.snapshot = snap;
        self.refresh_rows();
        cx.notify();
    }

    /// Recomputes the route's rows, keeping the open item if it's still there.
    fn refresh_rows(&mut self) {
        let snap = &self.plane.snapshot;
        self.plane.rows = match &self.route {
            Route::Attention => snap.attention_rows(&plane::today()),
            Route::Project(id) => snap.rows(Some(id)),
            _ => vec![],
        };
        if let Some(sel) = &self.plane.selected {
            match self.plane.rows.iter().find(|r| r.item.id == sel.item.id) {
                Some(r) => self.plane.selected = Some(r.clone()),
                None if self.plane.core.is_some() => {
                    self.plane.selected = None;
                    self.plane.blocks.clear();
                }
                None => {}
            }
        }
    }

    fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != route {
            self.route = route;
            self.refresh_rows();
        }
        self.inbox_open = false;
        match (&self.route, &self.terminal) {
            (Route::Terminal, Some(term)) => term.read(cx).focus_handle(cx).focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
        if self.route == Route::Settings {
            self.load_settings(window, cx);
        }
        self.save_prefs(cx);
        cx.notify();
    }

    fn toggle_rail(&mut self, cx: &mut Context<Self>) {
        self.rail = !self.rail;
        self.save_prefs(cx);
        cx.notify();
    }

    /// Saves the view and sidebar when they changed. Failures only cost the
    /// next launch its view, so they aren't shown.
    fn save_prefs(&mut self, cx: &mut Context<Self>) {
        let (Some(saved), Some(core)) = (&self.saved, &self.plane.core) else { return };
        let now = prefs::Prefs::new(&self.route, self.rail);
        if *saved == now {
            return;
        }
        let call = core.call("PrefsService.Set", vec![serde_json::to_value(&now).unwrap_or_default()]);
        self.saved = Some(now);
        cx.background_executor().spawn(async move { call.await.ok() }).detach();
    }

    /// The projects as the sidebar lists them (1…9 follow this order).
    fn projects(&self) -> &[plane::Project] {
        &self.plane.snapshot.projects
    }

    fn sync_now(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        if self.plane.syncing || !self.plane.snapshot.connected {
            return;
        }
        self.plane.syncing = true;
        cx.notify();
        let call = core.get::<plane::Snapshot>("PlaneService.SyncNow", vec![]);
        cx.spawn(async move |this, cx| {
            let snap = call.await;
            this.update(cx, |this, cx| {
                this.plane.syncing = false;
                match snap {
                    Ok(s) => this.set_snapshot(s, cx),
                    Err(e) => this.toast(format!("Couldn't sync: {e:#}"), true, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows a toast; see toast::Toasts::push for `keep`.
    fn toast(&mut self, text: impl Into<String>, error: bool, keep: bool, cx: &mut Context<Self>) {
        let life = self.toasts.push(text, error, keep, Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(life).await;
            this.update(cx, |this, cx| {
                if this.toasts.prune(Instant::now()) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens or closes the ⌘? sheet. The frame takes focus while it's open
    /// so Escape reaches it, not the shell.
    fn set_shortcuts(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.shortcuts_open = open;
        if open {
            self.palette = None;
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            let route = self.route.clone();
            self.go(route, window, cx);
        }
    }

    /// Single-key navigation, when nothing is being typed into: the terminal
    /// takes every key it can send, so these only reach here elsewhere.
    fn go_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        if m.platform || m.control || m.alt || m.function || event.is_held {
            return;
        }
        // Only when the frame itself has focus: not the terminal, an input
        // or the palette.
        if !self.focus.is_focused(window) {
            return;
        }
        if self.shortcuts_open {
            if ks.key == "escape" {
                cx.stop_propagation();
                self.set_shortcuts(false, window, cx);
            }
            return;
        }
        let now = Instant::now();
        let chord = self.g_at.take().is_some_and(|at| now.duration_since(at) < CHORD);
        let key = ks.key.as_str();
        let route = match key {
            "a" if chord => Some(Route::Attention),
            "g" if !m.shift => {
                self.g_at = Some(now);
                None
            }
            _ if m.shift => None,
            k if k.len() == 1 && ("1"..="9").contains(&k) && self.plane.snapshot.boards_on() => {
                let i = k.parse::<usize>().unwrap() - 1;
                self.projects().get(i).map(|p| Route::Project(p.id.clone()))
            }
            k => Route::for_key(k),
        };
        if let Some(r) = route {
            cx.stop_propagation();
            self.go(r, window, cx);
        }
    }

    fn open(&mut self, row: plane::Row, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let detail = core.get::<plane::Detail>(
            "PlaneService.Detail",
            vec![row.item.project_id.clone().into(), row.item.id.clone().into()],
        );
        self.plane.selected = Some(row);
        self.plane.blocks.clear();
        self.plane.loading = true;
        self.plane.error = None;
        cx.spawn(async move |this, cx| {
            let detail = detail.await;
            this.update(cx, |this, cx| {
                this.plane.loading = false;
                match detail {
                    Ok(d) => this.plane.blocks = html::parse(&d.description_html),
                    Err(e) => this.plane.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Ticks a checklist item. Go re-reads the description from Plane and
    /// flips only that item, as in the Wails app; on failure the box goes back.
    fn toggle(&mut self, index: usize, checked: bool, cx: &mut Context<Self>) {
        html::set_task(&mut self.plane.blocks, index, checked);
        cx.notify();
        let (Some(core), Some(row)) = (self.plane.core.clone(), self.plane.selected.clone()) else { return };
        let call = core.call(
            "PlaneService.SetTask",
            vec![row.item.project_id.into(), row.item.id.into(), index.into(), checked.into()],
        );
        cx.spawn(async move |this, cx| {
            if let Err(e) = call.await {
                this.update(cx, |this, cx| {
                    html::set_task(&mut this.plane.blocks, index, !checked);
                    // Not kept in the inbox: it names the item.
                    this.toast(format!("Couldn't update the checklist: {e:#}"), true, false, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// A view that hasn't moved to GPUI yet.
    fn placeholder(&self, title: &str, step: &str) -> gpui::Div {
        div().size_full().flex().items_center().justify_center().child(
            div()
                .max_w(px(420.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(20.))
                .rounded(px(t::R_DIALOG))
                .border_1()
                .border_color(rgb(t::BORDER))
                .bg(rgb(t::SURFACE))
                .child(div().text_color(rgb(t::TEXT_STRONG)).text_size(px(15.)).child(title.to_string()))
                .child(div().text_color(rgb(t::TEXT_MUTED)).child(format!(
                    "Not in the native app yet: {step} brings it (design/gpui-migration.md §5). Use the Relay app for now."
                ))),
        )
    }

    fn item_view(&self, title: String, empty: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = &self.plane;
        let list = div()
            .id("items")
            .w(px(320.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(rgb(t::BORDER))
            .py(px(6.))
            .child(
                div()
                    .px(px(18.))
                    .pt(px(6.))
                    .pb(px(8.))
                    .text_color(rgb(t::TEXT_STRONG))
                    .text_size(px(14.))
                    .child(title),
            )
            .when_some(p.core_error.as_ref(), |d, e| {
                d.child(div().p(px(12.)).text_color(rgb(t::DANGER)).text_size(px(12.)).child(format!(
                    "relay-core isn't running, so this is sample data. Build it with\n`go build -tags core -o native/target/debug/relay-core .`\n\n{e}"
                )))
            })
            .when(p.core.is_some() && p.rows.is_empty(), |d| {
                let msg = if p.loading {
                    "Loading…".to_string()
                } else if !p.snapshot.boards_on() {
                    "Plane isn't connected. Connect it in the Relay app first.".to_string()
                } else {
                    empty.to_string()
                };
                d.child(div().px(px(18.)).py(px(6.)).text_color(rgb(t::TEXT_DIM)).child(msg))
            })
            .children(p.rows.iter().enumerate().map(|(i, row)| {
                let active = p.selected.as_ref().is_some_and(|s| s.item.id == row.item.id);
                let open = row.clone();
                div()
                    .id(("row", i))
                    .px(px(12.))
                    .py(px(7.))
                    .mx(px(6.))
                    .rounded(px(t::R_BUTTON))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(t::NAV_ACTIVE)))
                    .when(!active, |d| d.hover(|d| d.bg(rgb(t::NAV_HOVER))))
                    .on_click(cx.listener(move |this, _, _, cx| this.open(open.clone(), cx)))
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(rgb(row.state.color())))
                    .child(div().flex_none().w(px(76.)).text_color(rgb(t::TEXT_DIM)).text_size(px(12.)).child(row.item.key.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(rgb(t::TEXT))
                            .child(row.item.name.clone()),
                    )
            }));

        let header = match &p.selected {
            Some(row) => {
                let done = count(&p.blocks, true);
                let total = count(&p.blocks, false);
                let mut h = format!("{} · {}", row.item.key, row.state.name);
                if total > 0 {
                    h += &format!(" · checklist {done}/{total}");
                }
                if p.snapshot.cached {
                    h += " · saved data, read-only until the first sync";
                }
                Some((h, row.item.name.clone()))
            }
            None if p.core.is_none() => Some(("Sample item (no relay-core)".into(), String::new())),
            None => None,
        };
        let detail = div()
            .id("item")
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .p(px(28.))
            .text_color(rgb(html::TEXT_COLOR))
            .text_size(px(14.))
            .line_height(px(21.))
            .child(
                div()
                    .max_w(px(720.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .when_some(header, |d, (meta, title)| {
                        d.child(div().text_color(rgb(t::TEXT_DIM)).text_size(px(12.)).child(meta)).when(!title.is_empty(), |d| {
                            d.child(div().text_size(px(20.)).line_height(px(28.)).text_color(rgb(t::TEXT_STRONG)).child(title))
                        })
                    })
                    .when_some(p.error.as_ref(), |d, e| d.child(div().text_color(rgb(t::DANGER)).child(e.clone())))
                    .when(p.loading && p.selected.is_some(), |d| d.child(div().text_color(rgb(t::TEXT_DIM)).child("Loading…")))
                    .when(p.selected.is_none() && p.core.is_some() && !p.rows.is_empty(), |d| {
                        d.child(div().text_color(rgb(t::TEXT_DIM)).child("Pick an item."))
                    })
                    .child(html::render(&p.blocks, "desc", cx, |this: &mut Relay, index, value, _, cx| {
                        this.toggle(index, value, cx);
                    })),
            );
        div().flex().size_full().child(list).child(detail)
    }

    fn main_view(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        match &self.route {
            Route::Terminal => match (&self.terminal, &self.terminal_error) {
                (Some(term), _) => {
                    let shown = term.read(cx).id.clone();
                    div()
                        .flex()
                        .size_full()
                        .child(self.sessions_view(shown.as_deref(), cx))
                        .child(match shown {
                            Some(_) => div().flex_1().h_full().min_w_0().child(term.clone()),
                            None => div()
                                .flex_1()
                                .h_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(6.))
                                .bg(rgb(terminal::BG))
                                .child(div().text_color(rgb(t::TEXT)).child("No sessions"))
                                .child(div().text_color(rgb(t::TEXT_DIM)).child("Press ⌘T or + for a new one.")),
                        })
                        .into_any_element()
                }
                (None, e) => div()
                    .p(px(20.))
                    .text_color(rgb(t::DANGER))
                    .child(format!("Terminal failed to start: {}", e.clone().unwrap_or_default()))
                    .into_any_element(),
            },
            Route::Attention => self.item_view("Attention".into(), "Nothing needs you right now.", cx).into_any_element(),
            Route::Project(id) => match self.projects().iter().find(|p| &p.id == id) {
                Some(p) if p.locked => self
                    .placeholder(&format!("{} is locked", p.name), "unlocking (step 4)")
                    .into_any_element(),
                Some(p) => self.item_view(p.name.clone(), "No items.", cx).into_any_element(),
                None => self.placeholder("Project not found", "a later sync").into_any_element(),
            },
            Route::Posts => self.placeholder("Posts", "step 5, the editor and Dev.to,").into_any_element(),
            Route::Buffer => self.placeholder("Buffer", "step 6").into_any_element(),
            Route::Timeline => self.placeholder("Timeline", "step 6").into_any_element(),
            Route::Settings => self.settings_page(cx),
        }
    }

    fn toasts_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .absolute()
            .top(px(12.))
            .right(px(12.))
            .w(px(340.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(self.toasts.shown.iter().map(|toast| {
                let id = toast.id;
                div()
                    .id(("toast", id as usize))
                    .flex()
                    .gap(px(10.))
                    .items_start()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(t::R_CARD))
                    .bg(rgb(t::SURFACE))
                    .border_1()
                    .border_color(rgb(if toast.error { 0x7f1d1d } else { t::BORDER_STRONG }))
                    .text_color(rgb(if toast.error { 0xfca5a5 } else { t::TEXT }))
                    .child(div().flex_1().min_w_0().child(toast.text.clone()))
                    .child(
                        div()
                            .id(("toast-close", id as usize))
                            .cursor_pointer()
                            .font(t::icon_font())
                            .text_color(rgb(t::TEXT_DIM))
                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                            .child(t::icon::CLOSE)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toasts.dismiss(id);
                                cx.notify();
                            })),
                    )
            }))
    }
}

/// ⌘Q quits only when held for a second or pressed twice, so a stray tap
/// doesn't kill running shells. macOS doesn't reliably send key-up for ⌘
/// combinations, so a hold is seen through key repeats instead.
#[derive(Default)]
struct QuitGuard {
    /// When the current press began (the first, non-repeat key down).
    pressed: Option<Instant>,
    /// Hint shown until then.
    hint_until: Option<Instant>,
}

const QUIT_HOLD: Duration = Duration::from_secs(1);
const QUIT_AGAIN: Duration = Duration::from_millis(1000);
const QUIT_HINT: Duration = Duration::from_millis(1500);

impl QuitGuard {
    /// Returns true when this key down should quit.
    fn key_down(&mut self, held: bool, now: Instant) -> bool {
        match (held, self.pressed) {
            // Key repeat: quit once held long enough.
            (true, Some(start)) => now.duration_since(start) >= QUIT_HOLD,
            (true, None) => false,
            // A fresh press soon after the last one.
            (false, Some(start)) if now.duration_since(start) < QUIT_AGAIN => true,
            (false, _) => {
                self.pressed = Some(now);
                self.hint_until = Some(now + QUIT_HINT);
                false
            }
        }
    }

    fn hint_visible(&self, now: Instant) -> bool {
        self.hint_until.is_some_and(|t| now < t)
    }
}

fn count(blocks: &[html::Block], only_checked: bool) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            html::Block::Task { checked, body, .. } => usize::from(!only_checked || *checked) + count(body, only_checked),
            html::Block::List { items, .. } => items.iter().map(|i| count(i, only_checked)).sum(),
            html::Block::Quote(inner) => count(inner, only_checked),
            _ => 0,
        })
        .sum()
}

impl Relay {
    fn quit_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        if ks.key != "q" || !m.platform || m.control || m.alt || m.shift {
            return;
        }
        cx.stop_propagation();
        if self.quit.key_down(event.is_held, Instant::now()) {
            cx.quit();
            return;
        }
        if !event.is_held {
            cx.notify();
            // Hide the hint when it expires.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(QUIT_HINT).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }
}

impl Render for Relay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        timing::mark("first frame");
        if let Some(term) = &self.terminal {
            // Both sidebars and their 1px borders.
            let left = if self.rail { RAIL_WIDTH } else { SIDEBAR_WIDTH } + 1. + sessions::SESSIONS_WIDTH + 1.;
            term.update(cx, |v, _| v.left = left);
        }
        div()
            .track_focus(&self.focus)
            .key_context("Relay")
            .on_action(|_: &CloseWindow, window: &mut Window, _: &mut App| window.remove_window())
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_rail(cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.go(Route::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &SyncNow, _, cx| this.sync_now(cx)))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| {
                this.shortcuts_open = false;
                this.open_palette(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| this.set_shortcuts(!this.shortcuts_open, window, cx)))
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_session_here(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSession, window, cx| this.close_shown(window, cx)))
            .on_action(cx.listener(|this, _: &NextSession, window, cx| this.step_session(1, window, cx)))
            .on_action(cx.listener(|this, _: &PrevSession, window, cx| this.step_session(-1, window, cx)))
            .capture_key_down(cx.listener(Self::quit_key))
            .on_key_down(cx.listener(Self::go_key))
            .relative()
            .flex()
            .size_full()
            .bg(rgb(t::BG))
            .font_family(t::UI_FONT)
            .text_size(px(13.))
            .text_color(rgb(t::TEXT))
            .child(self.sidebar(cx))
            .child(div().flex_1().h_full().overflow_hidden().child(self.main_view(cx)))
            .when(self.inbox_open, |d| d.child(self.inbox_view(cx)))
            .children(self.palette_view(cx))
            .children(self.shortcuts_view(cx))
            .child(self.toasts_view(cx))
            .when(self.quit.hint_visible(Instant::now()), |d| {
                d.child(
                    div().absolute().bottom(px(24.)).left_0().right_0().flex().justify_center().child(
                        div()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(t::R_CARD))
                            .bg(rgb(t::BORDER))
                            .border_1()
                            .border_color(rgb(t::BORDER_STRONG))
                            .text_color(rgb(t::TEXT))
                            .child("Hold ⌘Q or press it again to quit"),
                    ),
                )
            })
    }
}

/// Fallback fonts are looked up by name through CoreText, which doesn't see
/// fonts GPUI loaded from memory. Register the font for this process too.
#[cfg(target_os = "macos")]
fn register_with_core_text(bytes: &'static [u8]) {
    use core_graphics::data_provider::CGDataProvider;
    use core_graphics::font::CGFont;
    use core_graphics::sys::CGFontRef;
    use foreign_types::ForeignType;

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterGraphicsFont(font: CGFontRef, error: *mut *const std::ffi::c_void) -> bool;
    }
    let provider = unsafe { CGDataProvider::from_slice(bytes) };
    if let Ok(font) = CGFont::from_data_provider(provider) {
        unsafe { CTFontManagerRegisterGraphicsFont(font.as_ptr(), std::ptr::null_mut()) };
    }
}

fn main() {
    timing::mark("main");
    application().run(|cx: &mut App| {
        // Prompt and file-type icons (Powerline, Nerd Font glyphs) come from
        // here; the terminal lists it as a fallback after the text font, and
        // the sidebar draws its icons with it.
        cx.text_system()
            .add_fonts(vec![std::borrow::Cow::Borrowed(terminal::SYMBOLS_FONT)])
            .expect("load symbols font");
        // ⌘Q is handled by Relay::quit_key (hold or press twice), so it is
        // deliberately not bound: a binding would also become the menu item's
        // key equivalent and quit on a single tap.
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([
            KeyBinding::new("cmd-w", CloseSession, None),
            KeyBinding::new("cmd-shift-w", CloseWindow, None),
            KeyBinding::new("cmd-\\", ToggleSidebar, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-r", SyncNow, None),
            KeyBinding::new("cmd-k", OpenPalette, None),
            KeyBinding::new("cmd-?", ShowShortcuts, None),
            KeyBinding::new("cmd-shift-/", ShowShortcuts, None),
            KeyBinding::new("cmd-t", NewSession, None),
            KeyBinding::new("cmd-shift-]", NextSession, None),
            KeyBinding::new("cmd-shift-[", PrevSession, None),
        ]);
        ui::input::bind_keys(cx);
        cx.set_menus(vec![
            Menu {
                name: "Relay".into(),
                items: vec![MenuItem::action("Settings…", OpenSettings), MenuItem::separator(), MenuItem::action("Quit Relay", Quit)],
                disabled: false,
            },
            Menu {
                name: "View".into(),
                items: vec![
                    MenuItem::action("Quick Capture and Go To…", OpenPalette),
                    MenuItem::action("Keyboard Shortcuts", ShowShortcuts),
                    MenuItem::action("Show or Hide the Sidebar", ToggleSidebar),
                    MenuItem::action("Sync with Plane", SyncNow),
                ],
                disabled: false,
            },
        ]);
        #[cfg(target_os = "macos")]
        register_with_core_text(terminal::SYMBOLS_FONT);
        let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // A standard macOS title bar.
                titlebar: Some(TitlebarOptions {
                    title: Some("Relay (GPUI spike)".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Relay::new(window, cx)),
        )
        .detach_and_log_err(cx);
        // One window: closing it ends the app (and its shell).
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_needs_hold_or_second_press() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);

        // A single tap does nothing.
        let mut g = QuitGuard::default();
        assert!(!g.key_down(false, t0));
        // Held: repeats before a second don't quit, after one do.
        assert!(!g.key_down(true, ms(500)));
        assert!(g.key_down(true, ms(1000)));

        // Pressed twice within a second quits.
        let mut g = QuitGuard::default();
        assert!(!g.key_down(false, t0));
        assert!(g.key_down(false, ms(400)));

        // Two taps far apart don't.
        let mut g = QuitGuard::default();
        assert!(!g.key_down(false, t0));
        assert!(!g.key_down(false, ms(3000)));
        assert!(g.key_down(false, ms(3200)));
    }
}
