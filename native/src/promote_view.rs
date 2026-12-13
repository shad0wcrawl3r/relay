//! Promote on LinkedIn: a Buffer post about a published article, from the
//! editor (frontend/src/views/editor/PromoteDialog.tsx). The article's
//! public link is added by BufferService (from Dev.to, never from here), so
//! a promotion can't go out without it; Review shows exactly what Buffer
//! gets. The text is the user's writing: never log it.

use gpui::{ClickEvent, Context, Focusable, SharedString, Window, div, prelude::*, px, rgb};
use jiff::{Timestamp, Zoned, civil::DateTime, tz::TimeZone};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::{Dialog, button, parse_tags, str_of};
use crate::theme as t;

/// LinkedIn's limit for a post.
pub const LINKEDIN_LIMIT: usize = 3000;
/// How a scheduled time is typed, in the local zone.
pub const DUE_FORMAT: &str = "%Y-%m-%d %H:%M";

pub struct Promote {
    pub post_id: String,
    /// The article's public link, only to count it in the length.
    pub url: String,
    /// LinkedIn channels; None while loading.
    pub channels: Option<Vec<Value>>,
    pub channel: String,
    /// "queue", "schedule" or "draft".
    pub timing: &'static str,
    /// The evaluation note debug builds add, to count it too.
    pub note: String,
    /// PreviewPromotion's text once the user asked to review.
    pub review: Option<String>,
    pub error: Option<String>,
    pub sending: bool,
}

/// The starting text: title, series, description and tags.
pub fn promotion_draft(title: &str, series: &str, description: &str, tags: &[String]) -> String {
    let series = if series.trim().is_empty() { String::new() } else { format!("Part of my \"{}\" series.", series.trim()) };
    let tags = tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ");
    [title.trim(), &series, description.trim(), &tags].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// The length Buffer will get: the text plus the link and note, each
/// unless the text already has it.
pub fn promotion_length(text: &str, url: &str, note: &str) -> usize {
    let mut n = text.trim().chars().count();
    if !url.is_empty() && !text.contains(url) {
        n += url.chars().count() + 2;
    }
    if !note.is_empty() && !text.contains(note) {
        n += note.chars().count() + 2;
    }
    n
}

/// Tomorrow at 9:00, as the time field shows it.
pub fn default_due(now: &Zoned) -> String {
    let day = now.date().tomorrow().unwrap_or(now.date());
    day.at(9, 0, 0, 0).strftime(DUE_FORMAT).to_string()
}

/// A typed local time, which must be in the future.
pub fn parse_due(text: &str, tz: &TimeZone, now: Timestamp) -> Result<Timestamp, String> {
    let dt = DateTime::strptime(DUE_FORMAT, text.trim()).map_err(|_| "Type the time as YYYY-MM-DD HH:MM".to_string())?;
    let at = dt.to_zoned(tz.clone()).map_err(|_| "That time doesn't exist here".to_string())?.timestamp();
    if at <= now {
        return Err("Pick a time in the future".into());
    }
    Ok(at)
}

fn done_text(timing: &str) -> &'static str {
    match timing {
        "schedule" => "Scheduled in Buffer",
        "draft" => "Saved as a Buffer draft",
        _ => "Added to your Buffer queue",
    }
}

