//! Insights: how a published post did (frontend/src/views/editor/Insights.tsx).
//! Dev.to's numbers come from the article list Relay already syncs (no extra
//! call); each promotion's metrics come from Buffer (BufferService.Insights,
//! cached an hour by the plugin) and are only fetched when the user opens
//! this. Buffer gives metrics only to a personal API key: without one the
//! dialog says so and points at Settings → Publishing.

use gpui::{ClickEvent, Context, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::posts_view::{Dialog, button, str_of};
use crate::theme as t;
use crate::{Relay, Route};

pub struct Insights {
    pub post_id: String,
    pub title: String,
    /// BufferService.Insights' reply; None until the first one.
    pub data: Option<Value>,
    pub loading: bool,
    pub error: Option<String>,
}

/// Shown first, in this order, when Buffer reports them.
const ORDER: [&str; 9] = ["impressions", "reach", "views", "reactions", "comments", "shares", "reposts", "clicks", "engagementRate"];

fn rank(kind: &str) -> usize {
    ORDER.iter().position(|o| *o == kind).unwrap_or(ORDER.len())
}

/// A number as the Wails app shows it: percentages to one decimal, counts
/// compact (1.2K, 34K, 5.6M).
pub fn fmt_metric(v: f64, unit: &str) -> String {
    if unit == "percentage" {
        return format!("{v:.1}%");
    }
    let compact = |x: f64, suffix: &str| {
        if x < 9.95 {
            let s = format!("{x:.1}");
            format!("{}{suffix}", s.strip_suffix(".0").unwrap_or(&s))
        } else {
            format!("{}{suffix}", x.round())
        }
    };
    match v.abs() {
        a if a >= 1e9 => compact(v / 1e9, "B"),
        a if a >= 1e6 => compact(v / 1e6, "M"),
        a if a >= 1e3 => compact(v / 1e3, "K"),
        _ => format!("{}", v.round()),
    }
}

/// A promotion's metrics as (label, value), the usual ones first.
pub fn metric_rows(p: &Value) -> Vec<(String, String)> {
    let mut m: Vec<&Value> = p["metrics"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    m.sort_by_key(|m| rank(str_of(m, "type")));
    m.iter()
        .map(|m| {
            let name = str_of(m, "name");
            let label = if name.is_empty() { str_of(m, "type") } else { name };
            (label.to_string(), fmt_metric(m["value"].as_f64().unwrap_or(0.), str_of(m, "unit")))
        })
        .collect()
}

/// Dev.to's three numbers, or None when the article wasn't in the last sync.
pub fn devto_rows(data: &Value) -> Option<Vec<(&'static str, String)>> {
    let d = data.get("devto").filter(|d| d.is_object())?;
    let n = |k: &str| fmt_metric(d[k].as_f64().unwrap_or(0.), "count");
    Some(vec![("Views", n("views")), ("Reactions", n("reactions")), ("Comments", n("comments"))])
}

/// What the Promotions part says instead of numbers, and whether it offers
/// Settings → Publishing. None when there are numbers to show.
pub fn buffer_note(data: &Value) -> Option<(String, bool)> {
    Some(match str_of(data, "buffer") {
        "ok" => return None,
        "none" => ("No promotions yet.".into(), false),
        "not-connected" => ("Connect Buffer on the Buffer page to see how promotions did.".into(), false),
        "needs-key" => (
            "Buffer only shares post metrics with a personal API key, not with apps that sign in with OAuth. Add one to see impressions, reactions and clicks, LinkedIn included.".into(),
            true,
        ),
        "bad-key" => ("Buffer refused the insights key. Check it in Settings → Publishing.".into(), true),
        _ => (format!("Couldn't load Buffer's metrics: {}", str_of(data, "bufferError")), false),
    })
}

/// A promotion's freshness line.
pub fn promotion_status(p: &Value, now: jiff::Timestamp) -> String {
    let updated = p["updatedAt"].as_str().map(|u| crate::plane::synced_ago(u, now)).unwrap_or_default();
    if !updated.is_empty() {
        format!("updated {updated}")
    } else if p["found"] == true {
        "no metrics yet".into()
    } else {
        "no longer in Buffer".into()
    }
}

fn stat(label: &str, value: String) -> gpui::Div {
    div()
        .min_w(px(84.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(t::R_BUTTON))
        .border_1()
        .border_color(rgb(t::BORDER))
        .bg(rgb(t::BG))
        .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child(value))
        .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(label.to_string()))
}

impl Relay {
    /// Opens Insights for the open post and loads its numbers.
    pub(crate) fn open_insights(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        let Some(o) = v.open.as_ref() else { return };
        let title = str_of(&o.post, "title").trim().to_string();
        v.insights = Some(Insights {
            post_id: str_of(&o.post, "id").to_string(),
            title: if title.is_empty() { "Untitled post".into() } else { title },
            data: None,
            loading: false,
            error: None,
        });
        self.open_post_dialog(Dialog::Insights, window, cx);
        self.load_insights(false, cx);
    }

    /// Asks the Buffer plugin for the numbers; `refresh` skips its cache.
    pub(crate) fn load_insights(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(ins) = self.posts.as_mut().and_then(|v| v.insights.as_mut()) else { return };
        if ins.loading {
            return;
        }
        ins.loading = true;
        ins.error = None;
        let post_id = ins.post_id.clone();
        let call = core.call("BufferService.Insights", vec![json!(post_id), json!(refresh)]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(ins) = this.posts.as_mut().and_then(|v| v.insights.as_mut()).filter(|i| i.post_id == post_id) else { return };
                ins.loading = false;
                match res {
                    Ok(d) => ins.data = Some(d),
                    Err(e) => ins.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn insights_to_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_post_dialog(window, cx);
        self.settings_tab = "Publishing";
        self.go(Route::Settings, window, cx);
    }

    pub(crate) fn insights_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let ins = self.posts.as_ref()?.insights.as_ref()?;
        let now = jiff::Timestamp::now();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().text_color(rgb(t::TEXT_MUTED)).child("Dev.to's numbers are from the last sync. Buffer updates its metrics once a day."))
            .when_some(ins.error.clone(), |d, e| d.child(div().text_size(px(13.)).text_color(rgb(t::DANGER)).child(e)))
            .when(ins.loading && ins.data.is_none(), |d| d.child(div().text_color(rgb(t::TEXT_DIM)).child("Loading…")));
        if let Some(data) = &ins.data {
            let heading = |s: &'static str| div().text_size(px(13.)).text_color(rgb(t::TEXT_STRONG)).child(s);
            let devto = match devto_rows(data) {
                Some(rows) => div().flex().flex_wrap().gap(px(8.)).children(rows.into_iter().map(|(l, v)| stat(l, v))),
                None => div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Not in the last Dev.to sync yet."),
            };
            let mut promos = div().flex().flex_col().gap(px(8.)).child(heading("Promotions"));
            match buffer_note(data) {
                Some((text, settings)) => {
                    promos = promos.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child(text)).when(settings, |d| {
                        d.child(div().child(button("insights-settings", "Open Settings → Publishing", false).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.insights_to_settings(window, cx),
                        ))))
                    });
                }
                None => {
                    let rows = data["promotions"].as_array().cloned().unwrap_or_default();
                    promos = promos.children(rows.iter().map(|p| {
                        let metrics = metric_rows(p);
                        let name = [str_of(p, "channel"), str_of(p, "service"), "Buffer"].into_iter().find(|s| !s.is_empty()).unwrap_or("Buffer");
                        let empty = if p["found"] == true { "Buffer shows metrics up to a day after a post goes out." } else { "Buffer deleted this post." };
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(t::R_BUTTON))
                            .border_1()
                            .border_color(rgb(t::BORDER))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().flex_1().text_size(px(13.)).text_color(rgb(t::TEXT_STRONG)).child(name.to_string()))
                                    .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(promotion_status(p, now))),
                            )
                            .child(if metrics.is_empty() {
                                div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(empty)
                            } else {
                                div().flex().flex_wrap().gap(px(8.)).children(metrics.into_iter().map(|(l, v)| stat(&l, v)))
                            })
                    }));
                }
            }
            body = body.child(
                div()
                    .id("insights-body")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(div().flex().flex_col().gap(px(8.)).child(heading("Dev.to")).child(devto))
                    .child(promos),
            );
        }
        body = body.child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(button("insights-close", "Close", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
                .child(
                    button("insights-refresh", if ins.loading { "Refreshing…" } else { "Refresh" }, false)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load_insights(true, cx))),
                ),
        );
        Some(self.dialog_frame_w(&format!("Insights · {}", ins.title), 560., body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_like_the_wails_app() {
        assert_eq!(fmt_metric(0., "count"), "0");
        assert_eq!(fmt_metric(999., "count"), "999");
        assert_eq!(fmt_metric(1000., "count"), "1K");
        assert_eq!(fmt_metric(1234., "count"), "1.2K");
        assert_eq!(fmt_metric(34_400., "count"), "34K");
        assert_eq!(fmt_metric(5_600_000., "count"), "5.6M");
        assert_eq!(fmt_metric(3.456, "percentage"), "3.5%");
    }

    #[test]
    fn metrics_sort_the_usual_ones_first() {
        let p = json!({"metrics": [
            {"type": "clicks", "name": "Clicks", "value": 4, "unit": "count"},
            {"type": "odd", "name": "", "value": 1, "unit": "count"},
            {"type": "impressions", "name": "Impressions", "value": 1500, "unit": "count"},
            {"type": "engagementRate", "name": "Engagement", "value": 2.26, "unit": "percentage"}
        ]});
        let rows = metric_rows(&p);
        let labels: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(labels, ["Impressions", "Clicks", "Engagement", "odd"]);
        assert_eq!(rows[0].1, "1.5K");
        assert_eq!(rows[2].1, "2.3%");
        assert!(metric_rows(&json!({})).is_empty());
    }

    #[test]
    fn notes_for_each_buffer_state() {
        assert!(buffer_note(&json!({"buffer": "ok"})).is_none());
        assert!(buffer_note(&json!({"buffer": "needs-key"})).unwrap().1);
        assert!(buffer_note(&json!({"buffer": "bad-key"})).unwrap().1);
        assert!(!buffer_note(&json!({"buffer": "none"})).unwrap().1);
        let e = buffer_note(&json!({"buffer": "error", "bufferError": "rate limited"})).unwrap();
        assert_eq!(e, ("Couldn't load Buffer's metrics: rate limited".into(), false));
        assert!(devto_rows(&json!({"devto": null})).is_none());
        let d = devto_rows(&json!({"devto": {"views": 1234, "reactions": 5, "comments": 0}})).unwrap();
        assert_eq!(d[0], ("Views", "1.2K".into()));
    }

    #[test]
    fn promotion_freshness() {
        let now: jiff::Timestamp = "2026-12-17T12:00:00Z".parse().unwrap();
        assert_eq!(promotion_status(&json!({"updatedAt": "2026-12-17T09:00:00Z", "found": true}), now), "updated 3h ago");
        assert_eq!(promotion_status(&json!({"updatedAt": null, "found": true}), now), "no metrics yet");
        assert_eq!(promotion_status(&json!({"found": false}), now), "no longer in Buffer");
    }
}
