//! A plugin's settings form, drawn from its manifest's `settings`
//! (design/plugins-native.md §3): switches, choices, text and secrets.
//!
//! - Values are saved with the plugin state (vault-encrypted by relay-core)
//!   and sent to the plugin when it starts and whenever they change.
//! - Secrets go to the keychain under the plugin's namespace, where the
//!   plugin reads them with `secret_get(key)`. They're never shown again:
//!   the form says whether one is set.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gpui::{ClickEvent, Context, Entity, SharedString, Subscription, div, prelude::*, px, rgb};
use relay_plugin::gate::namespaced;
use relay_plugin::manifest::{Manifest, Setting, SettingKind};
use serde_json::{Value, json};

use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};
use crate::{Relay, plugins};

/// The text fields of every plugin's form, and which secrets are set.
#[derive(Default)]
pub struct Forms {
    inputs: BTreeMap<(String, String), (Entity<TextInput>, Subscription)>,
    secrets_set: BTreeSet<(String, String)>,
    /// Bumped on every edit; a save waits until editing pauses.
    edit: u64,
}

impl Relay {
    /// Installed plugins that are on but have nothing set up yet: they have
    /// text or secret settings and none is filled in (Discord before its
    /// token, Webhook before a URL). They wait in the sidebar's bottom group.
    pub(crate) fn plugins_needing_setup(&self) -> Vec<(String, String)> {
        let Some(state) = &self.plugin_state else { return vec![] };
        plugins::catalog()
            .plugins()
            .iter()
            .filter(|p| !p.builtin && plugins::enabled(&p.manifest.id))
            .filter(|p| {
                let m = &p.manifest;
                let fields: Vec<&Setting> = m.contributes.settings.iter().filter(|s| matches!(s.kind, SettingKind::String | SettingKind::Secret)).collect();
                let values = state.settings_for(m);
                !fields.is_empty()
                    && fields.iter().all(|s| match s.kind {
                        SettingKind::Secret => !self.plugin_forms.secrets_set.contains(&(m.id.clone(), s.key.clone())),
                        _ => values.get(&s.key).and_then(Value::as_str).is_none_or(|v| v.trim().is_empty()),
                    })
            })
            .map(|p| (p.manifest.id.clone(), p.manifest.name.clone()))
            .collect()
    }

