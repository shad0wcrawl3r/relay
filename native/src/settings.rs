//! Settings through relay-core: SettingsService.Get / Save, as Settings.tsx.
//! The fields here are the ones that are plain values (sync, agent, lock,
//! terminal); logs and AI prompts stay in the Relay app until their
//! own pieces move (they need dialogs, the browser and the keychain flows).
//! Save sends the whole form back, secrets blank, which Go reads as "keep".

use gpui::{AnimationExt, ClickEvent, Context, Entity, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};
use crate::Relay;
use crate::posts_view::button;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// A whole number, at least this.
    Number(i64),
}

pub struct Field {
    pub key: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: Kind,
    pub input: Entity<TextInput>,
}

/// Settings' sections, in the order the left list shows them. Logs and AI
/// prompts are still in the Relay app; they move here with their views.
pub const SETTINGS_TABS: [&str; 9] = ["Plane", "Agent", "Privacy", "Publishing", "AI", "Terminal", "Plugins", "Storage", "About"];

pub const FIELDS: &[(&str, &str, &str, &str, Kind)] = &[
    ("syncInterval", "Plane", "Sync every", "Seconds between Plane syncs (minimum 30). Plane rate-limits API calls.", Kind::Number(30)),
    ("agentName", "Agent", "Comment author", "Plane display name the agent comments as. Bot accounts are always treated as the agent.", Kind::Text),
    ("agentLabel", "Agent", "Agent label", "Items with this label get the “agent” tag.", Kind::Text),
    ("autoLockMinutes", "Privacy", "Lock again after", "Minutes after unlocking. Quitting Relay locks everything.", Kind::Number(1)),
    ("terminalShell", "Terminal", "Shell", "Used for new sessions; empty uses your login shell. Open ones keep their shell.", Kind::Text),
];

pub struct SettingsView {
    /// SettingsService.Get's reply, as sent.
    pub saved: Value,
    pub fields: Vec<Field>,
    pub tmux_keys: bool,
    pub close_on_exit: bool,
    /// The tmux config Relay found; empty when there's none.
    pub tmux_conf: String,
    pub saving: bool,
    pub error: Option<String>,
    /// Signing in to or out of Plane is under way.
    pub plane_busy: bool,
    /// Clear all data was clicked once and asks to confirm.
    pub confirm_clear: bool,
    pub clearing: bool,
    /// Buffer's optional personal key, for post metrics only (masked).
    pub insights_key: Entity<TextInput>,
    pub insights_busy: bool,
    /// The Buffer app card (Publishing).
    pub buffer_app: Option<crate::buffer_app::BufferAppForm>,
    /// The model provider form (AI).
    pub ai: Option<crate::ai_form::AiForm>,
    /// PlaneService.UnlockMethod's reply (Privacy).
    pub unlock_method: Option<Value>,
    /// The lock key being changed, while SetLockable runs.
    pub lock_busy: Option<String>,
    _subs: Vec<Subscription>,
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The SettingsInput Go's Save expects, from what Get sent and the edits.
/// Secrets go back empty: Go keeps the saved ones.
/// The checkboxes, which aren't text fields.
#[derive(Clone, Copy)]
pub struct Checks {
    pub tmux_keys: bool,
    pub close_on_exit: bool,
}

pub fn save_input(saved: &Value, edits: &[(&str, Kind, String)], checks: Checks) -> Result<Value, String> {
    let g = |k: &str| saved.get(k).cloned().unwrap_or(Value::Null);
    let mut input = json!({
        "planeBaseUrl": g("planeBaseUrl"),
        "planeAppUrl": g("planeAppUrl"),
        "planeClientId": g("planeClientId"),
        "planeSecret": "",
        "planeWorkspace": g("planeWorkspace"),
        "planeRedirectPort": g("planeRedirectPort"),
        "planeScope": g("planeScope"),
        "devtoKey": "",
        "syncInterval": g("syncInterval"),
        "agentName": g("agentName"),
        "agentLabel": g("agentLabel"),
        "terminalTmuxKeys": checks.tmux_keys,
        "terminalCloseOnExit": checks.close_on_exit,
        "terminalShell": g("terminalShell"),
        "autoLockMinutes": g("autoLockMinutes"),
    });
    for (key, kind, text) in edits {
        let text = text.trim();
        input[*key] = match kind {
            Kind::Text => Value::String(text.to_string()),
            Kind::Number(min) => match text.parse::<i64>() {
                Ok(n) if n >= *min => json!(n),
                _ => return Err(format!("{} needs a whole number, at least {min}.", label_for(key))),
            },
        };
    }
    Ok(input)
}

fn label_for(key: &str) -> &'static str {
    FIELDS.iter().find(|f| f.0 == key).map(|f| f.2).unwrap_or("This field")
}

