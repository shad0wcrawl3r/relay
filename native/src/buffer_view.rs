//! Buffer: the account's channels, its posts by state, ideas, and a
//! composer (design/README.md, frontend/src/views/buffer/Buffer.tsx).
//! Every call is BufferService's, with Go's names and JSON, so the view
//! works whether relay-core or the relay-buffer plugin serves it. The
//! cached overview and lists show first, then fresh data replaces them.
//! Post text is the user's writing: never log it.

use std::collections::BTreeSet;

use gpui::{ClickEvent, Context, Entity, Focusable, SharedString, Subscription, Window, div, prelude::*, px, rgb, rgba};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::{button, str_of};
use crate::theme::{self as t, icon};
use crate::promote_view::{default_due, parse_due};
use crate::ui::editor::{EditorEvent, TextEditor};
use crate::ui::input::{InputEvent, TextInput};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tab {
    Queue,
    Drafts,
    Sent,
    Failed,
    Ideas,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Queue, Tab::Drafts, Tab::Sent, Tab::Failed, Tab::Ideas];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Queue => "Queue",
            Tab::Drafts => "Drafts",
            Tab::Sent => "Sent",
            Tab::Failed => "Failed",
            Tab::Ideas => "Ideas",
        }
    }

    /// Buffer's post states the tab lists (none for ideas).
    pub fn statuses(self) -> &'static [&'static str] {
        match self {
            Tab::Queue => &["scheduled", "needs_approval", "sending"],
            Tab::Drafts => &["draft"],
            Tab::Sent => &["sent"],
            Tab::Failed => &["error"],
            Tab::Ideas => &[],
        }
    }

    fn empty(self) -> &'static str {
        match self {
            Tab::Queue => "Nothing is scheduled.",
            Tab::Drafts => "No drafts.",
            Tab::Sent => "Nothing sent yet.",
            Tab::Failed => "No failed posts.",
            Tab::Ideas => "No ideas yet.",
        }
    }
}

pub struct BufferView {
    /// None until Cached answers; then whether a sign-in is stored.
    pub connected: Option<bool>,
    pub overview: Option<Value>,
    pub loading: bool,
    pub error: Option<String>,
    pub connecting: bool,
    pub org: String,
    pub tab: Tab,
    /// The tab's page (PostPage or IdeaPage JSON), possibly from the cache.
    pub list: Option<Value>,
    pub list_loading: bool,
    /// Bumped per list load, so a slow reply for another tab is dropped.
    list_gen: u64,
    pub failed: usize,
    pub compose: Entity<TextEditor>,
    /// Channels the composer sends to.
    pub picked: BTreeSet<String>,
    pub sending: bool,
    /// The composer sends at a typed time instead of the queue.
    pub schedule: bool,
    pub due: Entity<TextInput>,
    /// The post being edited in place, its editors, and its time as shown
    /// when editing began (only a changed time is sent).
    pub editing: Option<String>,
    pub edit_text: Entity<TextEditor>,
    pub edit_due: Entity<TextInput>,
    pub edit_due_was: String,
    pub saving_edit: bool,
    /// A post whose Delete was clicked once and awaits the second click.
    pub confirm_delete: Option<String>,
    _subs: Vec<Subscription>,
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// A channel's name as Buffer shows it.
pub fn channel_name(c: &Value) -> String {
    match str_of(c, "displayName") {
        "" => str_of(c, "name").to_string(),
        n => n.to_string(),
    }
}

/// A Buffer time in the local zone, e.g. "Dec 13, 14:05".
pub fn local_time(s: &str) -> String {
    let Ok(ts) = s.parse::<jiff::Timestamp>() else { return String::new() };
    ts.to_zoned(jiff::tz::TimeZone::system()).strftime("%b %-d, %H:%M").to_string()
}

/// The status line of a post row: when, and in which state.
pub fn post_when(p: &Value) -> (String, u32) {
    match str_of(p, "status") {
        "sent" => (format!("Sent {}", local_time(str_of(p, "sentAt"))), t::TEXT_DIM),
        "error" => ("Failed".to_string(), t::DANGER),
        "draft" => ("Draft".to_string(), t::TEXT_DIM),
        "needs_approval" => (format!("Awaiting approval · {}", local_time(str_of(p, "dueAt"))), t::WARN),
        "sending" => ("Sending…".to_string(), t::TEXT_MUTED),
        _ => match local_time(str_of(p, "dueAt")) {
            d if d.is_empty() => ("Scheduled".to_string(), t::TEXT_MUTED),
            d => (format!("Scheduled {d}"), t::TEXT_MUTED),
        },
    }
}

/// The toast for newly failed posts: how many, and Buffer's reason for
/// the first.
pub fn failed_text(rows: &[Value]) -> String {
    let n = rows.len();
    let first = &rows[0];
    let service = match str_of(first, "channelService") {
        "linkedin" => "LinkedIn".to_string(),
        "" => "Buffer".to_string(),
        s => s.to_string(),
    };
    let why = match str_of(first, "error") {
        "" => String::new(),
        e => format!(" {service}: {e}"),
    };
    if n == 1 { format!("A Buffer post failed.{why}") } else { format!("{n} Buffer posts failed.{why}") }
}

/// The failures not reported before, from the plugin's
/// `{"all": [...], "new": [...]}`.
fn new_failures(data: &Value) -> Vec<Value> {
    data["new"].as_array().cloned().unwrap_or_default()
}

/// Whether a post can still be edited: not sent, sending or failed.
pub fn editable(p: &Value) -> bool {
    matches!(str_of(p, "status"), "scheduled" | "draft" | "needs_approval")
}

/// A scheduled post's time as the edit field shows it; empty for drafts,
/// which have no time to change.
pub fn editable_due(p: &Value) -> String {
    if str_of(p, "status") == "draft" {
        return String::new();
    }
    str_of(p, "dueAt")
        .parse::<jiff::Timestamp>()
        .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime(crate::promote_view::DUE_FORMAT).to_string())
        .unwrap_or_default()
}

