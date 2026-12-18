//! The model provider form (frontend/src/components/AISettings.tsx), in the
//! setup guide's AI step and Settings → AI. relay-core's AIService does the
//! work: keys go to the keychain and never come back here, only whether one
//! is set. A picked model is saved once it answers a one-line test that holds
//! no user data (or the user saves it anyway). Marking a provider private,
//! so it may read private projects, asks first; turning it off doesn't.

use gpui::{ClickEvent, Context, Entity, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::{button, str_of};
use crate::settings::checkbox;
use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};

/// Where a form lives, so replies find it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AiAt {
    Guide,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Idle,
    Testing,
    Saving,
}

/// How many models the picker lists at once; typing narrows it.
const MODELS_SHOWN: usize = 8;

pub struct AiForm {
    /// AIService.Status; None until it answers.
    pub status: Option<Value>,
    /// Status couldn't be read.
    pub load_error: Option<String>,
    /// The provider shown (not necessarily the one saved).
    pub picked: String,
    pub models: Vec<String>,
    pub loading: bool,
    /// Listing the models failed (it's also the connection test).
    pub error: Option<String>,
    pub key_error: Option<String>,
    /// The model picked for this provider; saved once it passes a test.
    pub chosen: String,
    pub phase: Phase,
    /// "Works: replied …", after a test.
    pub tested: Option<String>,
    pub test_error: Option<String>,
    pub confirm_private: bool,
    /// Bumped on each Models call, so a slow reply for another provider is dropped.
    seq: u64,
    pub key: Entity<TextInput>,
    pub endpoint: Entity<TextInput>,
    pub filter: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

/// A provider from Status by ID.
pub fn provider<'a>(status: &'a Value, id: &str) -> Option<&'a Value> {
    status["providers"].as_array()?.iter().find(|p| str_of(p, "id") == id)
}

/// The provider to show first: the saved one, else the first.
pub fn initial(status: &Value) -> Option<String> {
    let saved = provider(status, str_of(status, "provider"));
    let p = saved.or_else(|| status["providers"].as_array()?.first())?;
    Some(str_of(p, "id").to_string())
}

/// What the endpoint field starts with: the custom address, else empty
/// (the default shows as the hint).
pub fn endpoint_text(p: &Value) -> String {
    if p["custom"] == true { str_of(p, "endpoint").to_string() } else { String::new() }
}

/// The model saved for this provider, if it's the selected one.
pub fn saved_model<'a>(status: &'a Value, id: &str) -> &'a str {
    if str_of(status, "provider") == id { str_of(status, "model") } else { "" }
}

/// Whether Relay can ask the provider for models: it needs no key, or has one.
pub fn can_list(p: &Value) -> bool {
    p["needsKey"] != true || p["keySet"] == true
}

/// Whether the typed endpoint differs from the saved one.
pub fn endpoint_dirty(typed: &str, p: &Value) -> bool {
    typed.trim().trim_end_matches('/') != endpoint_text(p)
}

/// An http:// address that isn't this machine: articles travel in plain text.
pub fn insecure(typed: &str, p: &Value) -> bool {
    typed.trim().starts_with("http://") && p["local"] != true
}

/// The models matching the query (case-insensitive, anywhere), at most
/// `limit`, and how many matched.
pub fn filter_models<'a>(models: &'a [String], query: &str, limit: usize) -> (Vec<&'a str>, usize) {
    let q = query.trim().to_lowercase();
    let all: Vec<&str> = models.iter().map(String::as_str).filter(|m| q.is_empty() || m.to_lowercase().contains(&q)).collect();
    let n = all.len();
    (all.into_iter().take(limit).collect(), n)
}

pub fn test_label(phase: Phase, unsaved: bool) -> &'static str {
    match phase {
        Phase::Testing => "Testing…",
        Phase::Saving => "Saving…",
        Phase::Idle if unsaved => "Test and save",
        Phase::Idle => "Test",
    }
}

pub fn model_hint(unsaved: bool, saved: &str) -> &'static str {
    if unsaved {
        "Not saved yet. Relay sends a one-line test prompt, then saves the model."
    } else if !saved.is_empty() {
        "Saved. Used when you ask for a summary."
    } else {
        "Pick a model, then test it."
    }
}