    /// Makes the text fields of plugins' forms; once the saved state is in.
    pub(crate) fn ensure_plugin_forms(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &self.plugin_state else { return };
        let mut lookups = vec![];
        for p in plugins::catalog().plugins() {
            for s in &p.manifest.contributes.settings {
                let key = (p.manifest.id.clone(), s.key.clone());
                if self.plugin_forms.inputs.contains_key(&key) || !matches!(s.kind, SettingKind::String | SettingKind::Secret) {
                    continue;
                }
                let secret = s.kind == SettingKind::Secret;
                let text = state.settings_for(&p.manifest).get(&s.key).and_then(Value::as_str).unwrap_or("").to_string();
                let input = cx.new(|cx| {
                    let mut i = TextInput::new(if secret { "Not set" } else { "" }, cx);
                    if !secret {
                        i.set_text(text, cx);
                    }
                    if secret { i.masked() } else { i }
                });
                let k = key.clone();
                let sub = cx.subscribe(&input, move |this, input, ev: &InputEvent, cx| match (ev, secret) {
                    (InputEvent::Changed, false) => {
                        let text = input.read(cx).text().to_string();
                        this.set_plugin_setting(&k.0, &k.1, Value::from(text), cx);
                    }
                    (InputEvent::Submit, true) => {
                        let text = input.read(cx).text().to_string();
                        if !text.is_empty() {
                            this.set_plugin_secret(&k.0, &k.1, text, cx);
                            input.update(cx, |i, cx| i.set_text("", cx));
                        }
                    }
                    (InputEvent::Changed, true) => cx.notify(),
                    _ => {}
                });
                if secret {
                    lookups.push(key.clone());
                }
                self.plugin_forms.inputs.insert(key, (input, sub));
            }
        }
        // Whether each secret is set; the value itself stays in Go.
        let Some(core) = self.plane.core.clone() else { return };
        for (id, key) in lookups {
            let Ok(name) = namespaced(&id, &key) else { continue };
            let get = core.call_core("PluginHostService.SecretGet", vec![json!(name)]);
            cx.spawn(async move |this, cx| {
                let found = get.await.ok().and_then(|v| v.get("found").and_then(Value::as_bool)).unwrap_or(false);
                this.update(cx, |this, cx| {
                    if found {
                        this.plugin_forms.secrets_set.insert((id, key));
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Sets a value, sends it to the plugin, and saves once editing pauses.
    fn set_plugin_setting(&mut self, id: &str, key: &str, value: Value, cx: &mut Context<Self>) {
        let Some(state) = self.plugin_state.as_mut() else { return };
        state.settings.entry(id.to_string()).or_default().insert(key.to_string(), value);
        self.push_plugin_settings(id, cx);
        self.plugin_page_changed(id, cx);
        self.plugin_forms.edit += 1;
        let edit = self.plugin_forms.edit;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            this.update(cx, |this, cx| {
                if this.plugin_forms.edit == edit {
                    this.save_plugin_state(cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stores a secret (or clears it, with an empty value) in the keychain.
    fn set_plugin_secret(&mut self, id: &str, key: &str, value: String, cx: &mut Context<Self>) {
        let (Some(core), Ok(name)) = (self.plane.core.clone(), namespaced(id, key)) else { return };
        let clear = value.is_empty();
        let call = core.call_core("PluginHostService.SecretSet", vec![json!(name), json!(value)]);
        let (id, key) = (id.to_string(), key.to_string());
        cx.spawn(async move |this, cx| {
            let r = call.await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(_) if clear => {
                        this.plugin_forms.secrets_set.remove(&(id.clone(), key));
                    }
                    Ok(_) => {
                        this.plugin_forms.secrets_set.insert((id.clone(), key));
                    }
                    Err(e) => this.toast(format!("Couldn't save the secret: {e:#}"), true, true, cx),
                }
                // Settings go out again, so the plugin reads the new secret
                // (Discord connects once its token is in).
                this.push_plugin_settings(&id, cx);
                this.plugin_page_changed(&id, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A plugin's settings, one row each.
    pub(crate) fn plugin_form(&self, m: &Manifest, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if m.contributes.settings.is_empty() {
            return None;
        }
        let state = self.plugin_state.as_ref()?;
        let values = state.settings_for(m);
        let mut form = div().flex().flex_col().pl(px(16.)).border_l_1().border_color(rgb(t::BORDER));
        for s in &m.contributes.settings {
            let control = self.setting_control(m, s, values.get(&s.key), cx);
            form = form.child(Self::row(&s.title, s.help.clone().unwrap_or_default(), control));
        }
        Some(form)
    }

    pub(crate) fn setting_control(&self, m: &Manifest, s: &Setting, value: Option<&Value>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (id, key) = (m.id.clone(), s.key.clone());
        let el_id = |part: &str| SharedString::from(format!("plugin-setting-{}-{}-{part}", m.id, s.key));
        match s.kind {
            SettingKind::Bool => {
                let on = value.and_then(Value::as_bool).unwrap_or(false);
                crate::plugin_view::toggle(el_id("switch"), on, true)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_plugin_setting(&id, &key, Value::from(!on), cx)))
                    .into_any_element()
            }
            SettingKind::Choice => {
                let current = value.and_then(Value::as_str).unwrap_or("").to_string();
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(s.choices.iter().map(|c| {
                        let picked = *c == current;
                        let (id, key, c2) = (id.clone(), key.clone(), c.clone());
                        div()
                            .id(el_id(c))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(t::R_BUTTON))
                            .border_1()
                            .border_color(rgb(if picked { t::TEXT_MUTED } else { t::BORDER_STRONG }))
                            .when(picked, |d| d.bg(rgb(t::NAV_ACTIVE)).text_color(rgb(t::TEXT_STRONG)))
                            .when(!picked, |d| d.cursor_pointer().text_color(rgb(t::TEXT_MUTED)))
                            .child(c.clone())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set_plugin_setting(&id, &key, Value::from(c2.clone()), cx)
                            }))
                    }))
                    .into_any_element()
            }
            SettingKind::String | SettingKind::Secret => {
                let Some((input, _)) = self.plugin_forms.inputs.get(&(id.clone(), key.clone())) else {
                    return div().into_any_element();
                };
                let field = div()
                    .flex_1()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(t::R_BUTTON))
                    .border_1()
                    .border_color(rgb(t::BORDER_STRONG))
                    .bg(rgb(t::BG))
                    .child(input.clone());
                if s.kind == SettingKind::String {
                    return field.into_any_element();
                }
                let set = self.plugin_forms.secrets_set.contains(&(id.clone(), key.clone()));
                let typed = !input.read(cx).text().is_empty();
                let note = match (typed, set) {
                    (true, _) => "Press Enter to save it in the keychain.",
                    (false, true) => "Set, in the keychain. Type a new one to replace it.",
                    (false, false) => "Not set.",
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div().flex().items_center().gap(px(8.)).child(field).when(set, |d| {
                            d.child(
                                div()
                                    .id(el_id("clear"))
                                    .px(px(10.))
                                    .py(px(6.))
                                    .rounded(px(t::R_BUTTON))
                                    .cursor_pointer()
                                    .text_color(rgb(t::TEXT_MUTED))
                                    .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                                    .child("Clear")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.set_plugin_secret(&id, &key, String::new(), cx)
                                    })),
                            )
                        }),
                    )
                    .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(note))
                    .into_any_element()
            }
        }
    }
}
