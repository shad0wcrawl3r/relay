//! The Buffer app card (frontend/src/views/settings/BufferApp.tsx), in the
//! setup guide's Buffer step and Settings → Publishing: sign in with Relay's
//! Buffer app (the default) or one the user creates. Switching apps signs
//! out, because a sign-in only refreshes with the app it was made with
//! (BufferService.SetApp). The client ID is the plugin's; the secret goes to
//! the keychain and is never read back here.

use gpui::{ClickEvent, ClipboardItem, Context, Entity, Subscription, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::{button, str_of};
use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};

const BUFFER_GUIDE: &str = "https://developers.buffer.com/guides/authentication.html";

/// Where a card lives, so its listeners find it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AppAt {
    Guide,
    Settings,
}

pub struct BufferAppForm {
    /// BufferService.App; None until it answers.
    pub app: Option<Value>,
    pub open: bool,
    pub client_id: Entity<TextInput>,
    pub secret: Entity<TextInput>,
    pub busy: bool,
    _subs: Vec<Subscription>,
}

/// Whether there's something to save: a different client ID, or a secret.
pub fn dirty(app: &Value, client_id: &str, secret: &str) -> bool {
    client_id.trim() != str_of(app, "clientId") || !secret.trim().is_empty()
}

/// Whether saving signs out: signed in with another app than the typed one.
pub fn switching(app: &Value, client_id: &str) -> bool {
    let signed_in = str_of(app, "signedInWith");
    let signed_in_id = if signed_in == "custom" { str_of(app, "clientId") } else { "" };
    !signed_in.is_empty() && client_id.trim() != signed_in_id
}