pub fn tested_text(test: &Value) -> String {
    let ms = test["ms"].as_i64().unwrap_or(0);
    format!("Works: replied “{}” in {:.1} s. Saved.", str_of(test, "reply"), ms as f64 / 1000.)
}

/// The line under the heading.
pub fn headline(status: &Value) -> String {
    if status["ready"] == true {
        format!("Using {}.", str_of(status, "label"))
    } else {
        "Optional. Relay only sends an article to a provider when you ask it to summarise.".into()
    }
}

/// The private-provider switch's explanation, as AISettings.tsx words it.
pub fn private_hint(p: &Value) -> String {
    let name = str_of(p, "name");
    let endpoint = str_of(p, "endpoint");
    let default = str_of(p, "defaultEndpoint");
    let private = p["private"] == true;
    let mut s = if private {
        format!("{endpoint} receives data from private projects too. Changing the endpoint turns this off.")
    } else {
        format!(
            "For a self-hosted model behind an {name}-style endpoint, say. While off, Relay never sends this provider anything from a private project, even while it's unlocked."
        )
    };
    if p["privateByDefault"] == true {
        if private {
            let cloud = if name == "Ollama" { "Ollama Cloud or " } else { "" };
            s += &format!(" On by default at {name}'s usual local address; turn it off if this is {cloud}another service.");
        } else if endpoint != default {
            s += &format!(" On by default only at {default}.");
        }
    }
    s
}

/// Whether the provider can be warmed before it's asked (AIService.SetPreload).
pub fn preloadable(p: &Value) -> bool {
    p["local"] == true && matches!(str_of(p, "id"), "ollama" | "lmstudio")
}

fn input_box(input: &Entity<TextInput>) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(t::R_BUTTON))
        .border_1()
        .border_color(rgb(t::BORDER_STRONG))
        .bg(rgb(t::BG))
        .child(input.clone())
}

fn small(color: u32, text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(12.)).text_color(rgb(color)).child(text.into())
}

