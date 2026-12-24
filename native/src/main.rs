//! Relay on GPUI (design/gpui-migration.md). Step 2, the app frame: the
//! sidebar and routes of the Wails app, its shortcuts, toasts and the
//! notification inbox. The terminal runs here; Plane items load through
//! relay-core (Relay's Go backend, started as a child process) with their
//! description HTML drawn natively. Views not ported yet say which step
//! brings them. Without relay-core the Plane views show a fixture.

mod about_view;
mod ai_form;
mod transfer_view;
mod plugin_store;
mod buffer_app;
mod buffer_view;
mod promote_view;
mod promotions_view;
mod post_meta;
mod timeline_view;
mod calendar_view;
mod core;
mod guide_plane;
mod guide_view;
mod html;
mod insights_view;
mod leak_guard;
mod palette;
mod plugin_host;
mod plugin_page;
mod plugin_settings;
mod plugin_view;
mod plugins;
mod plane;
mod posts_view;
mod prefs;
mod quit;
mod settings;
mod settings_publishing;
mod settings_privacy;
mod ship_view;
mod shortcuts;
mod sidebar;
mod sessions;
mod layout;
mod terminal;
mod workspace;
mod termhost;
mod theme;
mod timing;
mod toast;
mod ui;

use gpui::{
    App, Bounds, Context, FocusHandle, KeyBinding, KeyDownEvent, Menu, MenuItem,
    Animation, AnimationExt, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use std::sync::Arc;
use std::time::{Duration, Instant};

use theme as t;

actions!(relay, [Quit, CloseWindow, ToggleSidebar, OpenSettings, SyncNow, OpenPalette, ShowShortcuts]);
actions!(terminal, [NewSession, NextSession, PrevSession, NewTab, SplitRight, SplitDown, ClosePane, NextTab, PrevTab, NextPane, PrevPane]);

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
    /// The terminal: relay-term-host, tabs, panes.
    term: workspace::Workspace,
    quit: QuitGuard,
    plane: PlaneView,
    toasts: toast::Toasts,
    inbox_open: bool,
    /// ⌘K, while open.
    palette: Option<palette::Palette>,
    /// The setup guide, while open.
    guide: Option<guide_view::Guide>,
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
    /// The Settings section shown (settings::SETTINGS_TABS).
    settings_tab: &'static str,
    /// Settings → About, once opened.
    about: Option<about_view::About>,
    /// What's new, shown once after an update.
    whats_new: Option<about_view::WhatsNew>,
    /// Settings export and import.
    transfer: transfer_view::Transfer,
    /// Installing from the plugin index.
    store: plugin_store::Store,
    /// Plugins turned off, their links and the flow editor's layout; None
    /// until the saved state has loaded, so a launch can't overwrite it.
    plugin_state: Option<plugins::State>,
    /// The saved state couldn't be read, so installed plugins have no hash
    /// record to be checked against: none may be turned on.
    plugin_state_unreadable: bool,
    /// The flow editor's drag.
    flow: plugin_view::Editor,
    /// Installed plugins that are running.
    plugin_host: plugin_host::Running,
    /// Plugins' settings forms.
    plugin_forms: plugin_settings::Forms,
    /// Posts, once opened.
    posts: Option<posts_view::PostsView>,
    buffer: Option<buffer_view::BufferView>,
    /// Whether Buffer is signed in, from the plugin's cache, before its tab opens.
    buffer_signed_in: Option<bool>,
    /// The sidebar's Needs action group is open.
    signin_open: bool,
    /// Known before their views open, for Needs action: the Dev.to key is
    /// missing (PostService.List's noKey), and macOS's calendar access.
    devto_key_missing: Option<bool>,
    calendar_access: Option<String>,
    /// Sidebar views a plugin change touched, marked until opened.
    changed_views: std::collections::BTreeSet<&'static str>,
    /// Plugins' own Settings tabs (plugin_page.rs).
    plugin_pages: plugin_page::Pages,
    timeline: Option<timeline_view::TimelineView>,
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
    /// Attention's "Ready to write about": finished this week, in no post yet.
    ready: Vec<plane::ReadyItem>,
    /// The posts linked to the open item.
    linked: Vec<plane::LinkedPost>,
}

