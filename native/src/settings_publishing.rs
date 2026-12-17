//! Settings → Publishing (frontend/src/views/settings/InsightsKey.tsx): the
//! optional Buffer personal API key, used only to read post metrics. Buffer
//! withholds metrics from apps that sign in with OAuth; everything else
//! stays on OAuth. relay-core checks the key with Buffer and keeps it in the
//! keychain (`SettingsService.SetBufferInsightsKey`); the Buffer plugin reads
//! it through its `secret:buffer-insights-key` grant. The key never comes
//! back to the app: Settings only says whether one is saved.

use gpui::{ClickEvent, Context, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::button;
use crate::theme as t;

const KEY_GUIDE: &str = "https://developers.buffer.com/guides/authentication.html";

impl Relay {
    pub(crate) fn save_insights_key(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.settings.as_mut() else { return };
        let key = s.insights_key.read(cx).text().trim().to_string();
        if key.is_empty() || s.insights_busy {
            return;
        }
        s.insights_busy = true;
        cx.notify();
        let call = core.call("SettingsService.SetBufferInsightsKey", vec![json!(key)]);
        self.insights_key_call(call, "Insights key saved. Relay uses it only to read post metrics.", cx);
    }

    fn clear_insights_key(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.settings.as_mut().filter(|s| !s.insights_busy) else { return };
        s.insights_busy = true;
        cx.notify();
        let call = core.call("SettingsService.ClearBufferInsightsKey", vec![]);
        self.insights_key_call(call, "Insights key removed.", cx);
    }

    /// Waits for a key change, then has the Buffer plugin drop metrics read
    /// with the old key.
    fn insights_key_call(
        &mut self,
        call: impl std::future::Future<Output = anyhow::Result<Value>> + 'static,
        done: &'static str,
        cx: &mut Context<Self>,
    ) {
        let forget = self.plane.core.clone().map(|c| c.call("BufferService.ForgetInsights", vec![]));
        cx.spawn(async move |this, cx| {
            let res = call.await;
            if res.is_ok()
                && let Some(f) = forget
            {
                // The Buffer plugin may be off; its cache then doesn't exist.
                let _ = f.await;
            }
            this.update(cx, |this, cx| {
                let Some(s) = this.settings.as_mut() else { return };
                s.insights_busy = false;
                match res {
                    Ok(v) => {
                        s.saved["bufferInsightsKeySet"] = v["bufferInsightsKeySet"].clone();
                        s.insights_key.update(cx, |i, cx| i.set_text("", cx));
                        this.toast(done, false, false, cx);
                    }
                    Err(e) => this.toast(format!("Couldn't change the insights key: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn publishing_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(s) = &self.settings else { return self.not_loaded() };
        let set = s.saved["bufferInsightsKeySet"] == true;
        let typed = !s.insights_key.read(cx).text().trim().is_empty();
        let control = if set {
            div().flex().items_center().gap(px(12.)).child(div().text_color(rgb(t::TEXT_MUTED)).child("A key is saved.")).child(
                button("insights-key-remove", if s.insights_busy { "Removing…" } else { "Remove" }, false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.clear_insights_key(cx))),
            )
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(t::R_BUTTON))
                        .border_1()
                        .border_color(rgb(t::BORDER_STRONG))
                        .bg(rgb(t::BG))
                        .child(s.insights_key.clone()),
                )
                .child(
                    button("insights-key-save", if s.insights_busy { "Checking…" } else { "Save" }, typed)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_insights_key(cx))),
                )
        };
        let guide = div()
            .id("insights-key-guide")
            .w_full()
            .pt(px(8.))
            .text_size(px(12.))
            .text_color(rgb(0x93c5fd))
            .cursor_pointer()
            .child("How to get a Buffer API key")
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.open_url(KEY_GUIDE)));
        let app = s.buffer_app.as_ref().and_then(|f| self.buffer_app_card(f, crate::buffer_app::AppAt::Settings, "OAuth app", cx));
        div()
            .flex()
            .flex_col()
            .when_some(app, |d, card| {
                d.child(Self::row(
                    "Buffer sign-in",
                    "Which Buffer app Relay signs in with. Switching apps signs out of Buffer; connect again on the Buffer page.",
                    card,
                ))
            })
            .child(Self::row(
                "Buffer insights key (optional)",
                "Buffer shares post metrics (impressions, reactions, clicks, LinkedIn included) only with a personal API key, not with apps that sign in with OAuth. Relay uses this key for metrics and nothing else, and keeps it in the system keychain.",
                div().flex().flex_col().child(control).child(guide),
            ))
            .into_any_element()
    }
}