impl Relay {
    /// Loads Settings the first time the view opens.
    pub(crate) fn load_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() || self.settings_loading {
            return;
        }
        let Some(core) = self.plane.core.clone() else { return };
        self.settings_loading = true;
        let get = core.call("SettingsService.Get", vec![]);
        let tmux = core.get::<String>("TerminalService.TmuxConfig", vec![]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let saved = get.await;
            let tmux_conf = tmux.await.unwrap_or_default();
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.settings_loading = false;
                    match saved {
                        Ok(v) => {
                            let mut view = this.settings_view(v, tmux_conf, window, cx);
                            view.buffer_app = Some(this.new_buffer_app_form(crate::buffer_app::AppAt::Settings, window, cx));
                            this.settings = Some(view);
                            let ai = this.new_ai_form(crate::ai_form::AiAt::Settings, window, cx);
                            if let Some(s) = this.settings.as_mut() {
                                s.ai = Some(ai);
                            }
                            this.load_unlock_method(cx);
                            if matches!(this.settings_tab, "About" | "Privacy") {
                                this.load_about(cx);
                            }
                            if this.settings_tab == "Plugins" {
                                this.fetch_index(false, cx);
                            }
                        }
                        Err(e) => this.toast(format!("Couldn't load settings: {e:#}"), true, true, cx),
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    fn settings_view(&mut self, saved: Value, tmux_conf: String, window: &mut Window, cx: &mut Context<Self>) -> SettingsView {
        let mut subs = vec![];
        let fields = FIELDS
            .iter()
            .map(|&(key, section, label, hint, kind)| {
                let text = as_text(saved.get(key).unwrap_or(&Value::Null));
                let input = cx.new(|cx| {
                    let mut i = TextInput::new("", cx);
                    i.set_text(text, cx);
                    i
                });
                subs.push(cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Submit => this.save_settings(window, cx),
                    InputEvent::Changed => cx.notify(),
                    _ => {}
                }));
                Field { key, section, label, hint, kind, input }
            })
            .collect();
        let insights_key = cx.new(|cx| TextInput::new("Paste a Buffer API key", cx).masked());
        subs.push(cx.subscribe_in(&insights_key, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::Submit => this.save_insights_key(cx),
            InputEvent::Changed => cx.notify(),
            _ => {}
        }));
        SettingsView {
            tmux_keys: saved.get("terminalTmuxKeys").and_then(Value::as_bool).unwrap_or(false),
            close_on_exit: saved.get("terminalCloseOnExit").and_then(Value::as_bool).unwrap_or(true),
            saved,
            fields,
            tmux_conf,
            saving: false,
            error: None,
            plane_busy: false,
            confirm_clear: false,
            clearing: false,
            insights_key,
            insights_busy: false,
            buffer_app: None,
            ai: None,
            unlock_method: None,
            lock_busy: None,
            _subs: subs,
        }
    }

    fn settings_edits(&self, cx: &Context<Self>) -> Vec<(&'static str, Kind, String)> {
        let Some(s) = &self.settings else { return vec![] };
        s.fields.iter().map(|f| (f.key, f.kind, f.input.read(cx).text().to_string())).collect()
    }

    fn settings_dirty(&self, cx: &Context<Self>) -> bool {
        let Some(s) = &self.settings else { return false };
        let tmux = s.saved.get("terminalTmuxKeys").and_then(Value::as_bool).unwrap_or(false) != s.tmux_keys;
        let close = s.saved.get("terminalCloseOnExit").and_then(Value::as_bool).unwrap_or(true) != s.close_on_exit;
        tmux || close || self
            .settings_edits(cx)
            .iter()
            .any(|(k, _, text)| as_text(s.saved.get(*k).unwrap_or(&Value::Null)) != text.trim())
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edits = self.settings_edits(cx);
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.settings.as_mut() else { return };
        if s.saving {
            return;
        }
        let input = match save_input(&s.saved, &edits, Checks { tmux_keys: s.tmux_keys, close_on_exit: s.close_on_exit }) {
            Ok(v) => v,
            Err(e) => {
                s.error = Some(e);
                cx.notify();
                return;
            }
        };
        s.saving = true;
        s.error = None;
        cx.notify();
        let call = core.call("SettingsService.Save", vec![input]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let tmux_conf = this.settings.as_ref().map(|s| s.tmux_conf.clone()).unwrap_or_default();
                    match res {
                        Ok(v) => {
                            this.apply_terminal_settings(&v);
                            let card = this.settings.as_mut().and_then(|s| s.buffer_app.take());
                            let ai = this.settings.as_mut().and_then(|s| s.ai.take());
                            let method = this.settings.as_mut().and_then(|s| s.unlock_method.take());
                            let mut view = this.settings_view(v, tmux_conf, window, cx);
                            view.buffer_app = card;
                            view.ai = ai;
                            view.unlock_method = method;
                            this.settings = Some(view);
                            this.toast("Settings saved", false, false, cx);
                        }
                        Err(e) => {
                            if let Some(s) = this.settings.as_mut() {
                                s.saving = false;
                                s.error = Some(format!("Couldn't save: {e:#}"));
                            }
                        }
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn row(label: &str, hint: impl Into<String>, control: impl IntoElement) -> gpui::Div {
        div()
            .flex()
            .gap(px(24.))
            .py(px(10.))
            .child(
                div()
                    .w(px(220.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_color(rgb(t::TEXT)).child(label.to_string()))
                    .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(hint.into())),
            )
            .child(div().flex_1().min_w_0().child(control))
    }

    /// Settings, one section at a time, picked on the left.
    pub(crate) fn settings_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tab = self.settings_tab;
        // The built-in tabs, then plugins' own (plugin_page.rs).
        let plugin_tabs = crate::plugin_page::tabs();
        let names: Vec<&'static str> = SETTINGS_TABS.iter().copied().chain(plugin_tabs.iter().map(|(t, _)| *t)).collect();
        let nav = div().w(px(170.)).flex_none().flex().flex_col().gap(px(2.)).pt(px(28.)).px(px(12.)).children(
            names.into_iter().map(|name| {
                let active = name == tab;
                // Hover and selection fade (ui/fade.rs).
                let key = SharedString::from(format!("settings-tab-{name}"));
                let h = crate::ui::fade::hover_state(&key);
                let a = crate::ui::fade::state(&SharedString::from(format!("active:{key}")), active);
                let bg = crate::ui::fade::mix_rgba(crate::ui::fade::mix_rgba(crate::ui::fade::clear(t::NAV_HOVER), rgb(t::NAV_HOVER), h), rgb(t::NAV_ACTIVE), a);
                div()
                    .id(key.clone())
                    .on_hover(crate::ui::fade::hover(key))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(t::R_BUTTON))
                    .cursor_pointer()
                    .bg(bg)
                    .text_color(crate::ui::fade::mix(t::TEXT_MUTED, t::TEXT_STRONG, h.max(a)))
                    .child(name)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        crate::ui::fade::pump(window, cx);
                        this.settings_tab = name;
                        if name == "About" || name == "Privacy" {
                            this.load_about(cx);
                        }
                        if name == "Plugins" {
                            this.fetch_index(false, cx);
                        }
                        if let Some(m) = crate::plugin_page::plugin_for(name) {
                            this.load_plugin_page(&m.id, cx);
                        }
                        cx.notify();
                    }))
            }),
        );
        let (body, wide) = match tab {
            "Plugins" => (self.plugins_page(cx), true),
            "Storage" => (self.storage_section(cx), false),
            "Publishing" => (self.publishing_section(cx), false),
            "AI" => (self.ai_section(cx), false),
            "About" => (self.about_section(cx), false),
            _ => match crate::plugin_page::plugin_for(tab) {
                Some(m) => (self.plugin_page(m, cx), false),
                None => (self.form_section(tab, cx), false),
            },
        };
        div()
            .id("settings")
            .size_full()
            .flex()
            .child(nav)
            .child(
                div().id("settings-body").flex_1().min_w_0().h_full().overflow_y_scroll().p(px(28.)).child(
                    div()
                        .when(!wide, |d| d.max_w(px(760.)))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(div().text_size(px(20.)).text_color(rgb(t::TEXT_STRONG)).child(tab))
                        // Another tab's content fades in.
                        .child(div().child(body).with_animation(
                            SharedString::from(format!("settings-body-{tab}")),
                            gpui::Animation::new(std::time::Duration::from_millis(180)).with_easing(gpui::ease_out_quint()),
                            |d, v| d.opacity(v).mt(px(4. * (1. - v))),
                        )),
                ),
            )
            .into_any_element()
    }

    /// Settings → AI: the model provider (prompts are still in the Relay app).
    fn ai_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(f) = self.settings.as_ref().and_then(|s| s.ai.as_ref()) else { return self.not_loaded() };
        div().pt(px(12.)).child(self.ai_form_view(f, crate::ai_form::AiAt::Settings, cx)).into_any_element()
    }

    pub(crate) fn not_loaded(&self) -> gpui::AnyElement {
        let msg = if self.plane.core.is_none() { "Settings need relay-core." } else { "Loading…" };
        div().pt(px(12.)).text_color(rgb(t::TEXT_DIM)).child(msg).into_any_element()
    }

    /// A section of the form: its fields, and Save.
    fn form_section(&self, tab: &'static str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(s) = &self.settings else { return self.not_loaded() };
        let get = |k: &str| as_text(s.saved.get(k).unwrap_or(&Value::Null));
        let mut body = div().flex().flex_col();
        if tab == "Privacy" {
            body = body.child(self.data_flows(cx)).child(self.lock_rows(cx));
        }
        if tab == "Plane" {
            let connected = s.saved.get("planeConnected").and_then(Value::as_bool).unwrap_or(false);
            let conn = if s.plane_busy && !connected {
                "Waiting for Plane in your browser…".to_string()
            } else if connected {
                format!("Connected to {}", get("connectedSlug"))
            } else {
                "Not connected.".to_string()
            };
            let action = if connected {
                button("plane-sign-out", if s.plane_busy { "Signing out…" } else { "Sign out" }, false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.plane_sign(false, cx)))
            } else {
                button("plane-sign-in", if s.plane_busy { "Waiting…" } else { "Connect Plane" }, true)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.plane_sign(true, cx)))
            };
            body = body.child(Self::row(
                "Connection",
                "Signing out removes Relay's Plane token from the keychain. Every copy of Relay on this Mac shares it.",
                div().flex().items_center().gap(px(12.)).child(div().text_color(rgb(t::TEXT_MUTED)).child(conn)).child(action),
            ));
        }
        for f in s.fields.iter().filter(|f| f.section == tab) {
            let input = div()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(t::R_BUTTON))
                .border_1()
                .border_color(rgb(t::BORDER_STRONG))
                .bg(rgb(t::BG))
                .child(f.input.clone());
            body = body.child(Self::row(f.label, f.hint, input));
        }
        if tab == "Terminal" {
            let has_conf = !s.tmux_conf.is_empty();
            let tmux_hint = if has_conf {
                format!("Reads the prefix and bindings from {} on top of tmux's defaults.", s.tmux_conf)
            } else {
                "No tmux config found (~/.tmux.conf or ~/.config/tmux/tmux.conf). Relay uses tmux's default keys.".to_string()
            };
            let tmux_box = checkbox("tmux-keys", "Use my tmux config", s.tmux_keys, has_conf).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(s) = this.settings.as_mut().filter(|_| has_conf) {
                    s.tmux_keys = !s.tmux_keys;
                    cx.notify();
                }
            }));
            body = body.child(Self::row("tmux keybindings", tmux_hint, tmux_box));
            let close = checkbox("close-on-exit", "Close a session when its shell exits", s.close_on_exit, true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.close_on_exit = !s.close_on_exit;
                    cx.notify();
                }
            }));
            body = body.child(Self::row(
                "When a shell exits",
                "Off keeps the session and its output until you close it. A shell that crashes is always kept.".to_string(),
                close,
            ));
        }

        let dirty = self.settings_dirty(cx);
        let save = div()
            .id("settings-save")
            .px(px(14.))
            .py(px(7.))
            .rounded(px(t::R_BUTTON))
            .when(dirty && !s.saving, |d| d.cursor_pointer().bg(rgb(t::TEXT_STRONG)).text_color(rgb(t::BG)))
            .when(!dirty || s.saving, |d| d.bg(rgb(t::SURFACE)).text_color(rgb(t::TEXT_DIM)))
            .child(if s.saving { "Saving…" } else { "Save" })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if dirty {
                    this.save_settings(window, cx);
                }
            }));
        body.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .pt(px(18.))
                .child(save)
                .when(dirty, |d| d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Saves changes in every section.")))
                .when_some(s.error.clone(), |d, e| d.child(div().text_color(rgb(t::DANGER)).child(e))),
        )
        .into_any_element()
    }

    /// Connects Plane (waits for the browser) or signs out, then rereads
    /// Settings for the connection it shows.
    fn plane_sign(&mut self, connect: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.settings.as_mut().filter(|s| !s.plane_busy) else { return };
        s.plane_busy = true;
        let call = core.call(if connect { "PlaneService.Connect" } else { "PlaneService.Disconnect" }, vec![]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            let saved = core.call("SettingsService.Get", vec![]).await;
            this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.plane_busy = false;
                    if let Ok(v) = saved {
                        s.saved["planeConnected"] = v["planeConnected"].clone();
                        s.saved["connectedSlug"] = v["connectedSlug"].clone();
                    }
                }
                match res {
                    Ok(_) if connect => this.toast("Connected to Plane", false, false, cx),
                    Ok(_) => this.toast("Signed out of Plane", false, false, cx),
                    Err(e) => this.toast(format!("Plane: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Deletes everything Relay stores (SettingsService.ClearAllData), then
    /// quits; relay-core clears again once it has exited.
    fn clear_all_data(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.settings.as_mut().filter(|s| s.confirm_clear && !s.clearing) else { return };
        s.clearing = true;
        let call = core.call("SettingsService.ClearAllData", vec![]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| match res {
                Ok(_) => {
                    // Saving the open post would write it back.
                    this.posts = None;
                    cx.quit();
                }
                Err(e) => {
                    if let Some(s) = this.settings.as_mut() {
                        s.clearing = false;
                        s.confirm_clear = false;
                    }
                    this.toast(format!("Some data couldn't be cleared: {e:#}"), true, true, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn storage_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(s) = &self.settings else { return self.not_loaded() };
        let get = |k: &str| as_text(s.saved.get(k).unwrap_or(&Value::Null));
        let mut body = div()
            .flex()
            .flex_col()
            .child(Self::row("Config file", "Settings live here; secrets are in the keychain.", div().text_color(rgb(t::TEXT_MUTED)).child(get("configPath"))))
            .child(Self::row("Posts", "Your Dev.to drafts, as markdown files.", div().text_color(rgb(t::TEXT_MUTED)).child(get("postsDir"))));
        let secrets = get("secretsFile");
        if !secrets.is_empty() {
            body = body.child(Self::row(
                "Secrets file",
                "No keychain here, so secrets are in this file (readable only by you).",
                div().text_color(rgb(t::WARN)).child(secrets),
            ));
        }
        body = body.child(Self::row(
            "Move to another computer",
            "Export saves your settings and API keys to Downloads, locked with six words. Import them on the other computer. Nothing leaves this one unless you move the file.",
            self.transfer_buttons(cx),
        ));
        let test_copy = s.saved.get("testCopy").and_then(Value::as_bool).unwrap_or(false);
        let hint = if test_copy {
            "This is a test copy (RELAY_APP_DIR): only its folder is deleted. Keychain entries belong to your own Relay and stay."
        } else {
            "Deletes Relay's settings, caches, posts, sign-ins and keys from this Mac, then quits. Articles on Dev.to and posts in Buffer stay."
        };
        let control = if s.confirm_clear {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    button("clear-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(s) = this.settings.as_mut() {
                            s.confirm_clear = false;
                        }
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .id("clear-confirm")
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(t::R_BUTTON))
                        .cursor_pointer()
                        .bg(rgb(t::DANGER))
                        .text_color(rgb(t::TEXT_STRONG))
                        .child(if s.clearing { "Clearing…" } else { "Delete everything and quit" })
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.clear_all_data(cx))),
                )
        } else {
            div().child(button("clear-data", "Clear all data…", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.confirm_clear = true;
                }
                cx.notify();
            })))
        };
        body = body.child(Self::row("Clear all data", hint, control));
        body.into_any_element()
    }
}