impl Relay {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let term = Self::connect_terminal(cx);
        // RELAY_SPIKE_TAB=item opens on Attention, =settings on Settings, =posts on Posts (for screenshots).
        let route = match std::env::var("RELAY_SPIKE_TAB").as_deref() {
            Ok("item") => Route::Attention,
            Ok("settings") => Route::Settings,
            Ok("posts") => Route::Posts,
            Ok("buffer") => Route::Buffer,
            Ok("timeline") => Route::Timeline,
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
            ready: vec![],
            linked: vec![],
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
        // Quitting (⌘Q, the menu, closing the window) saves the open post
        // and ends the shells; a crash doesn't call this, so they survive one.
        let view = cx.entity();
        quit::on_quit(cx, view, |this: &mut Relay, cx| {
            let save = this.save_post_on_quit(cx);
            if let Some(h) = &this.term.host {
                h.shutdown();
            }
            save
        });
        let mut relay = Self {
            route: Route::Terminal,
            rail: false,
            focus: cx.focus_handle(),
            term,
            quit: QuitGuard::default(),
            plane,
            toasts: Default::default(),
            inbox_open: false,
            palette: None,
            guide: None,
            shortcuts_open: false,
            g_at: None,
            saved: None,
            settings: None,
            settings_loading: false,
            settings_tab: settings::SETTINGS_TABS[0],
            about: None,
            whats_new: None,
            transfer: Default::default(),
            store: Default::default(),
            plugin_state: None,
            plugin_state_unreadable: false,
            flow: Default::default(),
            plugin_host: Default::default(),
            plugin_forms: Default::default(),
            posts: None,
            buffer: None,
            buffer_signed_in: None,
            signin_open: false,
            devto_key_missing: None,
            calendar_access: None,
            changed_views: Default::default(),
            plugin_pages: Default::default(),
            timeline: None,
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
        // The plugins turned off and how they're linked. Without relay-core
        // nothing is saved, so choices last for this launch only.
        match relay.plane.core.clone() {
            Some(core) => {
                let get = core.get::<plugins::State>("PrefsService.GetPlugins", vec![]);
                cx.spawn(async move |this, cx| {
                    let read = get.await;
                    let unreadable = read.as_ref().err().map(|e| format!("{e:#}"));
                    let mut state: plugins::State = read.unwrap_or_default();
                    // RELAY_SPIKE_PLUGIN_ON=<id> turns an installed plugin on for this launch (for tests).
                    if let Ok(id) = std::env::var("RELAY_SPIKE_PLUGIN_ON") {
                        state.on.insert(id);
                    }
                    this.update(cx, |this, cx| {
                        if let Some(e) = unreadable {
                            // The defaults stand in: installed plugins stay
                            // off, and relay-core refuses to save over the file.
                            this.plugin_state_unreadable = true;
                            this.toast(format!("{e}. Installed plugins stay off."), true, true, cx);
                        }
                        plugins::apply(&state);
                        this.plugin_state = Some(state);
                        this.ensure_plugin_forms(cx);
                        this.sync_plugins(cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            None => {
                relay.plugin_state = Some(Default::default());
                relay.ensure_plugin_forms(cx);
            }
        }
        relay.start_plugin_host(cx);
        // RELAY_SPIKE_SETTINGS=Plugins opens that Settings section (for screenshots).
        if let Ok(tab) = std::env::var("RELAY_SPIKE_SETTINGS")
            && let Some(t) = settings::SETTINGS_TABS.iter().find(|t| **t == tab)
        {
            relay.settings_tab = t;
        }
        // RELAY_SPIKE_PALETTE=1 opens ⌘K at launch (for screenshots).
        if std::env::var_os("RELAY_SPIKE_PALETTE").is_some() {
            relay.open_palette(window, cx);
        }
        relay.guide_at_launch(window, cx);
        relay.whats_new_at_launch(cx);
        relay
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
                // Clear all data: the core is shutting down; so does the app.
                if ev.name == "app:quit" {
                    this.update(cx, |this, cx| {
                        // Saving the open post would write it back.
                        this.posts = None;
                        cx.quit();
                    })
                    .ok();
                    break;
                }
                if ev.name == "update:available" {
                    this.update(cx, |this, cx| this.update_available(&ev.data, cx)).ok();
                    continue;
                }
                if ev.name == "plugin:call" {
                    this.update(cx, |this, cx| this.answer_core(ev.data, cx)).ok();
                    continue;
                }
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

    /// The Plane plugin's new board.
    pub(crate) fn plane_event(&mut self, from: &str, name: &str, data: &serde_json::Value, cx: &mut Context<Self>) {
        if from != "relay.plane" || name != "plane:snapshot" {
            return;
        }
        if let Ok(snap) = serde_json::from_value::<plane::Snapshot>(data.clone()) {
            self.set_snapshot(snap, cx);
        }
    }

    fn set_snapshot(&mut self, snap: plane::Snapshot, cx: &mut Context<Self>) {
        // A sync that newly fails says so once; the sidebar keeps showing it.
        if !snap.error.is_empty() && snap.error != self.plane.snapshot.error {
            self.toast(format!("Plane sync failed: {}", snap.error), true, true, cx);
        }
        self.plane.snapshot = snap;
        if let Some(g) = self.guide.as_mut() {
            g.known.plane = Some(self.plane.snapshot.connected);
        }
        self.refresh_rows();
        if self.route == Route::Attention {
            self.load_ready(cx);
        }
        cx.notify();
    }

    /// Asks Ship for the items ready to write about. Local data only (the
    /// snapshot and the post list); a failure just shows none.
    fn load_ready(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.get::<Vec<plane::ReadyItem>>("ShipLogService.ReadyToWrite", vec![]);
        cx.spawn(async move |this, cx| {
            let ready = call.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.plane.ready = ready;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a ready item, if it's still on the board.
    fn open_ready(&mut self, r: &plane::ReadyItem, cx: &mut Context<Self>) {
        match self.plane.snapshot.row_for(&r.project_id, &r.id) {
            Some(row) => self.open(row, cx),
            None => self.toast("That item isn't on the board any more.", false, false, cx),
        }
    }

    /// Opens a linked post in the editor.
    fn open_linked(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Route::Posts, window, cx);
        self.open_post(id, window, cx);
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
        // The sidebar's selection fades across.
        ui::fade::pump(window, cx);
        self.changed_views.retain(|v| plugins::route_for_view(v).as_ref() != Some(&route));
        if self.route != route {
            self.route = route;
            self.refresh_rows();
            if self.route == Route::Attention {
                self.load_ready(cx);
            }
        }
        self.inbox_open = false;
        if self.route != Route::Terminal || !self.focus_terminal(window, cx) {
            self.focus.focus(window, cx);
        }
        if self.route == Route::Settings {
            self.load_settings(window, cx);
        }
        if self.route == Route::Posts {
            self.load_posts(window, cx);
        }
        if self.route == Route::Buffer {
            self.load_buffer(window, cx);
        }
        if self.route == Route::Timeline {
            self.load_timeline(cx);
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
        self.expire_toasts(life, cx);
    }

    /// Removes toasts once `life` has passed.
    fn expire_toasts(&mut self, life: std::time::Duration, cx: &mut Context<Self>) {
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
        if self.transfer.exported.is_some() {
            if ks.key == "escape" {
                cx.stop_propagation();
                self.transfer.exported = None;
                cx.notify();
            }
            return;
        }
        if self.guide.is_some() {
            if ks.key == "escape" {
                cx.stop_propagation();
                self.close_guide(window, cx);
            }
            return;
        }
        if self.event_form_open_now() && self.route == Route::Timeline {
            if ks.key == "escape" {
                cx.stop_propagation();
                self.event_form_close(window, cx);
            }
            return;
        }
        if self.post_dialog_open() && self.route == Route::Posts {
            if ks.key == "escape" {
                cx.stop_propagation();
                self.close_post_dialog(window, cx);
            }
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
        // Posts never link to private projects or the Buffer board.
        let posts = self.plane.snapshot.shows_posts(&row.item.project_id).then(|| core.call("PostService.List", vec![]));
        let item_id = row.item.id.clone();
        self.plane.selected = Some(row);
        self.plane.blocks.clear();
        self.plane.linked.clear();
        self.plane.loading = true;
        self.plane.error = None;
        if let Some(posts) = posts {
            cx.spawn(async move |this, cx| {
                let Ok(list) = posts.await else { return };
                this.update(cx, |this, cx| {
                    // Only if the same item is still open.
                    if this.plane.selected.as_ref().is_some_and(|s| s.item.id == item_id) {
                        this.plane.linked = plane::linked_posts(&list, &item_id);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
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
            }))
            .when(self.route == Route::Attention && !p.ready.is_empty(), |d| d.child(self.ready_section(cx)));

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
                    }))
                    .when(!p.linked.is_empty(), |d| d.child(self.linked_section(cx))),
            );
        div().flex().size_full().child(list).child(detail)
    }

    /// Attention's "Ready to write about": finished this week, in no post
    /// yet. Clicking one opens it.
    fn ready_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let ready = &self.plane.ready;
        let now = jiff::Timestamp::now();
        div()
            .mt(px(14.))
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(t::BORDER))
            .child(
                div()
                    .px(px(18.))
                    .pb(px(2.))
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .child(div().size(px(6.)).rounded_full().bg(rgb(0xc4b5fd)))
                    .child(div().text_color(rgb(t::TEXT_STRONG)).text_size(px(12.)).child("Ready to write about"))
                    .child(div().text_color(rgb(t::TEXT_DIM)).text_size(px(12.)).child(ready.len().to_string()))
                    .child(div().flex_1())
                    .child({
                        let ids: Vec<String> = ready.iter().map(|r| r.id.clone()).collect();
                        crate::posts_view::button("ship-ready", "Ship it", false)
                            .on_click(cx.listener(move |this, _, window, cx| this.open_ship(ids.clone(), window, cx)))
                    }),
            )
            .child(
                div()
                    .px(px(18.))
                    .pb(px(6.))
                    .text_color(rgb(t::TEXT_DIM))
                    .text_size(px(11.))
                    .child("Finished this week, not in a post yet"),
            )
            .children(ready.iter().take(plane::READY_SHOWN).enumerate().map(|(i, r)| {
                let open = r.clone();
                let done = plane::synced_ago(&r.done_at, now);
                div()
                    .id(("ready", i))
                    .px(px(12.))
                    .py(px(6.))
                    .mx(px(6.))
                    .rounded(px(t::R_BUTTON))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_ready(&open, cx)))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().flex_none().w(px(76.)).text_color(rgb(t::TEXT_DIM)).text_size(px(12.)).child(r.key.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(rgb(t::TEXT))
                                    .child(r.name.clone()),
                            ),
                    )
                    .child(div().pl(px(84.)).text_color(rgb(t::TEXT_DIM)).text_size(px(11.)).child(if done.is_empty() {
                        r.project_name.clone()
                    } else {
                        format!("{} · done {done}", r.project_name)
                    }))
            }))
            .when(ready.len() > plane::READY_SHOWN, |d| {
                d.child(div().px(px(18.)).py(px(4.)).text_color(rgb(t::TEXT_DIM)).text_size(px(11.)).child(format!(
                    "and {} more in Ship",
                    ready.len() - plane::READY_SHOWN
                )))
            })
    }

    /// The posts linked to the open item, with where each one is; clicking
    /// one opens it in the editor.
    fn linked_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_color(rgb(t::TEXT_DIM)).text_size(px(12.)).child("Posts"))
            .children(self.plane.linked.iter().enumerate().map(|(i, lp)| {
                let id = lp.id.clone();
                div()
                    .id(("linked", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(t::R_BUTTON))
                    .border_1()
                    .border_color(rgb(t::BORDER))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_linked(id.clone(), window, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(13.))
                            .text_color(rgb(t::TEXT))
                            .child(lp.title.clone()),
                    )
                    .child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(lp.color)))
                    .child(div().flex_none().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(lp.status))
            }))
    }

    fn main_view(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        match &self.route {
            Route::Terminal => self.terminal_view(cx),
            Route::Attention => self.item_view("Attention".into(), "Nothing needs you right now.", cx).into_any_element(),
            Route::Project(id) => match self.projects().iter().find(|p| &p.id == id) {
                Some(p) if p.locked => self
                    .placeholder(&format!("{} is locked", p.name), "unlocking (step 4)")
                    .into_any_element(),
                Some(p) => self.item_view(p.name.clone(), "No items.", cx).into_any_element(),
                None => self.placeholder("Project not found", "a later sync").into_any_element(),
            },
            Route::Posts => self.posts_page(cx),
            Route::Buffer => self.buffer_page(cx),
            Route::Timeline => self.timeline_page(cx),
            Route::Settings => self.settings_page(cx),
        }
    }

    fn toast_action(&mut self, action: toast::Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            toast::Action::RestartPlugin(id) => self.restart_plugin(&id, cx),
            toast::Action::OpenUrl(url) => cx.open_url(&url),
            toast::Action::ShowBufferFailed => {
                self.go(Route::Buffer, window, cx);
                self.show_buffer_tab(buffer_view::Tab::Failed, cx);
            }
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
                let card = div()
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
                    .when_some(toast.action.clone(), |d, action| {
                        d.child(
                            div()
                                .id(("toast-action", id as usize))
                                .px(px(8.))
                                .rounded(px(t::R_BUTTON))
                                .cursor_pointer()
                                .text_color(rgb(t::TEXT_STRONG))
                                .bg(rgb(t::NAV_ACTIVE))
                                .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                                .child(action.label())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.toasts.dismiss(id);
                                    this.toast_action(action.clone(), window, cx);
                                })),
                        )
                    })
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
                    );
                // Slides in from the right.
                card.with_animation(
                    ("toast-in", id as usize),
                    Animation::new(Duration::from_millis(220)).with_easing(gpui::ease_out_quint()),
                    |d, v| d.opacity(v).ml(px(40. * (1. - v))),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        timing::mark("first frame");
        self.sync_terminal(window, cx);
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
            .on_action(cx.listener(|this, _: &NewSession, window, cx| this.new_group(window, cx)))
            .on_action(cx.listener(|this, _: &NextSession, _, cx| this.step_group(1, cx)))
            .on_action(cx.listener(|this, _: &PrevSession, _, cx| this.step_group(-1, cx)))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &SplitRight, _, cx| this.split(layout::Dir::Row, cx)))
            .on_action(cx.listener(|this, _: &SplitDown, _, cx| this.split(layout::Dir::Column, cx)))
            .on_action(cx.listener(|this, _: &ClosePane, _, cx| this.close_pane(cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &NextPane, _, cx| this.step_pane(1, cx)))
            .on_action(cx.listener(|this, _: &PrevPane, _, cx| this.step_pane(-1, cx)))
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
            .child(
                div().flex_1().h_full().overflow_hidden().child(
                    // A new page fades in rather than snapping.
                    div().size_full().child(self.main_view(cx)).with_animation(
                        SharedString::from(format!("page-{:?}", self.route)),
                        Animation::new(Duration::from_millis(180)).with_easing(gpui::ease_out_quint()),
                        |d, v| d.opacity(0.4 + 0.6 * v),
                    ),
                ),
            )
            .when(self.inbox_open, |d| d.child(self.inbox_view(cx)))
            .children(self.guide_view(cx))
            .children(self.event_dialog(cx))
            .children(self.whats_new_view(cx))
            .children(self.transfer_view(cx))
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
            KeyBinding::new("cmd-w", ClosePane, None),
            KeyBinding::new("cmd-shift-w", CloseWindow, None),
            KeyBinding::new("cmd-\\", ToggleSidebar, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-r", SyncNow, None),
            KeyBinding::new("cmd-k", OpenPalette, None),
            KeyBinding::new("cmd-?", ShowShortcuts, None),
            KeyBinding::new("cmd-shift-/", ShowShortcuts, None),
            KeyBinding::new("cmd-n", NewSession, None),
            KeyBinding::new("cmd-alt-down", NextSession, None),
            KeyBinding::new("cmd-alt-up", PrevSession, None),
            KeyBinding::new("cmd-t", NewTab, None),
            KeyBinding::new("cmd-d", SplitRight, None),
            KeyBinding::new("cmd-shift-d", SplitDown, None),
            KeyBinding::new("cmd-shift-]", NextTab, None),
            KeyBinding::new("cmd-shift-[", PrevTab, None),
            KeyBinding::new("cmd-]", NextPane, None),
            KeyBinding::new("cmd-[", PrevPane, None),
        ]);
        ui::input::bind_keys(cx);
        ui::editor::bind_keys(cx);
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