impl Relay {
    /// Opens Promote for the open post, which must be published.
    pub(crate) fn open_promote(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut() else { return };
        let Some(o) = v.open.as_ref() else { return };
        let post_id = str_of(&o.post, "id").to_string();
        let draft = promotion_draft(
            o.title.read(cx).text(),
            str_of(&o.post, "series"),
            str_of(&o.post, "description"),
            &parse_tags(o.tags.read(cx).text()),
        );
        v.promo_text.update(cx, |e, cx| e.set_text(draft, cx));
        let now = Zoned::now();
        v.promo_due.update(cx, |i, cx| i.set_text(default_due(&now), cx));
        v.promote = Some(Promote {
            post_id,
            url,
            channels: None,
            channel: String::new(),
            timing: "queue",
            note: String::new(),
            review: None,
            error: None,
            sending: false,
        });
        v.dialog = Some(Dialog::Promote);
        let editor = v.promo_text.clone();
        editor.update(cx, |e, cx| e.focus(window, cx));
        cx.notify();

        let channels = core.call("BufferService.Channels", vec![]);
        let note = core.call("BufferService.EvalNote", vec![]);
        cx.spawn(async move |this, cx| {
            let (c, n) = (channels.await, note.await);
            this.update(cx, |this, cx| {
                let Some(p) = this.posts.as_mut().and_then(|v| v.promote.as_mut()) else { return };
                p.note = n.ok().and_then(|n| n.as_str().map(str::to_string)).unwrap_or_default();
                match c {
                    Ok(list) => {
                        let linkedin: Vec<Value> = list
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|c| str_of(c, "service") == "linkedin" && c["isDisconnected"] != true && c["isLocked"] != true)
                            .cloned()
                            .collect();
                        p.channel = linkedin.first().map(|c| str_of(c, "id").to_string()).unwrap_or_default();
                        p.channels = Some(linkedin);
                    }
                    Err(e) => {
                        let e = format!("{e:#}");
                        p.channels = Some(vec![]);
                        p.error = Some(if e.contains("not connected") { "Buffer isn't connected. Connect it on the Buffer page first.".into() } else { e });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The time to send, if the user picked one; an error shows instead.
    fn promote_due(&self, cx: &Context<Self>) -> Result<Option<Timestamp>, String> {
        let Some(v) = self.posts.as_ref() else { return Ok(None) };
        match v.promote.as_ref().map(|p| p.timing) {
            Some("schedule") => parse_due(v.promo_due.read(cx).text(), &TimeZone::system(), Timestamp::now()).map(Some),
            _ => Ok(None),
        }
    }

    /// Asks BufferService for the exact text, link included.
    fn promote_review(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let due = self.promote_due(cx);
        let Some(v) = self.posts.as_mut() else { return };
        let text = v.promo_text.read(cx).text().trim().to_string();
        let Some(p) = v.promote.as_mut() else { return };
        if let Err(e) = due {
            p.error = Some(e);
            cx.notify();
            return;
        }
        if text.is_empty() || p.channel.is_empty() || promotion_length(&text, &p.url, &p.note) > LINKEDIN_LIMIT {
            return;
        }
        p.error = None;
        let call = core.call("BufferService.PreviewPromotion", vec![json!(p.post_id), json!(text)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(p) = this.posts.as_mut().and_then(|v| v.promote.as_mut()) else { return };
                match res {
                    Ok(t) => p.review = Some(t.as_str().unwrap_or_default().to_string()),
                    Err(e) => p.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sends the reviewed promotion to Buffer.
    fn promote_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let due = match self.promote_due(cx) {
            Ok(d) => d,
            Err(e) => {
                if let Some(p) = self.posts.as_mut().and_then(|v| v.promote.as_mut()) {
                    p.error = Some(e);
                    p.review = None;
                }
                cx.notify();
                return;
            }
        };
        let Some(v) = self.posts.as_mut() else { return };
        let text = v.promo_text.read(cx).text().trim().to_string();
        let Some(p) = v.promote.as_mut() else { return };
        if p.sending {
            return;
        }
        let Some(ch) = p.channels.iter().flatten().find(|c| str_of(c, "id") == p.channel).cloned() else { return };
        p.sending = true;
        p.error = None;
        let timing = p.timing;
        let post_id = p.post_id.clone();
        let channel = str_of(&ch, "name").to_string();
        let call = core.call(
            "BufferService.Promote",
            vec![json!({
                "postId": post_id,
                "channelId": str_of(&ch, "id"),
                "channel": channel,
                "service": str_of(&ch, "service"),
                "text": text,
                "timing": timing,
                "dueAt": due.map_or_else(|| "0001-01-01T00:00:00Z".to_string(), |d| d.to_string()),
            })],
        );
        let handle = window.window_handle();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let Some(v) = this.posts.as_mut() else { return };
                    match res {
                        Ok(updated) => {
                            if let Some(o) = v.open.as_mut().filter(|o| str_of(&o.post, "id") == post_id) {
                                o.post["promotions"] = updated["promotions"].clone();
                            }
                            v.promote = None;
                            if matches!(v.dialog, Some(Dialog::Promote)) {
                                this.close_post_dialog(window, cx);
                            }
                            this.toast(format!("{}: {channel}", done_text(timing)), false, true, cx);
                            this.refresh_post_list(cx);
                        }
                        Err(e) => {
                            if let Some(p) = v.promote.as_mut() {
                                p.sending = false;
                                p.review = None;
                                p.error = Some(format!("{e:#}"));
                            } else {
                                this.toast(format!("Couldn't send to Buffer: {e:#}"), true, true, cx);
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

    pub(crate) fn promote_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let v = self.posts.as_ref()?;
        let p = v.promote.as_ref()?;
        let error = p.error.clone().map(|e| div().text_size(px(13.)).text_color(rgb(t::DANGER)).child(e));
        let cancel = button("promote-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx)));

        if let Some(review) = &p.review {
            let body = div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(div().text_color(rgb(t::TEXT_MUTED)).child("This is exactly what goes to Buffer, link included."))
                .child(
                    div()
                        .id("promote-review")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .p(px(12.))
                        .rounded(px(t::R_BUTTON))
                        .border_1()
                        .border_color(rgb(t::BORDER))
                        .bg(rgb(t::BG))
                        .text_size(px(13.))
                        .text_color(rgb(t::TEXT))
                        .child(review.clone()),
                )
                .children(error)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("promote-back", "Back", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(p) = this.posts.as_mut().and_then(|v| v.promote.as_mut()) {
                                p.review = None;
                            }
                            cx.notify();
                        })))
                        .child(
                            button("promote-send", if p.sending { "Sending…" } else { done_label(p.timing) }, true)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.promote_send(window, cx))),
                        ),
                );
            return Some(self.dialog_frame_w("Review your post", 560., body));
        }

        let text = v.promo_text.read(cx).text().to_string();
        let length = promotion_length(&text, &p.url, &p.note);
        let too_long = length > LINKEDIN_LIMIT;
        let ready = p.channels.as_ref().is_some_and(|c| !c.is_empty()) && !p.channel.is_empty() && !text.trim().is_empty() && !too_long;

        let channels = match &p.channels {
            None => div().text_size(px(13.)).text_color(rgb(t::TEXT_DIM)).child("Loading channels…"),
            Some(list) if list.is_empty() && p.error.is_none() => div()
                .text_size(px(13.))
                .text_color(rgb(t::TEXT_MUTED))
                .child("No LinkedIn channel in Buffer. Connect one in Buffer, then try again."),
            Some(list) => div().flex().flex_wrap().gap(px(6.)).children(list.iter().map(|c| {
                let id = str_of(c, "id").to_string();
                let on = id == p.channel;
                chip(SharedString::from(format!("promo-chan-{id}")), crate::buffer_view::channel_name(c), on).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(p) = this.posts.as_mut().and_then(|v| v.promote.as_mut()) {
                            p.channel = id.clone();
                        }
                        cx.notify();
                    },
                ))
            })),
        };

        let timings = div().flex().gap(px(6.)).children([("queue", "Add to queue"), ("schedule", "Pick a time"), ("draft", "Save as draft")].map(|(k, label)| {
            chip(SharedString::from(format!("promo-timing-{k}")), label.to_string(), p.timing == k).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if let Some(v) = this.posts.as_mut()
                    && let Some(p) = v.promote.as_mut()
                {
                    p.timing = k;
                    p.error = None;
                    if k == "schedule" {
                        v.promo_due.read(cx).focus_handle(cx).focus(window, cx);
                    }
                }
                cx.notify();
            }))
        }));

        let link_note = if p.note.is_empty() { "the article's link is added" } else { "the article's link and the evaluation note are added" };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(channels)
            .child(div().h(px(200.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(v.promo_text.clone()))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(if too_long { t::DANGER } else { t::TEXT_DIM }))
                    .child(format!("{length} / {LINKEDIN_LIMIT} characters · {link_note}")),
            )
            .child(timings)
            .when(p.timing == "schedule", |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().w(px(180.)).px(px(10.)).py(px(6.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).child(v.promo_due.clone()))
                        .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Local time, YYYY-MM-DD HH:MM")),
                )
            })
            .children(error)
            .child(
                div().flex().justify_end().gap(px(8.)).child(cancel).child(
                    button("promote-review-btn", "Review", true)
                        .when(!ready, |d| d.opacity(0.5))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.promote_review(cx))),
                ),
            );
        Some(self.dialog_frame_w("Promote on LinkedIn", 560., body))
    }
}