impl Relay {
    pub(crate) fn new_ai_form(&mut self, at: AiAt, window: &mut Window, cx: &mut Context<Self>) -> AiForm {
        let key = cx.new(|cx| TextInput::new("Paste an API key", cx).masked());
        let endpoint = cx.new(|cx| TextInput::new("", cx));
        let filter = cx.new(|cx| TextInput::new("Filter models", cx));
        let mut subs = vec![];
        for (input, which) in [(&key, 0), (&endpoint, 1), (&filter, 2)] {
            subs.push(cx.subscribe_in(input, window, move |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Submit if which == 0 => this.ai_save_key(at, cx),
                InputEvent::Submit if which == 1 => this.ai_save_endpoint(at, false, cx),
                InputEvent::Cancel if at == AiAt::Guide => this.close_guide(window, cx),
                InputEvent::Changed => cx.notify(),
                _ => {}
            }));
        }
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("AIService.Status", vec![]);
            cx.spawn(async move |this, cx| {
                let res = call.await;
                this.update(cx, |this, cx| match res {
                    Ok(st) => {
                        let first = initial(&st);
                        this.ai_set_status(at, st, cx);
                        if let Some(id) = first {
                            this.ai_choose(at, id, cx);
                        }
                    }
                    Err(e) => {
                        if let Some(f) = this.ai_form(at) {
                            f.load_error = Some(format!("Couldn't read the AI settings: {e:#}"));
                        }
                        if at == AiAt::Guide {
                            this.guide_ai_known(false, cx);
                        }
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        AiForm {
            status: None,
            load_error: None,
            picked: String::new(),
            models: vec![],
            loading: false,
            error: None,
            key_error: None,
            chosen: String::new(),
            phase: Phase::Idle,
            tested: None,
            test_error: None,
            confirm_private: false,
            seq: 0,
            key,
            endpoint,
            filter,
            _subs: subs,
        }
    }

    fn ai_form(&mut self, at: AiAt) -> Option<&mut AiForm> {
        match at {
            AiAt::Guide => self.guide.as_mut().and_then(|g| g.ai.as_mut()),
            AiAt::Settings => self.settings.as_mut().and_then(|s| s.ai.as_mut()),
        }
    }

    fn ai_set_status(&mut self, at: AiAt, status: Value, cx: &mut Context<Self>) {
        let ready = status["ready"] == true;
        if let Some(f) = self.ai_form(at) {
            f.status = Some(status);
            f.load_error = None;
        }
        if at == AiAt::Guide {
            self.guide_ai_known(ready, cx);
        }
        cx.notify();
    }

    /// Shows a provider: its endpoint, the model saved for it, and its
    /// models once it can be asked.
    fn ai_choose(&mut self, at: AiAt, id: String, cx: &mut Context<Self>) {
        let Some(f) = self.ai_form(at) else { return };
        let Some(st) = f.status.clone() else { return };
        let Some(p) = provider(&st, &id).cloned() else { return };
        f.picked = id.clone();
        f.chosen = saved_model(&st, &id).to_string();
        f.models.clear();
        f.loading = false;
        f.error = None;
        f.key_error = None;
        f.tested = None;
        f.test_error = None;
        f.confirm_private = false;
        f.phase = Phase::Idle;
        f.seq += 1;
        let key_hint = if p["keySet"] == true { "•••••••• (saved — type to replace)" } else { "Paste an API key" };
        f.key.update(cx, |i, cx| {
            i.set_text("", cx);
            i.set_placeholder(key_hint, cx);
        });
        f.endpoint.update(cx, |i, cx| {
            i.set_text(endpoint_text(&p), cx);
            i.set_placeholder(str_of(&p, "defaultEndpoint").to_string(), cx);
        });
        f.filter.update(cx, |i, cx| i.set_text("", cx));
        cx.notify();
        if can_list(&p) {
            self.ai_load_models(at, cx);
        }
    }

    /// Lists the picked provider's models, which also tests the connection.
    fn ai_load_models(&mut self, at: AiAt, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(f) = self.ai_form(at) else { return };
        f.seq += 1;
        let seq = f.seq;
        f.loading = true;
        f.error = None;
        f.models.clear();
        cx.notify();
        let call = core.call("AIService.Models", vec![json!(f.picked)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(f) = this.ai_form(at).filter(|f| f.seq == seq) else { return };
                f.loading = false;
                match res {
                    Ok(v) => f.models = v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default(),
                    Err(e) => f.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Calls an AIService method that replies with the new Status. `done`
    /// runs after a reply; errors go to `fail`.
    fn ai_call(
        &mut self,
        at: AiAt,
        method: &str,
        args: Vec<Value>,
        done: fn(&mut Self, AiAt, &mut Context<Self>),
        fail: fn(&mut Self, AiAt, String, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call(method, args);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(st) => {
                        this.ai_set_status(at, st, cx);
                        done(this, at, cx);
                    }
                    Err(e) => fail(this, at, format!("{e:#}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ai_picked(&mut self, at: AiAt) -> Option<String> {
        self.ai_form(at).filter(|f| f.status.is_some() && !f.picked.is_empty()).map(|f| f.picked.clone())
    }

    fn ai_save_key(&mut self, at: AiAt, cx: &mut Context<Self>) {
        let Some(id) = self.ai_picked(at) else { return };
        let Some(f) = self.ai_form(at) else { return };
        let key = f.key.read(cx).text().trim().to_string();
        if key.is_empty() {
            return;
        }
        f.key_error = None;
        let reload: fn(&mut Self, AiAt, &mut Context<Self>) = |this, at, cx| this.ai_after_key(at, cx);
        self.ai_call(at, "AIService.SetKey", vec![json!(id), json!(key)], reload, |this, at, e, _| {
            if let Some(f) = this.ai_form(at) {
                f.key_error = Some(format!("Couldn't save the key: {e}"));
            }
        }, cx);
    }

    /// After a key is saved: clear the field, mark it saved, list models.
    fn ai_after_key(&mut self, at: AiAt, cx: &mut Context<Self>) {
        let Some(f) = self.ai_form(at) else { return };
        f.key.update(cx, |i, cx| {
            i.set_text("", cx);
            i.set_placeholder("•••••••• (saved — type to replace)", cx);
        });
        self.ai_load_models(at, cx);
    }

    fn ai_clear_key(&mut self, at: AiAt, cx: &mut Context<Self>) {
        let Some(id) = self.ai_picked(at) else { return };
        if let Some(f) = self.ai_form(at) {
            f.key_error = None;
        }
        self.ai_call(at, "AIService.ClearKey", vec![json!(id)], |this, at, cx| {
            let Some(f) = this.ai_form(at) else { return };
            f.models.clear();
            f.error = None;
            f.seq += 1;
            f.loading = false;
            f.key.update(cx, |i, cx| i.set_placeholder("Paste an API key", cx));
        }, |this, at, e, _| {
            if let Some(f) = this.ai_form(at) {
                f.key_error = Some(format!("Couldn't remove the key: {e}"));
            }
        }, cx);
    }

    /// Saves the typed endpoint, or the default when `reset`.
    fn ai_save_endpoint(&mut self, at: AiAt, reset: bool, cx: &mut Context<Self>) {
        let Some(id) = self.ai_picked(at) else { return };
        let Some(f) = self.ai_form(at) else { return };
        let value = if reset { String::new() } else { f.endpoint.read(cx).text().trim().to_string() };
        self.ai_call(at, "AIService.SetEndpoint", vec![json!(id), json!(value)], |this, at, cx| {
            let Some(f) = this.ai_form(at) else { return };
            let Some(p) = f.status.as_ref().and_then(|st| provider(st, &f.picked)).cloned() else { return };
            f.endpoint.update(cx, |i, cx| i.set_text(endpoint_text(&p), cx));
            if can_list(&p) {
                this.ai_load_models(at, cx);
            }
        }, |this, _, e, cx| this.toast(format!("Couldn't save the endpoint: {e}"), true, false, cx), cx);
    }

    fn ai_set_private(&mut self, at: AiAt, on: bool, cx: &mut Context<Self>) {
        let Some(id) = self.ai_picked(at) else { return };
        if let Some(f) = self.ai_form(at) {
            f.confirm_private = false;
        }
        self.ai_call(at, "AIService.SetPrivate", vec![json!(id), json!(on)], |_, _, _| {}, |this, _, e, cx| {
            this.toast(format!("Couldn't change the setting: {e}"), true, false, cx)
        }, cx);
    }

    fn ai_set_preload(&mut self, at: AiAt, on: bool, cx: &mut Context<Self>) {
        self.ai_call(at, "AIService.SetPreload", vec![json!(on)], |_, _, _| {}, |this, _, e, cx| {
            this.toast(format!("Couldn't save the setting: {e}"), true, false, cx)
        }, cx);
    }

    fn ai_pick_model(&mut self, at: AiAt, model: String, cx: &mut Context<Self>) {
        if let Some(f) = self.ai_form(at).filter(|f| f.phase == Phase::Idle) {
            f.chosen = model;
            f.tested = None;
            f.test_error = None;
            cx.notify();
        }
    }

    /// Saves the picked model without testing it.
    fn ai_save_model(&mut self, at: AiAt, cx: &mut Context<Self>) {
        let Some(id) = self.ai_picked(at) else { return };
        let Some(f) = self.ai_form(at).filter(|f| f.phase == Phase::Idle && !f.chosen.is_empty()) else { return };
        let model = f.chosen.clone();
        f.phase = Phase::Saving;
        f.test_error = None;
        cx.notify();
        self.ai_call(at, "AIService.Select", vec![json!(id), json!(model)], |this, at, _| {
            if let Some(f) = this.ai_form(at) {
                f.phase = Phase::Idle;
            }
        }, |this, at, e, cx| {
            if let Some(f) = this.ai_form(at) {
                f.phase = Phase::Idle;
            }
            this.toast(format!("Couldn't save the model: {e}"), true, false, cx)
        }, cx);
    }

    /// Sends the one-line test prompt, then saves the model if it answered.
    fn ai_test_and_save(&mut self, at: AiAt, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(id) = self.ai_picked(at) else { return };
        let Some(f) = self.ai_form(at).filter(|f| f.phase == Phase::Idle && !f.chosen.is_empty()) else { return };
        let model = f.chosen.clone();
        let unsaved = f.status.as_ref().is_some_and(|st| saved_model(st, &id) != model);
        f.phase = Phase::Testing;
        f.tested = None;
        f.test_error = None;
        cx.notify();
        let test = core.call("AIService.TestModel", vec![json!(id), json!(model)]);
        let select = core.clone();
        cx.spawn(async move |this, cx| {
            let res = test.await;
            let still = |this: &mut Self| this.ai_form(at).is_some_and(|f| f.picked == id && f.chosen == model);
            let res = match res {
                Ok(test) if unsaved => {
                    let ok = this
                        .update(cx, |this, cx| {
                            let s = still(this);
                            if let Some(f) = this.ai_form(at).filter(|_| s) {
                                f.phase = Phase::Saving;
                                cx.notify();
                            }
                            s
                        })
                        .unwrap_or(false);
                    if !ok {
                        return;
                    }
                    match select.call("AIService.Select", vec![json!(id), json!(model)]).await {
                        Ok(st) => Ok((test, Some(st))),
                        Err(e) => Err(e),
                    }
                }
                Ok(test) => Ok((test, None)),
                Err(e) => Err(e),
            };
            this.update(cx, |this, cx| {
                if !still(this) {
                    return;
                }
                match res {
                    Ok((test, st)) => {
                        if let Some(st) = st {
                            this.ai_set_status(at, st, cx);
                        }
                        if let Some(f) = this.ai_form(at) {
                            f.tested = Some(tested_text(&test));
                        }
                    }
                    Err(e) => {
                        if let Some(f) = this.ai_form(at) {
                            f.test_error = Some(format!("{e:#}"));
                        }
                    }
                }
                if let Some(f) = this.ai_form(at) {
                    f.phase = Phase::Idle;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A label and its control: stacked in the guide, side by side in Settings.
    fn ai_row(at: AiAt, label: &str, control: gpui::Div) -> gpui::Div {
        let label = div().text_color(rgb(t::TEXT_MUTED)).child(label.to_string());
        match at {
            AiAt::Guide => div().flex().flex_col().gap(px(6.)).child(label).child(control),
            AiAt::Settings => div().flex().gap(px(16.)).child(label.w(px(140.)).flex_none().pt(px(6.))).child(control.flex_1().min_w_0()),
        }
    }

    pub(crate) fn ai_form_view(&self, f: &AiForm, at: AiAt, cx: &mut Context<Self>) -> gpui::Div {
        let key = |s: &str| SharedString::from(format!("{s}-{at:?}"));
        let mut root = div().flex().flex_col().gap(px(14.));
        if let Some(e) = &f.load_error {
            return root.child(small(t::DANGER, e.clone()));
        }
        let Some(st) = f.status.as_ref() else {
            return root.child(small(t::TEXT_DIM, "Loading…"));
        };
        let Some(p) = provider(st, &f.picked) else { return root };
        let name = str_of(p, "name").to_string();
        root = root.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Model provider"))
                .child(div().text_color(rgb(t::TEXT_DIM)).child(headline(st))),
        );

        // The providers, as chips.
        let current = str_of(st, "provider").to_string();
        let ready = st["ready"] == true;
        let chips = st["providers"].as_array().cloned().unwrap_or_default();
        root = root.child(div().flex().flex_wrap().gap(px(8.)).children(chips.iter().enumerate().map(|(i, c)| {
            let id = str_of(c, "id").to_string();
            let on = id == f.picked;
            let mut label = str_of(c, "name").to_string();
            if c["local"] == true {
                label += " · local";
            }
            if c["private"] == true {
                label += " · private";
            }
            div()
                .id((key("ai-provider"), i))
                .h(px(30.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(t::R_BUTTON))
                .border_1()
                .cursor_pointer()
                .border_color(rgb(if on { t::BORDER_STRONG } else { t::BORDER }))
                .when(on, |d| d.bg(rgb(t::SURFACE)).text_color(rgb(t::TEXT_STRONG)))
                .when(!on, |d| d.text_color(rgb(t::TEXT_MUTED)).hover(|d| d.text_color(rgb(t::TEXT_STRONG))))
                .child(label)
                .when(ready && id == current, |d| d.child(div().text_color(rgb(t::OK)).child("✓")))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_choose(at, id.clone(), cx)))
        })));

        // What the provider said when Relay listed its models.
        let connecting = can_list(p);
        let mut connection = div().flex().flex_col().gap(px(4.));
        if let Some(e) = &f.key_error {
            connection = connection.child(small(t::DANGER, e.clone()));
        }
        if connecting && f.loading {
            connection = connection.child(small(t::TEXT_DIM, format!("Connecting to {name}…")));
        } else if connecting && let Some(e) = &f.error {
            connection = connection.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(small(t::DANGER, e.clone()))
                    .child(button(key("ai-retry"), "Retry", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_load_models(at, cx)))),
            );
        } else if connecting && !f.models.is_empty() {
            let n = f.models.len();
            connection = connection.child(small(t::OK, format!("✓ Connected: {n} {} available.", if n == 1 { "model" } else { "models" })));
        }
        let key_row = p["needsKey"] == true || p["custom"] == true;
        let mut connection = Some(connection);

        // Endpoint.
        let typed = f.endpoint.read(cx).text().to_string();
        let mut endpoint = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(input_box(&f.endpoint))
                    .child(
                        button(key("ai-endpoint-save"), "Save", false)
                            .when(!endpoint_dirty(&typed, p), |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_save_endpoint(at, false, cx))),
                    )
                    .when(p["custom"] == true, |d| {
                        d.child(button(key("ai-endpoint-reset"), "Reset", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_save_endpoint(at, true, cx))))
                    }),
            )
            .child(small(
                t::TEXT_DIM,
                format!("Leave empty to use the default.{}", if p["keySet"] == true { " Your API key is sent to this address." } else { "" }),
            ));
        if insecure(&typed, p) {
            let with_key = if p["keySet"] == true { " and your API key" } else { "" };
            endpoint = endpoint.child(small(t::WARN, format!("This address is unencrypted, so articles{with_key} travel in plain text.")));
        }
        if !key_row && let Some(c) = connection.take() {
            endpoint = endpoint.child(c);
        }
        root = root.child(Self::ai_row(at, "Endpoint", endpoint));

        // API key.
        if key_row {
            let key_set = p["keySet"] == true;
            let can_save = !f.key.read(cx).text().trim().is_empty();
            let control = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(input_box(&f.key))
                        .child(
                            button(key("ai-key-save"), "Save", can_save)
                                .when(!can_save, |d| d.opacity(0.5))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_save_key(at, cx))),
                        )
                        .when(key_set, |d| {
                            d.child(button(key("ai-key-remove"), "Remove", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_clear_key(at, cx))))
                        }),
                )
                .child(small(t::TEXT_DIM, "Stored in the system keychain."))
                .children(connection.take());
            root = root.child(Self::ai_row(at, "API key", control));
        }

        root = root.child(small(
            t::TEXT_DIM,
            if p["local"] == true {
                format!("Runs on this machine, so articles never leave it. {name} needs to be running.")
            } else if p["needsKey"] != true {
                "This address is on another machine, so articles you summarise are sent there.".to_string()
            } else {
                String::new()
            },
        ));

        // Private provider: turning it on asks first.
        let private = p["private"] == true;
        let mut control = div().flex().flex_col().gap(px(6.)).child(
            checkbox("ai-private", "This is a model provider I run or control", private, true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if private {
                    this.ai_set_private(at, false, cx);
                } else if let Some(f) = this.ai_form(at) {
                    f.confirm_private = true;
                    cx.notify();
                }
            })),
        );
        control = control.child(small(t::TEXT_DIM, private_hint(p)));
        if f.confirm_private {
            control = control.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(t::R_CARD))
                    .border_1()
                    .border_color(rgb(t::BORDER_STRONG))
                    .child(div().text_color(rgb(t::TEXT_STRONG)).child(format!("Mark {name} as a private provider?")))
                    .child(small(
                        t::TEXT_MUTED,
                        format!(
                            "From now on, {} receives data from private projects too: locked projects and modules, whenever you use AI on them. Only do this for a model you run or control, such as one on your own machine or network that only looks like an OpenAI endpoint. If the endpoint changes, Relay turns this off again.",
                            str_of(p, "endpoint")
                        ),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(button(key("ai-private-cancel"), "Cancel", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(f) = this.ai_form(at) {
                                    f.confirm_private = false;
                                }
                                cx.notify();
                            })))
                            .child(
                                button(key("ai-private-confirm"), "Mark as private", false)
                                    .text_color(rgb(t::DANGER))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_set_private(at, true, cx))),
                            ),
                    ),
            );
        }
        root = root.child(Self::ai_row(at, "Private provider", control));

