//! The Timeline's calendar half: the Mac's calendars through the Calendar
//! plugin (relay-calendar, EventKit). Events are read live for the window
//! the Timeline shows, again every minute while it's open (to pick up
//! changes made in Calendar), and edits are saved straight to the calendar.
//! Relay keeps no copy. Event text is the user's: never log it.

use std::time::Duration;

use gpui::{ClickEvent, Context, Entity, Focusable, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use jiff::{Timestamp, ToSpan, civil, tz::TimeZone};
use serde_json::{Value, json};

use crate::posts_view::{button, str_of};
use crate::theme as t;
use crate::timeline_view::window_for;
use crate::ui::input::{InputEvent, TextInput};
use crate::{Relay, Route, plugins};

const PLUGIN: &str = "relay.calendar";
/// How often an open Timeline rereads the calendars.
const POLL: Duration = Duration::from_secs(60);
/// A long event shows on at most this many days.
const MAX_DAYS: i32 = 31;
const PRIVACY_PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

#[derive(Default)]
pub struct CalState {
    /// CalendarService.Status: "" until it answers.
    pub access: String,
    pub supported: bool,
    pub calendars: Vec<Value>,
    pub events: Vec<Value>,
    pub error: Option<String>,
    pub connecting: bool,
    /// The calendar list is open.
    pub picking: bool,
    /// Bumped per load, so only the last window's reply counts.
    pub load_gen: u64,
    pub polling: bool,
}

impl CalState {
    pub fn granted(&self) -> bool {
        self.access == "granted"
    }
}

/// The add / change form.
pub struct EventForm {
    pub id: String,
    pub occurrence: String,
    pub calendar_id: String,
    pub all_day: bool,
    pub recurring: bool,
    pub title: Entity<TextInput>,
    pub date: Entity<TextInput>,
    pub start: Entity<TextInput>,
    pub end_date: Entity<TextInput>,
    pub end: Entity<TextInput>,
    pub location: Entity<TextInput>,
    pub busy: bool,
    pub error: Option<String>,
    pub confirm_delete: bool,
    _subs: Vec<Subscription>,
}

/// "#rrggbb" as a colour, grey when it isn't one.
pub fn hex(s: &str) -> u32 {
    s.strip_prefix('#').and_then(|h| u32::from_str_radix(h, 16).ok()).filter(|_| s.len() == 7).unwrap_or(0x71717a)
}

/// The local days an event shows on, with whether it fills that day (all
/// day, or a timed event's later days).
pub fn event_days(ev: &Value, tz: &TimeZone) -> Vec<(civil::Date, bool)> {
    let (Ok(start), Ok(end)) = (str_of(ev, "start").parse::<Timestamp>(), str_of(ev, "end").parse::<Timestamp>()) else { return vec![] };
    let all_day = ev["allDay"] == true;
    let first = start.to_zoned(tz.clone()).date();
    // An event ending at midnight doesn't show on the day it ends.
    let end_z = end.to_zoned(tz.clone());
    let mut last = end_z.date();
    if last > first && end_z.time() == civil::Time::midnight() {
        last = last.yesterday().unwrap_or(last);
    }
    let mut out = vec![];
    let mut d = first;
    while d <= last && out.len() < MAX_DAYS as usize {
        out.push((d, all_day || d != first));
        d = d.tomorrow().unwrap_or(last.tomorrow().unwrap_or(d));
    }
    out
}

/// The form's times as the plugin wants them. All-day events run from the
/// first day's midnight to the last second of the last day, as EventKit
/// keeps them.
pub fn form_times(date: &str, start: &str, end_date: &str, end: &str, all_day: bool, tz: &TimeZone) -> Result<(Timestamp, Timestamp), String> {
    let day = |s: &str, what: &str| s.trim().parse::<civil::Date>().map_err(|_| format!("{what} isn't a date (YYYY-MM-DD)"));
    let time = |s: &str, what: &str| civil::Time::strptime("%H:%M", s.trim()).map_err(|_| format!("{what} isn't a time (HH:MM)"));
    let at = |d: civil::Date, t: civil::Time| d.to_datetime(t).to_zoned(tz.clone()).map(|z| z.timestamp()).map_err(|e| e.to_string());
    let first = day(date, "The day")?;
    let last = if end_date.trim().is_empty() { first } else { day(end_date, "The end day")? };
    if last < first {
        return Err("The event ends before it starts".into());
    }
    if all_day {
        let after = last.tomorrow().map_err(|e| e.to_string())?;
        let end = at(after, civil::Time::midnight())?.checked_sub(1.second()).map_err(|e| e.to_string())?;
        return Ok((at(first, civil::Time::midnight())?, end));
    }
    let (s, e) = (at(first, time(start, "The start")?)?, at(last, time(end, "The end")?)?);
    if e < s {
        return Err("The event ends before it starts".into());
    }
    Ok((s, e))
}

/// An event's times as the form shows them: day, start, end day, end.
pub fn form_fields(ev: &Value, tz: &TimeZone) -> (String, String, String, String) {
    let z = |k: &str| str_of(ev, k).parse::<Timestamp>().ok().map(|t| t.to_zoned(tz.clone()));
    let (Some(s), Some(e)) = (z("start"), z("end")) else { return Default::default() };
    // Only an all-day event's midnight end means the day before: a timed one
    // is read back with its end time, so it needs the day it really ends.
    let mut end_day = e.date();
    if ev["allDay"] == true && e.time() == civil::Time::midnight() && end_day > s.date() {
        end_day = end_day.yesterday().unwrap_or(end_day);
    }
    (s.date().to_string(), s.strftime("%H:%M").to_string(), end_day.to_string(), e.strftime("%H:%M").to_string())
}

impl Relay {
    fn calendar_on(&self) -> bool {
        plugins::enabled(PLUGIN) && self.plane.core.is_some()
    }

    /// Whether macOS lets Relay read the calendars; then the calendars and
    /// the window's events. Starts the minute-by-minute reread.
    pub(crate) fn calendar_load(&mut self, cx: &mut Context<Self>) {
        if !self.calendar_on() {
            return;
        }
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call("CalendarService.Status", vec![]);
        cx.spawn(async move |this, cx| {
            let st = call.await;
            this.update(cx, |this, cx| {
                this.calendar_access = st.as_ref().ok().filter(|s| s["supported"] == true).map(|s| str_of(s, "access").to_string());
                cx.notify();
                let Some(c) = this.timeline.as_mut().map(|v| &mut v.cal) else { return };
                match st {
                    Ok(st) => {
                        c.supported = st["supported"] == true;
                        c.access = str_of(&st, "access").to_string();
                    }
                    // The plugin is starting or stopped: no calendar section.
                    Err(_) => c.supported = false,
                }
                if c.granted() {
                    this.calendar_calendars(cx);
                    this.calendar_events(cx);
                    this.calendar_poll(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn calendar_poll(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.timeline.as_mut().map(|v| &mut v.cal).filter(|c| !c.polling) else { return };
        c.polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let go_on = this
                    .update(cx, |this, cx| {
                        let on = this.timeline.as_ref().is_some_and(|v| v.cal.granted());
                        if on && this.route == Route::Timeline && this.timeline.as_ref().is_some_and(|v| v.form.is_none()) {
                            this.calendar_events(cx);
                        }
                        on
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
            }
            this.update(cx, |this, _| {
                if let Some(v) = this.timeline.as_mut() {
                    v.cal.polling = false;
                }
            })
            .ok();
        })
        .detach();
    }

    fn calendar_calendars(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call("CalendarService.Calendars", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(c) = this.timeline.as_mut().map(|v| &mut v.cal) else { return };
                match res {
                    Ok(l) => c.calendars = l.as_array().cloned().unwrap_or_default(),
                    Err(e) => c.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The events in the window the Timeline shows.
    pub(crate) fn calendar_events(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.timeline.as_mut().filter(|v| v.cal.granted()) else { return };
        v.cal.load_gen += 1;
        let generation = v.cal.load_gen;
        let tz = TimeZone::system();
        let (from, to) = window_for(v.weekly, v.day);
        let edge = |d: civil::Date| d.to_zoned(tz.clone()).map(|z| z.timestamp().to_string()).unwrap_or_default();
        let call = core.call("CalendarService.Events", vec![json!(edge(from)), json!(edge(to))]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(c) = this.timeline.as_mut().map(|v| &mut v.cal).filter(|c| c.load_gen == generation) else { return };
                match res {
                    Ok(l) => {
                        c.events = l.as_array().cloned().unwrap_or_default();
                        c.error = None;
                    }
                    Err(e) => c.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// macOS's question (once); then the events.
    fn calendar_connect(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(c) = self.timeline.as_mut().map(|v| &mut v.cal).filter(|c| !c.connecting) else { return };
        c.connecting = true;
        c.error = None;
        cx.notify();
        let call = core.call("CalendarService.Connect", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(c) = this.timeline.as_mut().map(|v| &mut v.cal) else { return };
                c.connecting = false;
                match res {
                    Ok(st) => c.access = str_of(&st, "access").to_string(),
                    Err(e) => c.error = Some(format!("{e:#}")),
                }
                if c.granted() {
                    this.calendar_calendars(cx);
                    this.calendar_events(cx);
                    this.calendar_poll(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn calendar_toggle_hidden(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(c) = self.timeline.as_mut().map(|v| &mut v.cal) else { return };
        let Some(cal) = c.calendars.iter_mut().find(|x| str_of(x, "id") == id) else { return };
        cal["hidden"] = json!(cal["hidden"] != true);
        let hidden: Vec<String> = c.calendars.iter().filter(|x| x["hidden"] == true).map(|x| str_of(x, "id").to_string()).collect();
        cx.notify();
        let call = core.call("CalendarService.SetHidden", vec![json!(hidden)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let Err(e) = res
                    && let Some(v) = this.timeline.as_mut()
                {
                    v.cal.error = Some(format!("{e:#}"));
                }
                this.calendar_events(cx);
            })
            .ok();
        })
        .detach();
    }

    // The form.

    /// Opens the form: a new event on `day`, or a change to `ev`.
    pub(crate) fn event_form_open(&mut self, ev: Option<&Value>, day: civil::Date, window: &mut Window, cx: &mut Context<Self>) {
        let tz = TimeZone::system();
        let (date, start, end_date, end) = match ev {
            Some(ev) => form_fields(ev, &tz),
            None => (day.to_string(), "09:00".into(), day.to_string(), "10:00".into()),
        };
        let input = |text: String, hint: &str, cx: &mut Context<Self>| {
            let i = cx.new(|cx| TextInput::new(hint, cx));
            i.update(cx, |i, cx| i.set_text(&text, cx));
            i
        };
        let title = input(ev.map(|e| str_of(e, "title").to_string()).unwrap_or_default(), "Title", cx);
        let date = input(date, "YYYY-MM-DD", cx);
        let start = input(start, "HH:MM", cx);
        let end_date = input(end_date, "YYYY-MM-DD", cx);
        let end = input(end, "HH:MM", cx);
        let location = input(ev.map(|e| str_of(e, "location").to_string()).unwrap_or_default(), "Location (optional)", cx);
        let subs = [&title, &date, &start, &end_date, &end, &location]
            .into_iter()
            .map(|i| {
                cx.subscribe_in(i, window, |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Submit => this.event_form_save(window, cx),
                    InputEvent::Cancel => this.event_form_close(window, cx),
                    InputEvent::Changed => {
                        if let Some(f) = this.timeline.as_mut().and_then(|v| v.form.as_mut()) {
                            f.error = None;
                        }
                        cx.notify()
                    }
                    _ => {}
                })
            })
            .collect();
        let default_cal = self
            .timeline
            .as_ref()
            .and_then(|v| v.cal.calendars.iter().find(|c| c["default"] == true && c["editable"] == true).or(v.cal.calendars.iter().find(|c| c["editable"] == true)))
            .map(|c| str_of(c, "id").to_string())
            .unwrap_or_default();
        title.read(cx).focus_handle(cx).focus(window, cx);
        let Some(v) = self.timeline.as_mut() else { return };
        v.form = Some(EventForm {
            id: ev.map(|e| str_of(e, "id").to_string()).unwrap_or_default(),
            occurrence: ev.map(|e| str_of(e, "occurrence").to_string()).unwrap_or_default(),
            calendar_id: ev.map(|e| str_of(e, "calendarId").to_string()).unwrap_or(default_cal),
            all_day: ev.is_some_and(|e| e["allDay"] == true),
            recurring: ev.is_some_and(|e| e["recurring"] == true),
            title,
            date,
            start,
            end_date,
            end,
            location,
            busy: false,
            error: None,
            confirm_delete: false,
            _subs: subs,
        });
        cx.notify();
    }

    pub(crate) fn event_form_open_now(&self) -> bool {
        self.timeline.as_ref().is_some_and(|v| v.form.is_some())
    }

    pub(crate) fn event_form_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(v) = self.timeline.as_mut() {
            v.form = None;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn event_form_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(f) = self.timeline.as_mut().and_then(|v| v.form.as_mut()).filter(|f| !f.busy) else { return };
        let text = |i: &Entity<TextInput>| i.read(cx).text().trim().to_string();
        let times = form_times(&text(&f.date), &text(&f.start), &text(&f.end_date), &text(&f.end), f.all_day, &TimeZone::system());
        let (start, end) = match times {
            Ok(t) => t,
            Err(e) => {
                f.error = Some(e);
                cx.notify();
                return;
            }
        };
        let edit = json!({
            "id": f.id, "occurrence": f.occurrence, "calendarId": f.calendar_id,
            "title": text(&f.title), "location": text(&f.location),
            "start": start.to_string(), "end": end.to_string(), "allDay": f.all_day,
        });
        f.busy = true;
        f.error = None;
        cx.notify();
        let call = core.call("CalendarService.Save", vec![edit]);
        self.event_form_finish(call, window, cx);
    }

    fn event_form_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(f) = self.timeline.as_mut().and_then(|v| v.form.as_mut()).filter(|f| !f.busy && !f.id.is_empty()) else { return };
        if !f.confirm_delete {
            f.confirm_delete = true;
            cx.notify();
            return;
        }
        f.busy = true;
        cx.notify();
        let call = core.call("CalendarService.Delete", vec![json!(f.id), json!(f.occurrence)]);
        self.event_form_finish(call, window, cx);
    }

    /// Closes the form once the calendar has the change; shows why not.
    fn event_form_finish(&mut self, call: impl std::future::Future<Output = anyhow::Result<Value>> + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let Some(f) = this.timeline.as_mut().and_then(|v| v.form.as_mut()) else { return };
                    f.busy = false;
                    match res {
                        Ok(_) => {
                            this.event_form_close(window, cx);
                            this.calendar_events(cx);
                        }
                        Err(e) => {
                            f.confirm_delete = false;
                            f.error = Some(format!("{e:#}"));
                        }
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    // Drawing.

    /// Under the Timeline's header: connect, why it can't, or the
    /// calendar list.
    pub(crate) fn calendar_notes(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.calendar_on() {
            return None;
        }
        let c = &self.timeline.as_ref()?.cal;
        if !c.supported || c.access.is_empty() {
            return None;
        }
        let card = |text: &str| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(t::BORDER))
                .bg(rgb(t::SURFACE))
                // Narrow windows: the text wraps, and the buttons move under it.
                .flex_wrap()
                .min_w_0()
                .child(div().flex_1().min_w(px(220.)).text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child(text.to_string()))
        };
        let buttons = || div().flex().flex_none().gap(px(8.));
        let err = c.error.clone().map(|e| div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e));
        let el = match c.access.as_str() {
            "notAsked" => card("Show your Mac's calendars here, and add or change events from Relay. macOS asks you first.").child(
                buttons().child(
                    button("cal-connect", if c.connecting { "Waiting for macOS…" } else { "Connect Calendar" }, true)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.calendar_connect(cx))),
                ),
            ),
            "granted" if c.picking => div().flex().flex_col().gap(px(4.)).px(px(14.)).py(px(10.)).rounded(px(10.)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::SURFACE)).children(
                c.calendars.iter().map(|cal| {
                    let id = str_of(cal, "id").to_string();
                    let shown = cal["hidden"] != true;
                    div()
                        .id(SharedString::from(format!("cal-pick-{id}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .py(px(3.))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .child(
                            div()
                                .size(px(14.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(rgb(hex(str_of(cal, "color"))))
                                .when(shown, |d| d.bg(rgb(hex(str_of(cal, "color"))))),
                        )
                        .child(div().text_color(rgb(if shown { t::TEXT } else { t::TEXT_DIM })).child(str_of(cal, "title").to_string()))
                        .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(str_of(cal, "source").to_string()))
                        .when(cal["editable"] != true, |d| d.child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child("read-only")))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.calendar_toggle_hidden(id.clone(), cx)))
                }),
            ),
            "granted" => return err.map(|e| e.into_any_element()),
            "writeOnly" | "denied" | "restricted" => {
                let text = if c.access == "restricted" {
                    "This Mac doesn't let apps read calendars (a profile blocks it)."
                } else {
                    "Relay can't read your calendars. Allow it in System Settings → Privacy & Security → Calendars, then check again."
                };
                card(text).child(
                    buttons()
                        .when(c.access != "restricted", |d| {
                            d.child(button("cal-settings", "Open System Settings", false).on_click(|_, _, cx| cx.open_url(PRIVACY_PANE)))
                        })
                        .child(button("cal-recheck", "Check again", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.calendar_load(cx)))),
                )
            }
            _ => return None,
        };
        Some(div().flex().flex_col().gap(px(6.)).min_w_0().child(el).children(err).into_any_element())
    }

    /// The header's calendar buttons, once connected.
    pub(crate) fn calendar_buttons(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let v = self.timeline.as_ref()?;
        if !self.calendar_on() || !v.cal.granted() {
            return None;
        }
        let day = v.day;
        Some(
            div()
                .flex()
                .gap(px(8.))
                .child(button("cal-list", if v.cal.picking { "Done" } else { "Calendars" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(v) = this.timeline.as_mut() {
                        v.cal.picking = !v.cal.picking;
                    }
                    cx.notify();
                })))
                .child(
                    button("cal-add", "Add event", true)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.event_form_open(None, day, window, cx))),
                ),
        )
    }

    pub(crate) fn event_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let v = self.timeline.as_ref().filter(|_| self.route == Route::Timeline)?;
        let f = v.form.as_ref()?;
        let field = |label: &str, el: Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flex_1()
                .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child(label.to_string()))
                .child(div().px(px(10.)).py(px(7.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).child(el))
        };
        let cals = v.cal.calendars.iter().filter(|c| c["editable"] == true).map(|c| {
            let id = str_of(c, "id").to_string();
            let on = id == f.calendar_id;
            div()
                .id(SharedString::from(format!("cal-form-{id}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(9.))
                .py(px(4.))
                .rounded(px(t::R_BUTTON))
                .border_1()
                .border_color(rgb(if on { t::BORDER_STRONG } else { t::BORDER }))
                .text_size(px(12.))
                .text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                .cursor_pointer()
                .child(div().size(px(8.)).rounded_full().bg(rgb(hex(str_of(c, "color")))))
                .child(str_of(c, "title").to_string())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(f) = this.timeline.as_mut().and_then(|v| v.form.as_mut()) {
                        f.calendar_id = id.clone();
                    }
                    cx.notify();
                }))
        });
        let all_day = div()
            .id("cal-form-allday")
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .text_size(px(13.))
            .child(div().size(px(14.)).rounded(px(3.)).border_1().border_color(rgb(t::BORDER_STRONG)).when(f.all_day, |d| d.bg(rgb(t::TEXT_STRONG))))
            .child("All day")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(f) = this.timeline.as_mut().and_then(|v| v.form.as_mut()) {
                    f.all_day = !f.all_day;
                }
                cx.notify();
            }));
        let editing = !f.id.is_empty();
        let save = if f.busy { "Saving…" } else if editing { "Save" } else { "Add" };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(field("Title", f.title.clone()))
            .child(all_day)
            .child(div().flex().gap(px(8.)).child(field("Starts", f.date.clone())).when(!f.all_day, |d| d.child(field("At", f.start.clone()))))
            .child(div().flex().gap(px(8.)).child(field("Ends", f.end_date.clone())).when(!f.all_day, |d| d.child(field("At", f.end.clone()))))
            .child(field("Location", f.location.clone()))
            .child(div().flex().flex_wrap().gap(px(6.)).children(cals))
            .when(f.recurring, |d| d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("This event repeats: changes apply to this occurrence only.")))
            .when_some(f.error.clone(), |d, e| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e)))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .when(editing, |d| {
                        d.child(
                            button("cal-form-delete", if f.confirm_delete { "Delete it?" } else { "Delete" }, false)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.event_form_delete(window, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(button("cal-form-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.event_form_close(window, cx))))
                    .child(button("cal-form-save", save, !f.busy).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.event_form_save(window, cx)))),
            );
        Some(self.dialog_frame_w(if editing { "Edit event" } else { "Add event" }, 480., body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(hex("#1a2b3c"), 0x1a2b3c);
        assert_eq!(hex("nope"), 0x71717a);
        assert_eq!(hex("#123"), 0x71717a);
    }

    #[test]
    fn an_event_spans_its_days() {
        let tz = TimeZone::UTC;
        let d = |s: &str| s.parse::<civil::Date>().unwrap();
        let timed = json!({"start": "2026-12-23T09:00:00Z", "end": "2026-12-23T10:00:00Z"});
        assert_eq!(event_days(&timed, &tz), vec![(d("2026-12-23"), false)]);
        // Overnight: the second day is filled.
        let late = json!({"start": "2026-12-23T22:00:00Z", "end": "2026-12-24T02:00:00Z"});
        assert_eq!(event_days(&late, &tz), vec![(d("2026-12-23"), false), (d("2026-12-24"), true)]);
        // Ending at midnight: not on the next day.
        let to_midnight = json!({"start": "2026-12-23T22:00:00Z", "end": "2026-12-24T00:00:00Z"});
        assert_eq!(event_days(&to_midnight, &tz).len(), 1);
        // All day, as EventKit keeps it (last second of the last day).
        let two = json!({"start": "2026-12-24T00:00:00Z", "end": "2026-12-25T23:59:59Z", "allDay": true});
        assert_eq!(event_days(&two, &tz), vec![(d("2026-12-24"), true), (d("2026-12-25"), true)]);
        let long = json!({"start": "2026-01-01T00:00:00Z", "end": "2026-12-31T23:59:59Z", "allDay": true});
        assert_eq!(event_days(&long, &tz).len(), MAX_DAYS as usize);
        assert!(event_days(&json!({}), &tz).is_empty());
    }

    #[test]
    fn the_form_round_trips() {
        let tz = TimeZone::UTC;
        let (s, e) = form_times("2026-12-23", "09:00", "2026-12-23", "10:30", false, &tz).unwrap();
        assert_eq!(s.to_string(), "2026-12-23T09:00:00Z");
        assert_eq!(e.to_string(), "2026-12-23T10:30:00Z");
        let ev = json!({"start": s.to_string(), "end": e.to_string()});
        assert_eq!(form_fields(&ev, &tz), ("2026-12-23".into(), "09:00".into(), "2026-12-23".into(), "10:30".into()));

        let (s, e) = form_times("2026-12-24", "", "2026-12-25", "", true, &tz).unwrap();
        assert_eq!(s.to_string(), "2026-12-24T00:00:00Z");
        assert_eq!(e.to_string(), "2026-12-25T23:59:59Z");
        let ev = json!({"start": s.to_string(), "end": e.to_string(), "allDay": true});
        assert_eq!(form_fields(&ev, &tz).2, "2026-12-25");
        // An all-day event that ends at the next midnight ends the day before.
        let ev = json!({"start": "2026-12-24T00:00:00Z", "end": "2026-12-25T00:00:00Z", "allDay": true});
        assert_eq!(form_fields(&ev, &tz).2, "2026-12-24");
    }

    /// Opening an event and saving it unchanged must not move it.
    #[test]
    fn a_timed_event_ending_at_midnight_keeps_its_end() {
        let tz = TimeZone::UTC;
        for (start, end) in [
            ("2026-12-01T10:00:00Z", "2026-12-04T00:00:00Z"),
            ("2026-12-01T22:00:00Z", "2026-12-02T00:00:00Z"),
            ("2026-12-01T00:00:00Z", "2026-12-02T00:00:00Z"),
        ] {
            let ev = json!({"start": start, "end": end, "allDay": false});
            let (date, from, end_date, to) = form_fields(&ev, &tz);
            let (s, e) = form_times(&date, &from, &end_date, &to, false, &tz).unwrap();
            assert_eq!((s.to_string(), e.to_string()), (start.into(), end.into()));
        }
    }

    #[test]
    fn bad_forms_are_refused() {
        let tz = TimeZone::UTC;
        assert!(form_times("tomorrow", "09:00", "", "10:00", false, &tz).unwrap_err().contains("date"));
        assert!(form_times("2026-12-23", "9am", "", "10:00", false, &tz).unwrap_err().contains("time"));
        assert!(form_times("2026-12-23", "10:00", "", "09:00", false, &tz).unwrap_err().contains("before"));
        assert!(form_times("2026-12-23", "", "2026-12-22", "", true, &tz).unwrap_err().contains("before"));
        // No end day: the same day.
        assert!(form_times("2026-12-23", "09:00", "", "10:00", false, &tz).is_ok());
    }
}