fn done_label(timing: &str) -> &'static str {
    match timing {
        "schedule" => "Schedule",
        "draft" => "Save as draft",
        _ => "Add to queue",
    }
}

fn chip(id: SharedString, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(9.))
        .py(px(4.))
        .rounded(px(t::R_BUTTON))
        .border_1()
        .text_size(px(12.))
        .cursor_pointer()
        .border_color(rgb(if on { t::BORDER_STRONG } else { t::BORDER }))
        .bg(rgb(if on { t::NAV_ACTIVE } else { t::BG }))
        .text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_from_the_post() {
        let tags = vec!["rust".to_string(), "gpui".to_string()];
        assert_eq!(promotion_draft("Title", "", "About it.", &tags), "Title\n\nAbout it.\n\n#rust #gpui");
        assert_eq!(promotion_draft(" T ", "Native", "", &[]), "T\n\nPart of my \"Native\" series.");
    }

    #[test]
    fn length_counts_the_link_once() {
        let url = "https://dev.to/a/b";
        assert_eq!(promotion_length("hi", url, ""), 2 + url.len() + 2);
        assert_eq!(promotion_length(&format!("hi {url}"), url, ""), 3 + url.len());
        assert_eq!(promotion_length("hi", url, "note"), 2 + url.len() + 2 + 6);
    }

    #[test]
    fn due_times() {
        let tz = TimeZone::UTC;
        let now: Timestamp = "2026-12-13T10:00:00Z".parse().unwrap();
        assert_eq!(default_due(&now.to_zoned(tz.clone())), "2026-12-14 09:00");
        assert_eq!(parse_due("2026-12-14 09:00", &tz, now).unwrap().to_string(), "2026-12-14T09:00:00Z");
        assert!(parse_due("2026-12-13 09:00", &tz, now).unwrap_err().contains("future"));
        assert!(parse_due("tomorrow", &tz, now).unwrap_err().contains("YYYY"));
    }
}