        // Model: a filterable list, then Test (and save).
        if connecting {
            let saved = saved_model(st, &f.picked).to_string();
            let unsaved = !f.chosen.is_empty() && f.chosen != saved;
            let busy = f.phase != Phase::Idle;
            let mut control = div().flex().flex_col().gap(px(6.));
            if !f.loading {
                if f.models.len() > MODELS_SHOWN {
                    control = control.child(div().flex().child(input_box(&f.filter)));
                }
                let (shown, total) = filter_models(&f.models, f.filter.read(cx).text(), MODELS_SHOWN);
                let mut list = div().flex().flex_col().gap(px(2.));
                for (i, m) in shown.iter().enumerate() {
                    let on = *m == f.chosen;
                    let m = m.to_string();
                    list = list.child(
                        div()
                            .id((key("ai-model"), i))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(t::R_BUTTON))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                            .when(on, |d| d.bg(rgb(t::NAV_ACTIVE)))
                            .child(div().size(px(7.)).rounded_full().bg(rgb(if on { t::OK } else { t::BORDER_STRONG })))
                            .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(rgb(t::TEXT)).child(m.clone()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_pick_model(at, m.clone(), cx))),
                    );
                }
                if total > shown.len() {
                    list = list.child(small(t::TEXT_DIM, format!("and {} more: type to narrow the list.", total - shown.len())));
                } else if total == 0 && !f.models.is_empty() {
                    list = list.child(small(t::TEXT_DIM, "No model matches."));
                }
                if !f.chosen.is_empty() && !shown.contains(&f.chosen.as_str()) {
                    control = control.child(small(t::TEXT_MUTED, format!("Picked: {}", f.chosen)));
                }
                control = control.child(list).child(
                    div().flex().child(
                        button(key("ai-test"), test_label(f.phase, unsaved), true)
                            .when(f.chosen.is_empty() || busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_test_and_save(at, cx))),
                    ),
                );
            }
            if let Some(e) = &f.test_error {
                let e = if e.ends_with('.') { e.clone() } else { format!("{e}.") };
                control = control.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(small(t::DANGER, e))
                        .when(unsaved, |d| {
                            d.child(
                                div()
                                    .id(key("ai-save-anyway"))
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .text_color(rgb(0x93c5fd))
                                    .child("Save anyway")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_save_model(at, cx))),
                            )
                        }),
                );
            } else if let Some(ok) = &f.tested {
                control = control.child(small(t::OK, format!("✓ {ok}")));
            } else if !f.loading {
                control = control.child(small(t::TEXT_DIM, model_hint(unsaved, &saved)));
            }
            root = root.child(Self::ai_row(at, "Model", control));
        }

        if preloadable(p) {
            let on = st["preload"] == true;
            let keeps = if name == "Ollama" { "Ollama keeps it loaded for 10 minutes" } else { "LM Studio keeps it loaded as it's set to" };
            let control = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    checkbox("ai-preload", "Load the model when Relay is about to ask it", on, true)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ai_set_preload(at, !on, cx))),
                )
                .child(small(
                    t::TEXT_DIM,
                    format!("Starts loading the model into memory when you open Ship or point at an AI draft button, so it's ready by the time you ask. Nothing of yours is sent; {keeps}."),
                ));
            root = root.child(Self::ai_row(at, "Preload", control));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Value {
        json!({
            "providers": [
                {"id": "anthropic", "name": "Anthropic", "needsKey": true, "keySet": false, "local": false,
                 "endpoint": "https://api.anthropic.com", "defaultEndpoint": "https://api.anthropic.com", "custom": false, "private": false},
                {"id": "ollama", "name": "Ollama", "needsKey": false, "keySet": false, "local": true, "privateByDefault": true,
                 "endpoint": "http://localhost:11434", "defaultEndpoint": "http://localhost:11434", "custom": false, "private": true},
                {"id": "openai", "name": "OpenAI", "needsKey": true, "keySet": true, "local": false,
                 "endpoint": "http://gpu.lan:8000/v1", "defaultEndpoint": "https://api.openai.com/v1", "custom": true, "private": false},
            ],
            "provider": "ollama", "model": "llama3", "ready": true, "label": "Ollama · llama3", "preload": true,
        })
    }

    #[test]
    fn starts_at_the_saved_provider() {
        let st = status();
        assert_eq!(initial(&st).as_deref(), Some("ollama"));
        let none = json!({"providers": st["providers"], "provider": "", "model": ""});
        assert_eq!(initial(&none).as_deref(), Some("anthropic"), "nothing saved: the first");
        assert_eq!(initial(&json!({"providers": []})), None);
        assert_eq!(saved_model(&st, "ollama"), "llama3");
        assert_eq!(saved_model(&st, "openai"), "", "another provider's model isn't this one's");
    }

    #[test]
    fn endpoints_and_keys() {
        let st = status();
        let (anthropic, ollama, openai) = (provider(&st, "anthropic").unwrap(), provider(&st, "ollama").unwrap(), provider(&st, "openai").unwrap());
        assert_eq!(endpoint_text(ollama), "", "the default shows as the hint");
        assert_eq!(endpoint_text(openai), "http://gpu.lan:8000/v1");
        assert!(!endpoint_dirty("", ollama));
        assert!(!endpoint_dirty("http://gpu.lan:8000/v1/ ", openai), "a trailing slash isn't a change");
        assert!(endpoint_dirty("http://other:1234", ollama));
        assert!(!can_list(anthropic), "needs a key it doesn't have");
        assert!(can_list(ollama) && can_list(openai));
        assert!(insecure("http://gpu.lan:8000/v1", openai));
        assert!(!insecure("http://localhost:11434", ollama), "this machine");
        assert!(!insecure("https://api.openai.com/v1", openai));
        assert!(preloadable(ollama) && !preloadable(openai));
    }

    #[test]
    fn filters_models() {
        let models: Vec<String> = ["llama3", "Llama3.1-8b", "mistral", "qwen2"].iter().map(|s| s.to_string()).collect();
        assert_eq!(filter_models(&models, "", 10), (vec!["llama3", "Llama3.1-8b", "mistral", "qwen2"], 4));
        assert_eq!(filter_models(&models, " LLAMA ", 10), (vec!["llama3", "Llama3.1-8b"], 2));
        assert_eq!(filter_models(&models, "", 2), (vec!["llama3", "Llama3.1-8b"], 4), "capped, with the total");
        assert_eq!(filter_models(&models, "gpt", 10), (vec![], 0));
    }

    #[test]
    fn labels() {
        assert_eq!(test_label(Phase::Idle, true), "Test and save");
        assert_eq!(test_label(Phase::Idle, false), "Test");
        assert_eq!(test_label(Phase::Testing, true), "Testing…");
        assert_eq!(test_label(Phase::Saving, false), "Saving…");
        assert!(model_hint(true, "x").starts_with("Not saved yet"));
        assert!(model_hint(false, "llama3").starts_with("Saved."));
        assert_eq!(model_hint(false, ""), "Pick a model, then test it.");
        assert_eq!(tested_text(&json!({"reply": "OK", "ms": 1234})), "Works: replied “OK” in 1.2 s. Saved.");
        assert_eq!(headline(&status()), "Using Ollama · llama3.");
        assert!(headline(&json!({"ready": false})).starts_with("Optional."));
    }

    #[test]
    fn private_hints() {
        let st = status();
        let ollama = provider(&st, "ollama").unwrap();
        let h = private_hint(ollama);
        assert!(h.starts_with("http://localhost:11434 receives data from private projects too."));
        assert!(h.contains("turn it off if this is Ollama Cloud or another service."));
        let mut moved = ollama.clone();
        moved["private"] = json!(false);
        moved["endpoint"] = json!("http://box:11434");
        let h = private_hint(&moved);
        assert!(h.contains("Relay never sends this provider anything from a private project"));
        assert!(h.ends_with("On by default only at http://localhost:11434."));
        let openai = provider(&st, "openai").unwrap();
        assert!(!private_hint(openai).contains("On by default"), "not private by default");
    }
}