impl Relay {
    pub(crate) fn new_buffer_app_form(&mut self, at: AppAt, window: &mut Window, cx: &mut Context<Self>) -> BufferAppForm {
        let client_id = cx.new(|cx| TextInput::new("Client ID", cx));
        let secret = cx.new(|cx| TextInput::new("Client secret (optional)", cx).masked());
        let subs = [&client_id, &secret]
            .into_iter()
            .map(|i| {
                cx.subscribe_in(i, window, |_, _, ev: &InputEvent, _, cx| {
                    if let InputEvent::Changed = ev {
                        cx.notify()
                    }
                })
            })
            .collect();
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("BufferService.App", vec![]);
            cx.spawn(async move |this, cx| {
                let Ok(app) = call.await else { return };
                this.update(cx, |this, cx| this.buffer_app_loaded(at, app, cx)).ok();
            })
            .detach();
        }
        BufferAppForm { app: None, open: false, client_id, secret, busy: false, _subs: subs }
    }

    fn buffer_app_form(&mut self, at: AppAt) -> Option<&mut BufferAppForm> {
        match at {
            AppAt::Guide => self.guide.as_mut().and_then(|g| g.buffer_app.as_mut()),
            AppAt::Settings => self.settings.as_mut().and_then(|s| s.buffer_app.as_mut()),
        }
    }

    fn buffer_app_loaded(&mut self, at: AppAt, app: Value, cx: &mut Context<Self>) {
        let Some(f) = self.buffer_app_form(at) else { return };
        let id = str_of(&app, "clientId").to_string();
        f.open = f.open || app["custom"] == true;
        f.client_id.update(cx, |i, cx| i.set_text(id, cx));
        f.secret.update(cx, |i, cx| i.set_text("", cx));
        f.app = Some(app);
        cx.notify();
    }

    /// Saves the app ("" for Relay's). Signs out of Buffer when the app
    /// changes; the guide and Settings then reread whether it's connected.
    fn save_buffer_app(&mut self, at: AppAt, use_relays: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(f) = self.buffer_app_form(at).filter(|f| !f.busy && f.app.is_some()) else { return };
        let (id, secret) = if use_relays {
            (String::new(), String::new())
        } else {
            (f.client_id.read(cx).text().trim().to_string(), f.secret.read(cx).text().trim().to_string())
        };
        let was_signed_in = f.app.as_ref().is_some_and(|a| !str_of(a, "signedInWith").is_empty());
        f.busy = true;
        cx.notify();
        let call = core.call("BufferService.SetApp", vec![json!(id), json!(secret)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let Some(f) = this.buffer_app_form(at) {
                    f.busy = false;
                }
                match res {
                    Ok(next) => {
                        let signed_out = was_signed_in && str_of(&next, "signedInWith").is_empty();
                        let mut text = if next["custom"] == true { "Using your Buffer app." } else { "Using Relay's Buffer app." }.to_string();
                        if signed_out {
                            text += " Signed out of Buffer: connect again to sign in with this app.";
                        }
                        this.buffer_app_loaded(at, next, cx);
                        this.toast(text, false, false, cx);
                        if signed_out {
                            this.guide_buffer_status(cx);
                        }
                    }
                    Err(e) => this.toast(format!("Couldn't save the Buffer app: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn buffer_app_card(&self, f: &BufferAppForm, at: AppAt, label: &str, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let app = f.app.as_ref()?;
        let id_typed = f.client_id.read(cx).text().to_string();
        let secret_typed = f.secret.read(cx).text().to_string();
        let can_save = !f.busy && dirty(app, &id_typed, &secret_typed) && !id_typed.trim().is_empty();
        let custom = app["custom"] == true;
        let which = if custom { format!("Your own ({})", str_of(app, "clientId")) } else { "Relay's".into() };
        let key = |s: &str| format!("{s}-{at:?}");
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(t::R_CARD))
            .border_1()
            .border_color(rgb(t::BORDER))
            .child(
                div()
                    .id(key("buffer-app-toggle"))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .child(div().text_color(rgb(t::TEXT_DIM)).child(if f.open { "▾" } else { "▸" }))
                    .child(div().flex_none().text_size(px(13.)).text_color(rgb(t::TEXT_STRONG)).child(label.to_string()))
                    .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(which))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(f) = this.buffer_app_form(at) {
                            f.open = !f.open;
                        }
                        cx.notify();
                    })),
            );
        if !f.open {
            return Some(card);
        }
        let redirect = str_of(app, "redirectUri").to_string();
        let scopes = app["scopes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let field = |input: &Entity<TextInput>| {
            div().px(px(10.)).py(px(6.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER_STRONG)).bg(rgb(t::BG)).child(input.clone())
        };
        let small = |s: String| div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child(s);
        let signed_in_custom = str_of(app, "signedInWith") == "custom";
        card = card.child(
            div()
                .pl(px(18.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                    "Relay signs in to Buffer with its own app. If that app is rate limited, or you'd rather use yours, create an app in Buffer and paste its client ID here. Switching apps signs you out of Buffer; connect again afterwards.",
                ))
                .child(
                    div()
                        .id(key("buffer-app-guide"))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(rgb(0x93c5fd))
                        .child("1. Create an OAuth app in Buffer (Buffer's guide).")
                        .on_click(|_, _, cx| cx.open_url(BUFFER_GUIDE)),
                )
                .child(small("2. Set its redirect URI to exactly:".into()))
                .child(
                    div()
                        .id(key("buffer-app-redirect"))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(t::R_BUTTON))
                        .bg(rgb(t::BG))
                        .cursor_pointer()
                        .child(div().flex_1().min_w_0().font_family(crate::ui::editor::FONT_FAMILY).text_size(px(11.)).text_color(rgb(t::TEXT)).child(redirect.clone()))
                        .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child("Copy"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(redirect.clone()));
                            this.toast("Redirect URI copied", false, false, cx);
                        })),
                )
                .child(small(format!("3. Allow these scopes: {scopes}")))
                .child(small("4. Paste the client ID below. Add the client secret only if Buffer gave you one; Relay signs in with PKCE either way.".into()))
                .child(field(&f.client_id))
                .child(field(&f.secret))
                .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(if app["secretSet"] == true {
                    "A client secret is saved; leave it blank to keep it. The secret goes in the system keychain."
                } else {
                    "The secret, if any, goes in the system keychain."
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            button(key("buffer-app-save"), if f.busy { "Saving…" } else if switching(app, &id_typed) { "Save and sign out" } else { "Save" }, can_save)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if can_save {
                                        this.save_buffer_app(at, false, cx)
                                    }
                                })),
                        )
                        .when(custom, |d| {
                            d.child(div().flex_1()).child(
                                button(key("buffer-app-relays"), if signed_in_custom { "Use Relay's app and sign out" } else { "Use Relay's app" }, false)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.save_buffer_app(at, true, cx))),
                            )
                        }),
                ),
        );
        Some(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_and_switching() {
        let relays_signed_in = json!({"custom": false, "clientId": "", "signedInWith": "relay"});
        assert!(dirty(&relays_signed_in, "mine", ""));
        assert!(!dirty(&relays_signed_in, " ", ""));
        assert!(switching(&relays_signed_in, "mine"), "signed in with Relay's: a custom one signs out");
        let mine = json!({"custom": true, "clientId": "mine", "signedInWith": "custom"});
        assert!(!dirty(&mine, "mine", ""));
        assert!(dirty(&mine, "mine", "s3cret"), "a new secret is a change");
        assert!(!switching(&mine, "mine"));
        assert!(switching(&mine, "other"));
        assert!(!switching(&json!({"custom": true, "clientId": "mine", "signedInWith": ""}), "other"), "not signed in");
    }
}