/// After a send some channels refused: leaves only those picked, and says
/// which they are and why.
fn pick_refused(picked: &mut BTreeSet<String>, rows: &[Value], channels: &[Value]) -> String {
    picked.clear();
    let mut why = Vec::new();
    for r in rows.iter().filter(|r| !str_of(r, "error").is_empty()) {
        let id = str_of(r, "channelId");
        picked.insert(id.to_string());
        let name = channels
            .iter()
            .find(|c| str_of(c, "id") == id)
            .map_or_else(|| id.to_string(), |c| format!("{} · {}", channel_name(c), str_of(c, "service")));
        why.push(format!("{name}: {}", str_of(r, "error")));
    }
    why.join("; ")
}

/// Characters as the composer counts them.
pub fn char_count(text: &str) -> usize {
    text.trim().chars().count()
}

impl Relay {
    /// Builds the view the first time Buffer opens and loads it; later
    /// opens refresh.
    /// Asks the Buffer plugin whether a sign-in is stored (its cache; no
    /// network), for the sidebar.
    pub(crate) fn check_buffer_signin(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call("BufferService.Cached", vec![]);
        cx.spawn(async move |this, cx| {
            let Ok(c) = call.await else { return };
            this.update(cx, |this, cx| {
                this.buffer_signed_in = c["connected"].as_bool();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether Buffer is signed in: its tab's answer once it has one.
    pub(crate) fn buffer_connected(&self) -> Option<bool> {
        self.buffer.as_ref().and_then(|v| v.connected).or(self.buffer_signed_in)
    }

    pub(crate) fn load_buffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.is_none() {
            let compose = cx.new(|cx| TextEditor::new("What do you want to share?", cx));
            let due = cx.new(|cx| TextInput::new("2026-12-14 09:00", cx));
            let edit_text = cx.new(|cx| TextEditor::new("The post's text", cx));
            let edit_due = cx.new(|cx| TextInput::new("2026-12-14 09:00", cx));
            let subs = vec![
                cx.subscribe_in(&compose, window, |this, _, ev: &EditorEvent, window, cx| match ev {
                    EditorEvent::Changed => cx.notify(),
                    EditorEvent::Cancel => this.focus.focus(window, cx),
                }),
                cx.subscribe_in(&edit_text, window, |this, _, ev: &EditorEvent, _, cx| match ev {
                    EditorEvent::Changed => cx.notify(),
                    EditorEvent::Cancel => this.buffer_edit_cancel(cx),
                }),
                cx.subscribe_in(&edit_due, window, |this, _, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Submit => this.buffer_edit_save(cx),
                    InputEvent::Cancel => this.buffer_edit_cancel(cx),
                    InputEvent::Changed => cx.notify(),
                    _ => {}
                }),
                cx.subscribe_in(&due, window, |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Submit => this.buffer_send("schedule", cx),
                    InputEvent::Cancel => this.focus.focus(window, cx),
                    InputEvent::Changed => cx.notify(),
                    _ => {}
                }),
            ];
            self.buffer = Some(BufferView {
                connected: None,
                overview: None,
                loading: false,
                error: None,
                connecting: false,
                org: String::new(),
                tab: Tab::Queue,
                list: None,
                list_loading: false,
                list_gen: 0,
                failed: 0,
                compose,
                picked: BTreeSet::new(),
                sending: false,
                schedule: false,
                due,
                editing: None,
                edit_text,
                edit_due,
                edit_due_was: String::new(),
                saving_edit: false,
                confirm_delete: None,
                _subs: subs,
            });
        }
        self.buffer_refresh(cx);
    }

    /// The cached overview first, then Buffer's.
    fn buffer_refresh(&mut self, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.buffer.as_mut()) else { return };
        if v.loading {
            return;
        }
        v.loading = true;
        v.error = None;
        let cached = core.call("BufferService.Cached", vec![]);
        let fresh = core.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let c = cached.await;
            let go_on = this
                .update(cx, |this, cx| {
                    let Some(v) = this.buffer.as_mut() else { return false };
                    match c {
                        Ok(c) if c["connected"] == true => {
                            v.connected = Some(true);
                            if c["overview"].is_object() && v.overview.is_none() {
                                this.buffer_show(c["overview"].clone(), cx);
                            }
                            true
                        }
                        Ok(_) => {
                            v.connected = Some(false);
                            v.loading = false;
                            cx.notify();
                            false
                        }
                        Err(e) => {
                            v.loading = false;
                            v.error = Some(format!("{e:#}"));
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !go_on {
                return;
            }
            let o = fresh.call("BufferService.Overview", vec![]).await;
            let failed = fresh.call("BufferService.LastFailed", vec![]).await;
            this.update(cx, |this, cx| {
                let Some(v) = this.buffer.as_mut() else { return };
                v.loading = false;
                if let Ok(f) = failed {
                    v.failed = f.as_array().map_or(0, Vec::len);
                }
                match o {
                    Ok(o) => this.buffer_show(o, cx),
                    Err(e) => {
                        let e = format!("{e:#}");
                        if e.contains("not connected") {
                            v.connected = Some(false);
                        } else {
                            v.error = Some(e);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn buffer_show(&mut self, overview: Value, cx: &mut Context<Self>) {
        let Some(v) = self.buffer.as_mut() else { return };
        let orgs = arr(&overview, "organizations");
        if !orgs.iter().any(|o| str_of(o, "id") == v.org) {
            v.org = orgs.first().map(|o| str_of(o, "id").to_string()).unwrap_or_default();
        }
        // The composer starts with every usable channel picked.
        if v.picked.is_empty() {
            v.picked = arr(&overview, "channels")
                .iter()
                .filter(|c| c["isDisconnected"] != true && c["isLocked"] != true)
                .map(|c| str_of(c, "id").to_string())
                .collect();
        }
        v.connected = Some(true);
        v.overview = Some(overview);
        self.buffer_list(false, cx);
    }

    /// Loads the tab's first page, or with `more` the next one.
    fn buffer_list(&mut self, more: bool, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.buffer.as_mut()) else { return };
        if v.org.is_empty() {
            return;
        }
        let after = if more { v.list.as_ref().map(|l| str_of(l, "cursor").to_string()).unwrap_or_default() } else { String::new() };
        if more && after.is_empty() {
            return;
        }
        v.list_gen += 1;
        v.list_loading = true;
        v.confirm_delete = None;
        let generation = v.list_gen;
        let (cached, call) = if v.tab == Tab::Ideas {
            (core.call("BufferService.CachedIdeas", vec![json!(v.org)]), core.call("BufferService.Ideas", vec![json!(v.org), json!(after)]))
        } else {
            let q = json!({"organizationId": v.org, "statuses": v.tab.statuses(), "channelIds": [], "after": after});
            (core.call("BufferService.CachedPosts", vec![q.clone()]), core.call("BufferService.Posts", vec![q]))
        };
        if !more {
            v.list = None;
        }
        let key = if v.tab == Tab::Ideas { "ideas" } else { "posts" };
        cx.notify();
        cx.spawn(async move |this, cx| {
            if !more && let Ok(c) = cached.await {
                this.update(cx, |this, cx| {
                    if let Some(v) = this.buffer.as_mut().filter(|v| v.list_gen == generation && v.list.is_none() && c.is_object()) {
                        v.list = Some(c);
                        cx.notify();
                    }
                })
                .ok();
            }
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(v) = this.buffer.as_mut().filter(|v| v.list_gen == generation) else { return };
                v.list_loading = false;
                match res {
                    Ok(mut page) => {
                        if more && let Some(old) = v.list.take() {
                            let mut items = arr(&old, key);
                            items.extend(arr(&page, key));
                            page[key] = Value::from(items);
                            if key == "ideas" {
                                page["groups"] = old["groups"].clone();
                            }
                        }
                        v.list = Some(page);
                    }
                    Err(e) => this.toast(format!("Couldn't load Buffer: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Events from the Buffer plugin the app shows: failed posts (IDs,
    /// channel and Buffer's error, never post text) and sign-in changes.
    /// Only the Buffer plugin's count, whatever another plugin declares.
    pub(crate) fn plugin_event(&mut self, from: &str, name: &str, data: &Value, cx: &mut Context<Self>) {
        if from != "relay.buffer" {
            return;
        }
        match name {
            "buffer:signin" => self.guide_buffer_link(data.as_str().unwrap_or(""), cx),
            "buffer:failed" => {
                let rows = new_failures(data);
                if rows.is_empty() {
                    return;
                }
                let text = failed_text(&rows);
                let life = self.toasts.alert(text, crate::toast::Action::ShowBufferFailed, std::time::Instant::now());
                self.expire_toasts(life, cx);
                if let Some(v) = self.buffer.as_mut() {
                    v.failed += rows.len();
                    if v.tab == Tab::Failed {
                        self.buffer_list(false, cx);
                    }
                }
                cx.notify();
            }
            "buffer:changed" => {
                self.guide_buffer_status(cx);
                match data["connected"].as_bool() {
                    Some(c) => self.buffer_signed_in = Some(c),
                    None => self.check_buffer_signin(cx),
                }
                if let Some(v) = self.buffer.as_mut()
                    && data["connected"] == false
                {
                    v.overview = None;
                    v.list = None;
                    v.connected = Some(false);
                }
                if self.buffer.is_some() {
                    self.buffer_refresh(cx);
                }
                if let Some(t) = self.timeline.as_mut() {
                    t.buffer = None;
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// Opens Buffer on a tab, e.g. from the Timeline. A view still loading
    /// lists that tab once its overview arrives.
    pub(crate) fn show_buffer_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        match self.buffer.as_mut() {
            Some(v) if v.overview.is_none() => v.tab = tab,
            Some(_) => self.buffer_tab(tab, cx),
            None => {}
        }
        cx.notify();
    }

    fn buffer_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if let Some(v) = self.buffer.as_mut()
            && v.tab != tab
        {
            v.tab = tab;
            self.buffer_list(false, cx);
        }
    }

    fn buffer_connect(&mut self, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.buffer.as_mut()) else { return };
        if v.connecting {
            return;
        }
        v.connecting = true;
        let call = core.call("BufferService.Connect", vec![]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let Some(v) = this.buffer.as_mut() {
                    v.connecting = false;
                }
                match res {
                    Ok(_) => {
                        this.toast("Connected to Buffer", false, false, cx);
                        this.buffer_refresh(cx);
                    }
                    Err(e) => {
                        let e = format!("{e:#}");
                        if !e.contains("cancelled") {
                            this.toast(format!("Couldn't connect to Buffer: {e}"), true, false, cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn buffer_cancel_connect(&mut self, cx: &mut Context<Self>) {
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("BufferService.CancelConnect", vec![]);
            cx.spawn(async move |_, _| {
                let _ = call.await;
            })
            .detach();
        }
    }

    fn buffer_disconnect(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call("BufferService.Disconnect", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let Err(e) = res {
                    this.toast(format!("Couldn't sign out of Buffer: {e:#}"), true, false, cx);
                }
                if let Some(v) = this.buffer.as_mut() {
                    (v.connected, v.overview, v.list, v.picked) = (Some(false), None, None, BTreeSet::new());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Deletes a post on the second click.
    fn buffer_delete(&mut self, id: String, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.buffer.as_mut()) else { return };
        if v.confirm_delete.as_deref() != Some(id.as_str()) {
            v.confirm_delete = Some(id);
            cx.notify();
            return;
        }
        v.confirm_delete = None;
        let call = core.call("BufferService.DeletePost", vec![json!(id)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        if let Some(l) = this.buffer.as_mut().and_then(|v| v.list.as_mut())
                            && let Some(ps) = l.get_mut("posts").and_then(Value::as_array_mut)
                        {
                            ps.retain(|p| str_of(p, "id") != id);
                        }
                        this.toast("Deleted from Buffer", false, false, cx);
                    }
                    Err(e) => this.toast(format!("Couldn't delete the post: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a post for editing in place.
    fn buffer_edit(&mut self, post: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.buffer.as_mut() else { return };
        if v.saving_edit {
            return;
        }
        let due = editable_due(post);
        v.editing = Some(str_of(post, "id").to_string());
        v.edit_due_was = due.clone();
        let text = str_of(post, "text").to_string();
        v.edit_text.update(cx, |e, cx| e.set_text(text, cx));
        v.edit_due.update(cx, |i, cx| i.set_text(due, cx));
        let editor = v.edit_text.clone();
        editor.update(cx, |e, cx| e.focus(window, cx));
        cx.notify();
    }

    fn buffer_edit_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(v) = self.buffer.as_mut().filter(|v| !v.saving_edit) {
            v.editing = None;
            cx.notify();
        }
    }

    /// Saves the edit: the text, and the time only if it was changed.
    fn buffer_edit_save(&mut self, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.buffer.as_mut()) else { return };
        let Some(id) = v.editing.clone().filter(|_| !v.saving_edit) else { return };
        let text = v.edit_text.read(cx).text().trim().to_string();
        if text.is_empty() {
            self.toast("The post is empty", true, false, cx);
            return;
        }
        let typed = v.edit_due.read(cx).text().trim().to_string();
        let mut args = json!({"id": id, "text": text});
        if !v.edit_due_was.is_empty() && typed != v.edit_due_was {
            match parse_due(&typed, &jiff::tz::TimeZone::system(), jiff::Timestamp::now()) {
                Ok(at) => args["dueAt"] = json!(at.to_string()),
                Err(e) => {
                    self.toast(e, true, false, cx);
                    return;
                }
            }
        }
        v.saving_edit = true;
        let call = core.call("BufferService.EditPost", vec![args]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(v) = this.buffer.as_mut() else { return };
                v.saving_edit = false;
                match res {
                    Ok(p) => {
                        v.editing = None;
                        if let Some(rows) = v.list.as_mut().and_then(|l| l["posts"].as_array_mut()) {
                            rows.iter_mut().filter(|r| str_of(r, "id") == id).for_each(|r| *r = p.clone());
                        }
                        if let Some(t) = this.timeline.as_mut() {
                            t.buffer = None;
                        }
                        this.toast("Saved in Buffer", false, false, cx);
                    }
                    Err(e) => this.toast(format!("Couldn't save the post: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sends the composer's text to the picked channels.
    fn buffer_send(&mut self, timing: &'static str, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.buffer.as_mut()) else { return };
        let text = v.compose.read(cx).text().trim().to_string();
        if text.is_empty() || v.picked.is_empty() || v.sending {
            return;
        }
        let mut args = json!({"channelIds": v.picked.iter().cloned().collect::<Vec<_>>(), "text": text, "timing": timing});
        if timing == "schedule" {
            match parse_due(v.due.read(cx).text(), &jiff::tz::TimeZone::system(), jiff::Timestamp::now()) {
                Ok(at) => args["dueAt"] = json!(at.to_string()),
                Err(e) => {
                    self.toast(e, true, false, cx);
                    return;
                }
            }
        }
        v.sending = true;
        let call = core.call("BufferService.Compose", vec![args]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let Some(v) = this.buffer.as_mut() {
                    v.sending = false;
                }
                match res {
                    Ok(r) => {
                        let rows = r.as_array().cloned().unwrap_or_default();
                        let failed: Vec<&Value> = rows.iter().filter(|r| !str_of(r, "error").is_empty()).collect();
                        let ok = rows.len() - failed.len();
                        if failed.is_empty() {
                            if let Some(v) = this.buffer.as_ref() {
                                v.compose.update(cx, |e, cx| e.set_text("", cx));
                            }
                            let what = match timing {
                                "draft" => "Saved as a draft",
                                "schedule" => "Scheduled",
                                _ => "Added to the queue",
                            };
                            this.toast(format!("{what} on {ok} channel{}", if ok == 1 { "" } else { "s" }), false, false, cx);
                        } else {
                            // Keep the text, and pick only the channels that
                            // refused it, so a retry can't post twice.
                            if let Some(v) = this.buffer.as_mut() {
                                let channels = v.overview.as_ref().map(|o| arr(o, "channels")).unwrap_or_default();
                                let why = pick_refused(&mut v.picked, &rows, &channels);
                                this.toast(format!("{ok} sent, {} refused. {why}", failed.len()), true, false, cx);
                            }
                        }
                        this.buffer_list(false, cx);
                    }
                    Err(e) => this.toast(format!("Couldn't send to Buffer: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn buffer_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(v) = self.buffer.as_ref() else { return div().into_any_element() };
        let page = div().size_full().flex().flex_col().min_h_0();
        match v.connected {
            None => page.child(centered(div().text_color(rgb(t::TEXT_MUTED)).child(match &v.error {
                Some(e) => format!("Couldn't reach Buffer: {e}"),
                None => "Loading…".to_string(),
            })))
            .into_any_element(),
            Some(false) => page.child(self.buffer_signed_out(cx)).into_any_element(),
            Some(true) => page.child(self.buffer_header(cx)).child(self.buffer_body(cx)).into_any_element(),
        }
    }

    fn buffer_signed_out(&self, cx: &mut Context<Self>) -> gpui::Div {
        let connecting = self.buffer.as_ref().is_some_and(|v| v.connecting);
        let card = div()
            .w(px(420.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(22.))
            .rounded(px(t::R_DIALOG))
            .border_1()
            .border_color(rgb(t::BORDER))
            .bg(rgb(t::SURFACE))
            .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Connect Buffer"))
            .child(div().text_color(rgb(t::TEXT_MUTED)).text_size(px(13.)).child(
                "See your queue, sent posts, drafts and ideas, write posts, and promote your Dev.to articles. Buffer asks you to sign in in your browser.",
            ));
        let actions = if connecting {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_1().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("Waiting for you to sign in in the browser…"))
                .child(button("buffer-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_cancel_connect(cx))))
        } else {
            div().flex().child(button("buffer-connect", "Connect Buffer", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_connect(cx))))
        };
        centered(card.child(actions))
    }

    fn buffer_header(&self, cx: &mut Context<Self>) -> gpui::Div {
        let v = self.buffer.as_ref().unwrap();
        let o = v.overview.clone().unwrap_or(Value::Null);
        let channels = arr(&o, "channels");
        let orgs = arr(&o, "organizations");
        let sub = if o.is_null() {
            "Loading…".to_string()
        } else {
            format!("{} · {} channel{}", str_of(&o, "account"), channels.len(), if channels.len() == 1 { "" } else { "s" })
        };
        let mut row = div()
            .h(px(52.))
            .flex_none()
            .px(px(24.))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(rgb(t::HAIRLINE))
            .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Buffer"))
            .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(rgb(t::TEXT_DIM)).child(sub));
        // Organizations, when there's more than one.
        if orgs.len() > 1 {
            row = row.children(orgs.iter().map(|org| {
                let id = str_of(org, "id").to_string();
                let on = id == v.org;
                div()
                    .id(SharedString::from(format!("org-{id}")))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(t::R_BUTTON))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                    .when(on, |d| d.bg(rgb(t::NAV_ACTIVE)))
                    .child(str_of(org, "name").to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(v) = this.buffer.as_mut() {
                            v.org = id.clone();
                        }
                        this.buffer_list(false, cx);
                    }))
            }));
        }
        let loading = v.loading;
        row.child(
            div()
                .id("buffer-refresh")
                .font(t::icon_font())
                .text_color(rgb(if loading { t::TEXT_DIM } else { t::TEXT_MUTED }))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                .child(icon::SYNC)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_refresh(cx))),
        )
        .child(button("buffer-signout", "Sign out", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_disconnect(cx))))
    }

    fn buffer_body(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let v = self.buffer.as_ref().unwrap();
        let o = v.overview.clone().unwrap_or(Value::Null);
        let channels: Vec<Value> = arr(&o, "channels").into_iter().filter(|c| v.org.is_empty() || str_of(c, "organizationId") == v.org).collect();
        div()
            .id("buffer-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .max_w(px(900.))
                    .mx_auto()
                    .px(px(24.))
                    .py(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .when_some(v.error.clone(), |d, e| {
                        d.child(
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .rounded(px(t::R_CARD))
                                .bg(rgba(0xf8717112))
                                .text_size(px(13.))
                                .text_color(rgb(0xfca5a5))
                                .child(format!("Couldn't refresh from Buffer: {e}")),
                        )
                    })
                    .child(self.buffer_composer(&channels, cx))
                    .child(self.buffer_tabs(cx))
                    .child(self.buffer_rows(&channels, cx)),
            )
    }

    fn buffer_composer(&self, channels: &[Value], cx: &mut Context<Self>) -> gpui::Div {
        let v = self.buffer.as_ref().unwrap();
        let text = v.compose.read(cx).text().to_string();
        let count = char_count(&text);
        let ready = count > 0 && !v.picked.is_empty() && !v.sending;
        let chips = div().flex().flex_wrap().gap(px(6.)).children(channels.iter().map(|c| {
            let id = str_of(c, "id").to_string();
            let unusable = c["isDisconnected"] == true || c["isLocked"] == true;
            let on = v.picked.contains(&id) && !unusable;
            let label = format!("{} · {}", channel_name(c), str_of(c, "service"));
            div()
                .id(SharedString::from(format!("chan-{id}")))
                .px(px(9.))
                .py(px(4.))
                .rounded(px(t::R_BUTTON))
                .border_1()
                .text_size(px(12.))
                .border_color(rgb(if on { t::BORDER_STRONG } else { t::BORDER }))
                .bg(rgb(if on { t::NAV_ACTIVE } else { t::BG }))
                .text_color(rgb(if unusable { t::TEXT_DIM } else if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                .when(!unusable, |d| d.cursor_pointer())
                .child(if c["isDisconnected"] == true {
                    format!("{label} (disconnected)")
                } else if c["isQueuePaused"] == true {
                    format!("{label} (paused)")
                } else {
                    label
                })
                .when(!unusable, |d| {
                    d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(v) = this.buffer.as_mut()
                            && !v.picked.remove(&id)
                        {
                            v.picked.insert(id.clone());
                        }
                        cx.notify();
                    }))
                })
        }));
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(t::R_DIALOG))
            .border_1()
            .border_color(rgb(t::BORDER))
            .bg(rgb(t::SURFACE))
            .child(div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("New post"))
            .child(div().h(px(120.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(v.compose.clone()))
            .child(chips)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(format!(
                        "{count} characters · {} channel{}",
                        v.picked.len(),
                        if v.picked.len() == 1 { "" } else { "s" }
                    )))
                    .child(
                        button("buffer-pick-time", if v.schedule { "Use the queue" } else { "Pick a time" }, false).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                if let Some(v) = this.buffer.as_mut() {
                                    v.schedule = !v.schedule;
                                    if v.schedule {
                                        let due = v.due.clone();
                                        if due.read(cx).text().trim().is_empty() {
                                            due.update(cx, |i, cx| i.set_text(default_due(&jiff::Zoned::now()), cx));
                                        }
                                        due.read(cx).focus_handle(cx).focus(window, cx);
                                    }
                                }
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        button("buffer-draft", "Save as draft", false)
                            .when(!ready, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_send("draft", cx))),
                    )
                    .child(if v.schedule {
                        button("buffer-schedule", if v.sending { "Sending…" } else { "Schedule" }, true)
                            .when(!ready, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_send("schedule", cx)))
                    } else {
                        button("buffer-queue", if v.sending { "Sending…" } else { "Add to queue" }, true)
                            .when(!ready, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_send("queue", cx)))
                    }),
            )
            .when(v.schedule, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().w(px(180.)).px(px(10.)).py(px(6.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(v.due.clone()))
                        .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Local time, YYYY-MM-DD HH:MM")),
                )
            })
    }

    fn buffer_tabs(&self, cx: &mut Context<Self>) -> gpui::Div {
        let v = self.buffer.as_ref().unwrap();
        div()
            .flex()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(t::R_BUTTON))
            .bg(rgb(t::BORDER))
            .self_start()
            .children(Tab::ALL.iter().map(|&tab| {
                let on = v.tab == tab;
                div()
                    .id(SharedString::from(format!("btab-{}", tab.label())))
                    .px(px(12.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(13.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(t::SURFACE)))
                    .text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                    .child(tab.label())
                    .when(tab == Tab::Failed && v.failed > 0, |d| {
                        d.child(
                            div()
                                .px(px(6.))
                                .rounded(px(8.))
                                .bg(rgb(0x3b1a1a))
                                .text_size(px(10.))
                                .text_color(rgb(0xfecaca))
                                .child(v.failed.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.buffer_tab(tab, cx)))
            }))
    }

    fn buffer_rows(&self, channels: &[Value], cx: &mut Context<Self>) -> gpui::Div {
        let v = self.buffer.as_ref().unwrap();
        let list = div().flex().flex_col().gap(px(8.));
        let Some(page) = &v.list else {
            return list.child(div().text_color(rgb(t::TEXT_DIM)).text_size(px(13.)).child(if v.list_loading { "Loading…" } else { "" }));
        };
        let key = if v.tab == Tab::Ideas { "ideas" } else { "posts" };
        let items = arr(page, key);
        let more = page["more"] == true;
        if items.is_empty() {
            return list.child(div().text_color(rgb(t::TEXT_DIM)).text_size(px(13.)).child(if v.list_loading { "Loading…" } else { v.tab.empty() }));
        }
        let card = |id: String| {
            div()
                .id(SharedString::from(id))
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(t::R_CARD))
                .border_1()
                .border_color(rgb(t::HAIRLINE))
                .bg(rgb(t::SIDEBAR))
        };
        let rows: Vec<gpui::AnyElement> = if v.tab == Tab::Ideas {
            items
                .iter()
                .map(|i| {
                    card(format!("idea-{}", str_of(i, "id")))
                        .when(!str_of(i, "title").is_empty(), |d| d.child(div().text_color(rgb(t::TEXT_STRONG)).child(str_of(i, "title").to_string())))
                        .child(div().text_size(px(13.)).text_color(rgb(t::TEXT)).child(str_of(i, "text").to_string()))
                        .into_any_element()
                })
                .collect()
        } else {
            items
                .iter()
                .map(|p| {
                    let id = str_of(p, "id").to_string();
                    let ch = channels.iter().find(|c| str_of(c, "id") == str_of(p, "channelId"));
                    let who = ch.map(channel_name).unwrap_or_else(|| str_of(p, "channelService").to_string());
                    let (when, color) = post_when(p);
                    let can_delete = arr(p, "actions").iter().any(|a| a == "deletePost") || arr(p, "actions").is_empty();
                    let confirming = v.confirm_delete.as_deref() == Some(id.as_str());
                    let link = str_of(p, "externalLink").to_string();
                    let err = str_of(p, "error").to_string();
                    let del_id = id.clone();
                    let editing = v.editing.as_deref() == Some(id.as_str());
                    let can_edit = editable(p) && !editing;
                    let post = p.clone();
                    let has_due = !editable_due(p).is_empty();
                    card(format!("bpost-{id}"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .text_size(px(12.))
                                .child(div().text_color(rgb(t::TEXT_MUTED)).child(who))
                                .child(div().text_color(rgb(color)).child(when))
                                .child(div().flex_1())
                                .when(!link.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .id(SharedString::from(format!("open-{id}")))
                                            .text_color(rgb(t::TEXT_MUTED))
                                            .cursor_pointer()
                                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                                            .child("Open")
                                            .on_click(move |_, _, cx| cx.open_url(&link)),
                                    )
                                })
                                .when(can_edit, |d| {
                                    d.child(
                                        div()
                                            .id(SharedString::from(format!("edit-{id}")))
                                            .text_color(rgb(t::TEXT_MUTED))
                                            .cursor_pointer()
                                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                                            .child("Edit")
                                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.buffer_edit(&post, window, cx))),
                                    )
                                })
                                .when(can_delete && str_of(p, "status") != "sent", |d| {
                                    d.child(
                                        div()
                                            .id(SharedString::from(format!("del-{id}")))
                                            .cursor_pointer()
                                            .text_color(rgb(if confirming { t::DANGER } else { t::TEXT_MUTED }))
                                            .hover(|d| d.text_color(rgb(t::DANGER)))
                                            .child(if confirming { "Click again to delete" } else { "Delete" })
                                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.buffer_delete(del_id.clone(), cx))),
                                    )
                                }),
                        )
                        .when(!editing, |d| d.child(div().text_size(px(13.)).text_color(rgb(t::TEXT)).child(str_of(p, "text").to_string())))
                        .when(editing, |d| {
                            d.child(div().h(px(120.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(v.edit_text.clone()))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .when(has_due, |d| {
                                            d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Goes out"))
                                                .child(div().w(px(160.)).px(px(10.)).py(px(5.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(v.edit_due.clone()))
                                        })
                                        .child(div().flex_1())
                                        .child(button("edit-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_edit_cancel(cx))))
                                        .child(
                                            button("edit-save", if v.saving_edit { "Saving…" } else { "Save" }, true)
                                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_edit_save(cx))),
                                        ),
                                )
                        })
                        .when(!err.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(err)))
                        .into_any_element()
                })
                .collect()
        };
        list.children(rows).when(more, |d| {
            d.child(
                div().flex().justify_center().child(
                    button("buffer-more", if v.list_loading { "Loading…" } else { "Load more" }, false)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buffer_list(true, cx))),
                ),
            )
        })
    }
}

fn centered(child: impl IntoElement) -> gpui::Div {
    div().size_full().flex().items_center().justify_center().child(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_post_event_alerts() {
        let row = json!({"id": "e1", "channelService": "linkedin", "error": "token expired"});
        let rows = new_failures(&json!({"all": [row.clone()], "new": [row]}));
        assert_eq!(failed_text(&rows), "A Buffer post failed. LinkedIn: token expired");
        assert!(new_failures(&json!({"all": [], "new": []})).is_empty());
    }

    #[test]
    fn what_can_be_edited() {
        assert!(editable(&json!({"status": "scheduled"})));
        assert!(editable(&json!({"status": "draft"})));
        assert!(!editable(&json!({"status": "sent"})));
        assert!(!editable(&json!({"status": "error"})));
        assert_eq!(editable_due(&json!({"status": "draft", "dueAt": "2026-12-14T09:00:00Z"})), "");
        assert_eq!(editable_due(&json!({"status": "scheduled", "dueAt": "bad"})), "");
        assert_eq!(editable_due(&json!({"status": "scheduled", "dueAt": "2026-12-14T09:00:00Z"})).len(), 16);
    }

    #[test]
    fn a_retry_goes_only_to_the_channels_that_refused() {
        let channels = vec![
            json!({"id": "li", "displayName": "Me", "service": "linkedin"}),
            json!({"id": "ma", "name": "me", "service": "mastodon"}),
        ];
        let rows = vec![
            json!({"channelId": "li", "postId": "p1", "error": ""}),
            json!({"channelId": "ma", "postId": "", "error": "too long"}),
            json!({"channelId": "gone", "postId": "", "error": "not found"}),
        ];
        let mut picked: BTreeSet<String> = ["li", "ma", "gone"].map(String::from).into();
        let why = pick_refused(&mut picked, &rows, &channels);
        assert_eq!(picked, ["gone", "ma"].map(String::from).into());
        assert_eq!(why, "me · mastodon: too long; gone: not found");
    }

    #[test]
    fn failed_posts_toast() {
        let one = vec![json!({"id": "p1", "channelService": "linkedin", "error": "Token expired"})];
        assert_eq!(failed_text(&one), "A Buffer post failed. LinkedIn: Token expired");
        let two = vec![json!({"id": "p1", "channelService": "mastodon"}), json!({"id": "p2"})];
        assert_eq!(failed_text(&two), "2 Buffer posts failed.");
    }

    #[test]
    fn rows_say_when() {
        assert_eq!(post_when(&json!({"status": "error"})).0, "Failed");
        assert_eq!(post_when(&json!({"status": "draft"})).0, "Draft");
        assert!(post_when(&json!({"status": "scheduled", "dueAt": "2026-12-13T10:00:00.000Z"})).0.starts_with("Scheduled Dec 13"));
        assert_eq!(post_when(&json!({"status": "scheduled"})).0, "Scheduled");
        assert_eq!(channel_name(&json!({"name": "me", "displayName": ""})), "me");
        assert_eq!(char_count("  héllo \n"), 5);
        assert_eq!(Tab::Failed.statuses(), ["error"]);
    }
}
