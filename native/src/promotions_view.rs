//! An article's promotions (frontend/src/views/editor/Promotions.tsx): each
//! Buffer post Relay made about it, as Buffer has it now
//! (BufferService.PromotionPosts, asked only when the list opens), with a way
//! to the Buffer tab and to the post on its network. Post text isn't shown
//! or logged.

use gpui::{ClickEvent, Context, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::buffer_view::Tab;
use crate::posts_view::{Dialog, button, str_of};
use crate::theme as t;
use crate::{Relay, Route};

pub struct Promotions {
    pub post_id: String,
    /// None while Buffer is asked.
    pub rows: Option<Vec<Value>>,
    pub error: Option<String>,
}

/// The footer's link: "Promoted once", "Promoted 3 times".
pub fn promoted_label(n: usize) -> String {
    if n == 1 { "Promoted once".into() } else { format!("Promoted {n} times") }
}

/// A network's name for a Buffer service id.
pub fn network_name(service: &str) -> String {
    match service {
        "linkedin" => "LinkedIn".into(),
        "twitter" => "X".into(),
        "facebook" => "Facebook".into(),
        "instagram" => "Instagram".into(),
        "mastodon" => "Mastodon".into(),
        "bluesky" => "Bluesky".into(),
        "threads" => "Threads".into(),
        "" => String::new(),
        s => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Where a promotion is, and its colour.
pub fn promotion_state(r: &Value, now: jiff::Timestamp) -> (String, u32) {
    if !str_of(r, "lookupError").is_empty() {
        return ("Couldn't check Buffer".into(), t::TEXT_DIM);
    }
    if r["found"] != true {
        return ("Deleted from Buffer".into(), t::DANGER);
    }
    let local = |iso: &str| {
        iso.parse::<jiff::Timestamp>()
            .ok()
            .map(|ts| ts.to_zoned(jiff::tz::TimeZone::system()).strftime("%a %b %-d, %H:%M").to_string())
            .unwrap_or_default()
    };
    match str_of(r, "status") {
        "sent" => {
            let at = [str_of(r, "sentAt"), str_of(r, "dueAt")].into_iter().find(|s| !s.is_empty()).unwrap_or("");
            let ago = crate::plane::synced_ago(at, now);
            (if ago.is_empty() { "Posted".into() } else { format!("Posted {ago}") }, t::OK)
        }
        "draft" => ("Draft in Buffer".into(), t::TEXT_DIM),
        "needs_approval" => ("Awaiting approval".into(), t::TEXT_DIM),
        "error" => {
            let e = str_of(r, "error");
            (if e.is_empty() { "Failed".into() } else { format!("Failed: {e}") }, t::DANGER)
        }
        "sending" => ("Posting now".into(), t::TEXT_DIM),
        _ => match local(str_of(r, "dueAt")) {
            d if d.is_empty() => ("In the queue".into(), t::TEXT_DIM),
            d => (format!("Scheduled for {d}"), t::TEXT_DIM),
        },
    }
}

impl Relay {
    pub(crate) fn open_promotions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut() else { return };
        let Some(o) = v.open.as_ref() else { return };
        let post_id = str_of(&o.post, "id").to_string();
        v.promotions = Some(Promotions { post_id: post_id.clone(), rows: None, error: None });
        self.open_post_dialog(Dialog::Promotions, window, cx);
        let call = core.call("BufferService.PromotionPosts", vec![json!(post_id)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(p) = this.posts.as_mut().and_then(|v| v.promotions.as_mut()).filter(|p| p.post_id == post_id) else { return };
                match res {
                    Ok(rows) => p.rows = Some(rows.as_array().cloned().unwrap_or_default()),
                    Err(e) => p.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the Buffer tab that lists a promotion's post.
    fn promotion_in_buffer(&mut self, status: String, window: &mut Window, cx: &mut Context<Self>) {
        let tab = Tab::ALL.into_iter().find(|t| t.statuses().contains(&status.as_str())).unwrap_or(Tab::Queue);
        self.close_post_dialog(window, cx);
        self.go(Route::Buffer, window, cx);
        self.show_buffer_tab(tab, cx);
    }

    pub(crate) fn promotions_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let p = self.posts.as_ref()?.promotions.as_ref()?;
        let now = jiff::Timestamp::now();
        let mut list = div().id("promotions-list").max_h(px(420.)).overflow_y_scroll().flex().flex_col().gap(px(6.));
        match (&p.error, &p.rows) {
            (Some(e), _) => list = list.child(div().text_size(px(13.)).text_color(rgb(t::DANGER)).child(e.clone())),
            (None, None) => list = list.child(div().text_color(rgb(t::TEXT_DIM)).child("Checking Buffer…")),
            (None, Some(rows)) if rows.is_empty() => list = list.child(div().text_color(rgb(t::TEXT_DIM)).child("No promotions.")),
            (None, Some(rows)) => {
                list = list.children(rows.iter().enumerate().map(|(i, r)| {
                    let (state, color) = promotion_state(r, now);
                    let network = network_name(str_of(r, "service"));
                    let sent = crate::plane::synced_ago(str_of(r, "at"), now);
                    let status = str_of(r, "status").to_string();
                    let link = str_of(r, "externalLink").to_string();
                    let open_label = format!("Open on {}", if network.is_empty() { "the network" } else { &network });
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(t::R_BUTTON))
                        .border_1()
                        .border_color(rgb(t::BORDER))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .text_size(px(13.))
                                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(rgb(t::TEXT)).child(str_of(r, "channel").to_string()))
                                .when(!network.is_empty(), |d| d.child(div().flex_none().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(network.clone())))
                                .when(!sent.is_empty(), |d| {
                                    d.child(div().ml_auto().flex_none().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(format!("sent to Buffer {sent}")))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .text_size(px(12.))
                                .child(div().flex_1().text_color(rgb(color)).child(state))
                                .when(r["found"] == true, |d| {
                                    d.child(
                                        div()
                                            .id(("promo-buffer", i))
                                            .cursor_pointer()
                                            .text_color(rgb(t::TEXT_DIM))
                                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                                            .child("Show in Buffer tab")
                                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.promotion_in_buffer(status.clone(), window, cx))),
                                    )
                                })
                                .when(link.starts_with("https://"), |d| {
                                    d.child(
                                        div()
                                            .id(("promo-open", i))
                                            .cursor_pointer()
                                            .text_color(rgb(t::TEXT_DIM))
                                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                                            .child(open_label)
                                            .on_click(move |_, _, cx| cx.open_url(&link)),
                                    )
                                }),
                        )
                }));
            }
        }
        let body = div().flex().flex_col().gap(px(12.)).child(list).child(
            div().flex().justify_end().child(
                button("promotions-close", "Close", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))),
            ),
        );
        Some(self.dialog_frame_w("Promotions in Buffer", 480., body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_networks() {
        assert_eq!(promoted_label(1), "Promoted once");
        assert_eq!(promoted_label(3), "Promoted 3 times");
        assert_eq!(network_name("linkedin"), "LinkedIn");
        assert_eq!(network_name("pinterest"), "Pinterest");
        assert_eq!(network_name(""), "");
    }

    #[test]
    fn where_each_promotion_is() {
        let now: jiff::Timestamp = "2026-12-17T12:00:00Z".parse().unwrap();
        let st = |r: Value| promotion_state(&r, now);
        assert_eq!(st(json!({"lookupError": "rate limited"})).0, "Couldn't check Buffer");
        assert_eq!(st(json!({"found": false})), ("Deleted from Buffer".into(), t::DANGER));
        assert_eq!(st(json!({"found": true, "status": "sent", "sentAt": "2026-12-17T10:00:00Z"})), ("Posted 2h ago".into(), t::OK));
        assert_eq!(st(json!({"found": true, "status": "error", "error": "token expired"})).0, "Failed: token expired");
        assert_eq!(st(json!({"found": true, "status": "scheduled", "dueAt": ""})).0, "In the queue");
        assert!(st(json!({"found": true, "status": "scheduled", "dueAt": "2026-12-20T09:00:00Z"})).0.starts_with("Scheduled for "));
        assert_eq!(st(json!({"found": true, "status": "draft"})).0, "Draft in Buffer");
    }
}