pub(crate) fn checkbox(id: &'static str, label: &'static str, on: bool, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .when(enabled, |d| d.cursor_pointer())
        .when(!enabled, |d| d.opacity(0.5))
        .child(
            div()
                .size(px(16.))
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(if on { 0x3b82f6 } else { t::BORDER_STRONG }))
                .when(on, |d| d.bg(rgb(0x3b82f6)))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .text_color(rgb(t::TEXT_STRONG))
                .when(on, |d| d.child("✓")),
        )
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> Value {
        json!({
            "planeBaseUrl": "https://api.plane.so", "planeAppUrl": "https://app.plane.so", "planeClientId": "cid",
            "planeSecretSet": true, "planeWorkspace": "ws", "planeRedirectPort": 4917, "planeScope": "read write",
            "devtoKeySet": true, "syncInterval": 120, "agentName": "Claude", "agentLabel": "agent",
            "terminalTmuxKeys": false, "terminalShell": "", "autoLockMinutes": 15,
        })
    }

    #[test]
    fn save_sends_the_whole_form_with_secrets_blank() {
        let edits = [("syncInterval", Kind::Number(30), " 300 ".to_string()), ("agentName", Kind::Text, "Bot".to_string())];
        let input = save_input(&saved(), &edits, Checks { tmux_keys: true, close_on_exit: false }).unwrap();
        assert_eq!(input["syncInterval"], 300);
        assert_eq!(input["agentName"], "Bot");
        assert_eq!(input["agentLabel"], "agent");
        assert_eq!(input["planeClientId"], "cid");
        assert_eq!(input["planeRedirectPort"], 4917);
        assert_eq!(input["terminalTmuxKeys"], true);
        assert_eq!(input["terminalCloseOnExit"], false);
        // Blank means "keep the saved one" to Go; the UI never holds secrets.
        assert_eq!(input["planeSecret"], "");
        assert_eq!(input["devtoKey"], "");
    }

    #[test]
    fn numbers_below_the_minimum_are_refused() {
        for bad in ["10", "abc", ""] {
            let err = save_input(&saved(), &[("syncInterval", Kind::Number(30), bad.to_string())], Checks { tmux_keys: false, close_on_exit: true }).unwrap_err();
            assert!(err.starts_with("Sync every"), "{err}");
        }
    }
}
