//! Timeline: what Buffer will post, what's been published on Dev.to, what's
//! due in Plane and the Mac's calendar events (calendar_view.rs), by day
//! (frontend/src/views/timeline/Timeline.tsx).
//! Each source is optional: it shows whatever is connected. Daily is one
//! day in full; Weekly adds the week's days above it.
//!
//! Buffer posts come from BufferService.Calendar, which keeps its lists a
//! few minutes; arrow clicks that follow each other quickly load once, for
//! where they end up. Locked projects never show. Post text is the user's
//! writing: never log it.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{ClickEvent, Context, SharedString, Window, div, prelude::*, px, rgb};
use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use serde_json::{Value, json};

use crate::buffer_view::{Tab, channel_name};
use crate::plane::{self, Project};
use crate::posts_view::{button, str_of};
use crate::theme as t;
use crate::{Relay, Route};

/// Steps closer together than this load once.
const SETTLE: Duration = Duration::from_millis(350);
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const ARTICLE: u32 = 0x5eead4;
const DUE: u32 = 0x71717a;

pub struct TimelineView {
    pub weekly: bool,
    pub day: Date,
    pub org: String,
    pub orgs: Vec<Value>,
    pub channels: Vec<Value>,
    /// Whether Buffer is signed in; None until Cached answers.
    pub buffer_on: Option<bool>,
    /// Calendar's reply for the last window loaded.
    pub buffer: Option<Value>,
    /// PostService.List's rows.
    pub articles: Vec<Value>,
    pub loading: bool,
    pub error: Option<String>,
    /// Bumped per load, so only the last step's reply counts.
    load_gen: u64,
    /// The Mac's calendars (calendar_view.rs).
    pub cal: crate::calendar_view::CalState,
    pub form: Option<crate::calendar_view::EventForm>,
}

/// A Buffer post's status: its colour and label.
pub fn status_style(status: &str) -> (u32, &'static str) {
    match status {
        "needs_approval" => (0xf59e0b, "Awaiting approval"),
        "sent" => (0x46a758, "Sent"),
        "error" => (0xef4444, "Failed"),
        "sending" => (0x60a5fa, "Sending"),
        _ => (0x60a5fa, "Scheduled"),
    }
}

pub fn monday_of(d: Date) -> Date {
    d.checked_sub((d.weekday().to_monday_zero_offset() as i32).days()).unwrap_or(d)
}

pub fn week_of(d: Date) -> Vec<Date> {
    let m = monday_of(d);
    (0..7).map(|i| m.checked_add(i.days()).unwrap_or(m)).collect()
}

/// The days a view loads around day: [from, to). Weekly includes the weeks
/// either side, so stepping a week shows what's already loaded.
pub fn window_for(weekly: bool, day: Date) -> (Date, Date) {
    if weekly {
        let m = monday_of(day);
        (m.checked_sub(7.days()).unwrap_or(m), m.checked_add(14.days()).unwrap_or(m))
    } else {
        (day, day.tomorrow().unwrap_or(day))
    }
}

#[derive(Clone)]
pub enum Entry {
    Buffer { at: Timestamp, post: Value },
    Article { at: Timestamp, row: Value },
    Due { project: Box<Project>, item: Box<plane::Item> },
    /// A cycle starting or ending that day.
    Cycle { name: String, starts: bool, project: String },
    /// A calendar event; `whole_day` when it fills the day (all day, or a
    /// later day of a longer one).
    Event { at: Timestamp, ev: Value, whole_day: bool },
}

impl Entry {
    fn rank(&self) -> (u8, i64) {
        match self {
            Entry::Cycle { .. } => (0, 0),
            Entry::Event { whole_day: true, .. } => (1, 0),
            Entry::Due { .. } => (1, 1),
            Entry::Buffer { at, .. } | Entry::Article { at, .. } | Entry::Event { at, .. } => (2, at.as_second()),
        }
    }
}

/// Everything by local day. Plane dates have no time, so they lead the day;
/// timed entries follow in order. Done items and locked projects are left out.
pub fn by_day(buffer: &[Value], articles: &[Value], projects: &[Project], events: &[Value], tz: &TimeZone) -> BTreeMap<Date, Vec<Entry>> {
    let mut days: BTreeMap<Date, Vec<Entry>> = BTreeMap::new();
    let mut put = |d: Date, e: Entry| days.entry(d).or_default().push(e);
    for ev in events {
        let Ok(at) = str_of(ev, "start").parse::<Timestamp>() else { continue };
        for (d, whole_day) in crate::calendar_view::event_days(ev, tz) {
            put(d, Entry::Event { at, ev: ev.clone(), whole_day });
        }
    }
    for p in buffer {
        let when = match str_of(p, "sentAt") {
            s if str_of(p, "status") == "sent" && !s.is_empty() => s,
            _ => str_of(p, "dueAt"),
        };
        if let Ok(at) = when.parse::<Timestamp>() {
            put(at.to_zoned(tz.clone()).date(), Entry::Buffer { at, post: p.clone() });
        }
    }
    for a in articles {
        if a["published"] != true {
            continue;
        }
        if let Ok(at) = str_of(a, "publishedAt").parse::<Timestamp>()
            && !str_of(a, "publishedAt").starts_with("0001")
        {
            put(at.to_zoned(tz.clone()).date(), Entry::Article { at, row: a.clone() });
        }
    }
    for p in projects.iter().filter(|p| !p.locked) {
        for it in &p.items {
            let Some(date) = it.target_date.get(..10).and_then(|d| d.parse::<Date>().ok()) else { continue };
            if p.state(&it.state_id).is_some_and(plane::State::is_done) {
                continue;
            }
            put(date, Entry::Due { project: Box::new(Project { items: vec![], cycles: vec![], ..p.clone() }), item: Box::new(it.clone()) });
        }
        for c in &p.cycles {
            for (date, starts) in [(&c.start_date, true), (&c.end_date, false)] {
                if let Some(d) = date.get(..10).and_then(|d| d.parse::<Date>().ok()) {
                    put(d, Entry::Cycle { name: c.name.clone(), starts, project: p.name.clone() });
                }
            }
        }
    }
    for list in days.values_mut() {
        list.sort_by_key(Entry::rank);
    }
    days
}

fn clock(at: Timestamp) -> String {
    at.to_zoned(TimeZone::system()).strftime("%H:%M").to_string()
}

fn long_day(d: Date) -> String {
    d.strftime("%A, %B %-d").to_string()
}

fn short_day(d: Date) -> String {
    d.strftime("%b %-d").to_string()
}

fn service_name(s: &str) -> String {
    match s {
        "linkedin" => "LinkedIn".into(),
        "twitter" => "X".into(),
        "googlebusiness" => "Google Business".into(),
        "" => "Buffer".into(),
        s => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

impl Relay {
    /// Builds the view the first time Timeline opens; every open reloads.
    pub(crate) fn load_timeline(&mut self, cx: &mut Context<Self>) {
        let today = jiff::Zoned::now().date();
        self.timeline.get_or_insert_with(|| TimelineView {
            weekly: true,
            day: today,
            org: String::new(),
            orgs: vec![],
            channels: vec![],
            buffer_on: None,
            buffer: None,
            articles: vec![],
            loading: false,
            error: None,
            load_gen: 0,
            cal: Default::default(),
            form: None,
        });
        self.timeline_sources(false, cx);
        self.calendar_load(cx);
    }

    /// Buffer's organizations and channels (cached, then fresh) and the
    /// article list; then the window's Buffer posts.
    fn timeline_sources(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let cached = core.call("BufferService.Cached", vec![]);
        let list = core.call("PostService.List", vec![]);
        cx.spawn(async move |this, cx| {
            if let Ok(l) = list.await {
                this.update(cx, |this, cx| {
                    if let Some(v) = this.timeline.as_mut() {
                        v.articles = l["posts"].as_array().cloned().unwrap_or_default();
                    }
                    cx.notify();
                })
                .ok();
            }
            let c = cached.await;
            let on = this
                .update(cx, |this, cx| {
                    let Some(v) = this.timeline.as_mut() else { return false };
                    let on = c.as_ref().is_ok_and(|c| c["connected"] == true);
                    v.buffer_on = Some(on);
                    if let Ok(c) = &c
                        && c["overview"].is_object()
                    {
                        this.timeline_overview(&c["overview"], cx);
                    }
                    if on {
                        this.timeline_calendar(fresh, false, cx);
                    }
                    cx.notify();
                    on
                })
                .unwrap_or(false);
            if !on {
                return;
            }
            let o = core.call("BufferService.Overview", vec![]).await;
            this.update(cx, |this, cx| {
                match o {
                    Ok(o) => {
                        let had = this.timeline.as_ref().is_some_and(|v| !v.org.is_empty());
                        this.timeline_overview(&o, cx);
                        if !had {
                            this.timeline_calendar(fresh, false, cx);
                        }
                    }
                    Err(e) => {
                        if let Some(v) = this.timeline.as_mut() {
                            v.error = Some(format!("{e:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn timeline_overview(&mut self, o: &Value, _cx: &mut Context<Self>) {
        let Some(v) = self.timeline.as_mut() else { return };
        v.orgs = o["organizations"].as_array().cloned().unwrap_or_default();
        v.channels = o["channels"].as_array().cloned().unwrap_or_default();
        if !v.orgs.iter().any(|g| str_of(g, "id") == v.org) {
            v.org = v.orgs.first().map(|g| str_of(g, "id").to_string()).unwrap_or_default();
        }
    }

    /// Loads the window's Buffer posts; with `settle`, only once steps stop.
    fn timeline_calendar(&mut self, fresh: bool, settle: bool, cx: &mut Context<Self>) {
        // The Mac's calendars are local: no need to wait for steps to stop.
        self.calendar_events(cx);
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.timeline.as_mut() else { return };
        if v.buffer_on != Some(true) || v.org.is_empty() {
            return;
        }
        v.load_gen += 1;
        v.loading = true;
        v.error = None;
        let generation = v.load_gen;
        let org = v.org.clone();
        let tz = TimeZone::system();
        let (from, to) = window_for(v.weekly, v.day);
        let edge = |d: Date| d.to_zoned(tz.clone()).map(|z| z.timestamp().to_string()).unwrap_or_default();
        let args = vec![json!(org), json!(edge(from)), json!(edge(to)), json!(fresh)];
        cx.notify();
        cx.spawn(async move |this, cx| {
            if settle {
                cx.background_executor().timer(SETTLE).await;
                let current = this.update(cx, |this, _| this.timeline.as_ref().is_some_and(|v| v.load_gen == generation)).unwrap_or(false);
                if !current {
                    return;
                }
            }
            let res = core.call("BufferService.Calendar", args).await;
            this.update(cx, |this, cx| {
                let Some(v) = this.timeline.as_mut().filter(|v| v.load_gen == generation) else { return };
                v.loading = false;
                match res {
                    Ok(c) => v.buffer = Some(c),
                    Err(e) => v.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn timeline_step(&mut self, days: i32, cx: &mut Context<Self>) {
        let Some(v) = self.timeline.as_mut() else { return };
        let step = if v.weekly { 7 * days } else { days };
        v.day = v.day.checked_add(step.days()).unwrap_or(v.day);
        self.timeline_calendar(false, true, cx);
    }

    fn timeline_pick(&mut self, day: Date, cx: &mut Context<Self>) {
        let Some(v) = self.timeline.as_mut() else { return };
        let same_week = monday_of(day) == monday_of(v.day);
        v.day = day;
        // The week's posts are loaded already; a day in it needs no call.
        if !(v.weekly && same_week) {
            self.timeline_calendar(false, true, cx);
        }
        cx.notify();
    }

    fn timeline_open(&mut self, e: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            Entry::Buffer { post, .. } => {
                let tab = Tab::ALL.into_iter().find(|t| t.statuses().contains(&str_of(post, "status"))).unwrap_or(Tab::Queue);
                self.go(Route::Buffer, window, cx);
                self.show_buffer_tab(tab, cx);
            }
            Entry::Article { row, .. } => {
                let id = str_of(row, "id").to_string();
                self.go(Route::Posts, window, cx);
                self.open_post(id, window, cx);
            }
            Entry::Cycle { .. } => {}
            Entry::Event { ev, .. } => {
                if ev["editable"] == true {
                    let day = self.timeline.as_ref().map(|v| v.day).unwrap_or_else(|| jiff::Zoned::now().date());
                    self.event_form_open(Some(ev), day, window, cx);
                }
            }
            Entry::Due { project, item } => {
                let Some(state) = project.state(&item.state_id).cloned() else { return };
                self.go(Route::Project(project.id.clone()), window, cx);
                self.open(plane::Row { item: (**item).clone(), state }, cx);
            }
        }
    }

    // Drawing.

    pub(crate) fn timeline_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.plane.core.is_none() {
            return self.placeholder("Timeline", "relay-core").into_any_element();
        }
        let Some(v) = self.timeline.as_ref() else { return div().into_any_element() };
        let tz = TimeZone::system();
        let posts = v.buffer.as_ref().and_then(|b| b["posts"].as_array().cloned()).unwrap_or_default();
        let days = by_day(&posts, &v.articles, &self.plane.snapshot.projects, &v.cal.events, &tz);
        let today = jiff::Zoned::now().date();
        let week = week_of(v.day);
        let on_today = if v.weekly { monday_of(v.day) == monday_of(today) } else { v.day == today };

        let seg = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .h(px(26.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .text_size(px(12.))
                .cursor_pointer()
                .text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                .when(on, |d| d.bg(rgb(t::NAV_ACTIVE)))
                .child(label)
        };
        let views = div()
            .flex()
            .p(px(2.))
            .rounded(px(t::R_BUTTON))
            .border_1()
            .border_color(rgb(t::BORDER))
            .child(seg("tl-daily", "Daily", !v.weekly).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.timeline_view_mode(false, cx))))
            .child(seg("tl-weekly", "Weekly", v.weekly).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.timeline_view_mode(true, cx))));
        let orgs = (v.orgs.len() > 1).then(|| {
            div().flex().gap(px(4.)).children(v.orgs.iter().map(|g| {
                let id = str_of(g, "id").to_string();
                let on = id == v.org;
                div()
                    .id(SharedString::from(format!("tl-org-{id}")))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(t::R_BUTTON))
                    .border_1()
                    .border_color(rgb(if on { t::BORDER_STRONG } else { t::BORDER }))
                    .text_size(px(12.))
                    .text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT_MUTED }))
                    .cursor_pointer()
                    .child(str_of(g, "name").to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(v) = this.timeline.as_mut()
                            && v.org != id
                        {
                            v.org = id.clone();
                            v.buffer = None;
                            this.timeline_calendar(false, false, cx);
                        }
                    }))
            }))
        });
        let header = div()
            .flex()
            .items_start()
            .flex_wrap()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(240.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(20.)).text_color(rgb(t::TEXT_STRONG)).child("Timeline"))
                    .child(div().text_size(px(13.)).text_color(rgb(t::TEXT_DIM)).child("What's going out on Buffer, what's published on Dev.to, what's due in Plane and what's in your calendar.")),
            )
            .children(self.calendar_buttons(cx))
            .children(orgs)
            .child(views)
            .child(button("tl-refresh", if v.loading { "Loading…" } else { "Refresh" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.timeline_sources(true, cx);
                this.timeline_calendar(true, false, cx);
                this.calendar_load(cx);
            })));

        let back = if v.weekly { "‹ Previous week" } else { "‹ Previous day" };
        let next = if v.weekly { "Next week ›" } else { "Next day ›" };
        let loaded = v.buffer.as_ref().map(|b| plane::synced_ago(str_of(b, "loadedAt"), Timestamp::now())).filter(|s| !s.is_empty());
        let nav = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(button("tl-back", back, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.timeline_step(-1, cx))))
            .child(button("tl-next", next, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.timeline_step(1, cx))))
            .when(!on_today, |d| {
                d.child(button("tl-today", if v.weekly { "This week" } else { "Today" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.timeline_pick(today, cx))))
            })
            .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child(if v.weekly {
                format!("{} – {}", short_day(week[0]), short_day(week[6]))
            } else {
                long_day(v.day)
            }))
            .children(loaded.map(|l| div().ml_auto().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(format!("Buffer posts from {l}"))));

        let mut notes: Vec<gpui::AnyElement> = self.calendar_notes(cx).into_iter().collect();
        if let Some(e) = &v.error {
            notes.push(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e.clone()).into_any_element());
        }
        if let Some(b) = &v.buffer {
            if !str_of(b, "limited").is_empty() {
                notes.push(div().text_size(px(12.)).text_color(rgb(t::WARN)).child(format!("{}. Showing the posts Relay already has.", str_of(b, "limited"))).into_any_element());
            }
            if b["partial"] == true {
                notes.push(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("This account has a lot of posts, so Relay read the first pages only. Some posts may be missing.").into_any_element());
            }
        }
        if v.buffer_on == Some(false) && v.articles.is_empty() && self.plane.snapshot.projects.is_empty() && !v.cal.granted() {
            notes.push(div().text_size(px(13.)).text_color(rgb(t::TEXT_DIM)).child("Connect Plane, Buffer, Dev.to or your calendar to fill the timeline.").into_any_element());
        }

        let strip = v.weekly.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().flex().gap(px(6.)).children(WEEKDAYS.map(|d| div().flex_1().px(px(4.)).text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(d))))
                .child(self.timeline_peek(&days, v.day, -1, today, cx))
                .child(div().flex().gap(px(6.)).children(week.iter().map(|&d| self.timeline_day_card(d, days.get(&d).map_or(&[][..], Vec::as_slice), d == v.day, d == today, true, cx))))
                .child(self.timeline_peek(&days, v.day, 1, today, cx))
        });

        let entries = days.get(&v.day).cloned().unwrap_or_default();
        let list = if entries.is_empty() {
            div()
                .px(px(16.))
                .py(px(24.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(t::BORDER))
                .bg(rgb(t::SURFACE))
                .flex()
                .justify_center()
                .text_size(px(13.))
                .text_color(rgb(t::TEXT_DIM))
                .child("Nothing on this day.")
        } else {
            div().flex().flex_col().gap(px(8.)).children(entries.into_iter().enumerate().map(|(i, e)| self.timeline_entry(i, e, &v.channels, cx)))
        };

        div()
            .id("timeline")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .mx_auto()
                    .max_w(px(980.))
                    .px(px(32.))
                    .pt(px(24.))
                    .pb(px(40.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(header)
                    .child(nav)
                    .children(notes)
                    .children(strip)
                    .when(v.weekly, |d| d.child(div().text_size(px(13.)).text_color(rgb(t::TEXT)).child(long_day(v.day))))
                    .child(list)
                    .child(legend()),
            )
            .into_any_element()
    }

    /// Half of the week before or after, faded; clicking it steps there.
    fn timeline_peek(&self, days: &BTreeMap<Date, Vec<Entry>>, day: Date, side: i32, today: Date, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let other = day.checked_add((7 * side).days()).unwrap_or(day);
        let row = div()
            .absolute()
            .left_0()
            .right_0()
            .flex()
            .gap(px(6.))
            .when(side < 0, |d| d.bottom_0())
            .when(side > 0, |d| d.top_0())
            .children(week_of(other).into_iter().map(|d| self.timeline_day_card(d, days.get(&d).map_or(&[][..], Vec::as_slice), false, d == today, false, cx)));
        div()
            .id(if side < 0 { "tl-peek-before" } else { "tl-peek-after" })
            .relative()
            .h(px(38.))
            .overflow_hidden()
            .opacity(0.4)
            .cursor_pointer()
            .hover(|d| d.opacity(0.75))
            .child(row)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.timeline_step(side, cx)))
    }

    fn timeline_view_mode(&mut self, weekly: bool, cx: &mut Context<Self>) {
        let Some(v) = self.timeline.as_mut() else { return };
        if v.weekly != weekly {
            v.weekly = weekly;
            self.timeline_calendar(false, false, cx);
        }
    }

    fn timeline_day_card(&self, d: Date, entries: &[Entry], selected: bool, today: bool, click: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let posts: Vec<&Value> = entries.iter().filter_map(|e| if let Entry::Buffer { post, .. } = e { Some(post) } else { None }).collect();
        let failed = posts.iter().filter(|p| str_of(p, "status") == "error").count();
        let articles = entries.iter().filter(|e| matches!(e, Entry::Article { .. })).count();
        let due = entries.iter().filter(|e| matches!(e, Entry::Due { .. })).count();
        let cycle = entries.iter().any(|e| matches!(e, Entry::Cycle { .. }));
        let events: Vec<u32> = entries
            .iter()
            .filter_map(|e| if let Entry::Event { ev, .. } = e { Some(crate::calendar_view::hex(str_of(ev, "color"))) } else { None })
            .collect();
        let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        let mut parts = vec![];
        if !posts.is_empty() {
            parts.push(plural(posts.len(), "post"));
        }
        if articles > 0 {
            parts.push(plural(articles, "article"));
        }
        if due > 0 {
            parts.push(format!("{due} due"));
        }
        if !events.is_empty() {
            parts.push(plural(events.len(), "event"));
        }
        let summary = if failed > 0 { format!("{failed} failed") } else if parts.is_empty() { "—".into() } else { parts.join(" · ") };
        div()
            .id(SharedString::from(format!("tl-day-{d}")))
            .flex_1()
            .min_w_0()
            .h(px(76.))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(px(8.))
            .border_1()
            .cursor_pointer()
            .border_color(rgb(if selected { 0xa1a1aa } else if today { 0x52525b } else { t::BORDER }))
            .bg(rgb(if selected { t::NAV_ACTIVE } else { t::SURFACE }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().text_size(px(15.)).text_color(rgb(if today || selected { t::TEXT_STRONG } else { t::TEXT })).child(d.day().to_string()))
                    .when(d.day() == 1, |x| x.child(div().text_size(px(10.)).text_color(rgb(t::TEXT_DIM)).child(d.strftime("%b").to_string())))
                    .when(today, |x| x.child(div().ml_auto().text_size(px(10.)).text_color(rgb(0x60a5fa)).child("Today")))
                    .when(cycle && !today, |x| x.child(div().ml_auto().text_size(px(10.)).text_color(rgb(t::TEXT_MUTED)).child("⚑"))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .children(posts.iter().take(6).map(|p| div().size(px(6.)).rounded_full().bg(rgb(status_style(str_of(p, "status")).0))))
                    .when(articles > 0, |x| x.child(div().size(px(6.)).rounded(px(1.)).bg(rgb(ARTICLE))))
                    .when(due > 0, |x| x.child(div().size(px(6.)).rounded(px(1.)).bg(rgb(DUE))))
                    .children(events.iter().take(6).map(|&c| div().w(px(8.)).h(px(4.)).rounded(px(2.)).bg(rgb(c)))),
            )
            .child(div().mt_auto().truncate().text_size(px(10.5)).text_color(rgb(if failed > 0 { t::DANGER } else { t::TEXT_DIM })).child(summary))
            .when(click, |x| x.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.timeline_pick(d, cx))))
    }

    fn timeline_entry(&self, i: usize, e: Entry, channels: &[Value], cx: &mut Context<Self>) -> gpui::Div {
        let card = || div().flex().gap(px(12.)).p(px(12.)).rounded(px(10.)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::SURFACE));
        let when = |s: String| div().w(px(64.)).flex_none().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(s);
        let link = |id: String, label: &str| {
            div()
                .id(SharedString::from(id))
                .text_size(px(12.))
                .text_color(rgb(t::TEXT_DIM))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                .child(label.to_string())
        };
        let open = {
            let e = e.clone();
            cx.listener(move |this, _: &ClickEvent, window, cx| this.timeline_open(&e, window, cx))
        };
        match &e {
            Entry::Buffer { at, post } => {
                let ch = channels.iter().find(|c| str_of(c, "id") == str_of(post, "channelId"));
                let service = service_name(str_of(post, "channelService"));
                let name = ch.map(channel_name).filter(|n| !n.is_empty()).unwrap_or_else(|| service.clone());
                let (color, label) = status_style(str_of(post, "status"));
                let text = match str_of(post, "text") {
                    "" => "(no text)".to_string(),
                    s => s.to_string(),
                };
                let external = str_of(post, "externalLink").to_string();
                card().child(when(clock(*at))).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(12.))
                                .child(div().text_color(rgb(t::TEXT)).child(name))
                                .child(div().text_color(rgb(t::TEXT_DIM)).child(service))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .px(px(8.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(rgb(t::BORDER))
                                        .text_size(px(11.))
                                        .text_color(rgb(color))
                                        .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
                                        .child(label),
                                ),
                        )
                        .child(div().text_size(px(13.)).text_color(rgb(t::TEXT)).child(text))
                        .when(!str_of(post, "error").is_empty(), |d| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(str_of(post, "error").to_string())))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.))
                                .child(link(format!("tl-open-{i}"), "Show in Buffer tab").on_click(open))
                                .when(!external.is_empty(), |d| {
                                    d.child(link(format!("tl-ext-{i}"), "View post ↗").on_click(move |_, _, cx| cx.open_url(&external)))
                                }),
                        ),
                )
            }
            Entry::Article { at, row } => {
                let url = str_of(row, "url").to_string();
                let views = row["views"].as_i64().unwrap_or(0);
                card().child(when(clock(*at))).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .text_color(rgb(ARTICLE))
                                .child("Published on Dev.to")
                                .when(views > 0, |d| d.child(div().text_color(rgb(t::TEXT_DIM)).child(format!("· {views} views")))),
                        )
                        .child(div().text_size(px(14.)).text_color(rgb(t::TEXT_STRONG)).child(str_of(row, "title").to_string()))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.))
                                .when(row["local"] == true, |d| d.child(link(format!("tl-open-{i}"), "Open in editor").on_click(open)))
                                .when(!url.is_empty(), |d| d.child(link(format!("tl-ext-{i}"), "View on Dev.to ↗").on_click(move |_, _, cx| cx.open_url(&url)))),
                        ),
                )
            }
            Entry::Event { at, ev, whole_day } => {
                let color = crate::calendar_view::hex(str_of(ev, "color"));
                let end = str_of(ev, "end").parse::<Timestamp>().ok();
                let time = if *whole_day { "All day".to_string() } else { end.map(|e| format!("{}–{}", clock(*at), clock(e))).unwrap_or_else(|| clock(*at)) };
                let editable = ev["editable"] == true;
                let mut about = vec![str_of(ev, "calendar").to_string()];
                if !str_of(ev, "location").is_empty() {
                    about.push(str_of(ev, "location").to_string());
                }
                if ev["recurring"] == true {
                    about.push("repeats".into());
                }
                if !editable {
                    about.push("read-only".into());
                }
                card().child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(time)).child(
                    div()
                        .id(SharedString::from(format!("tl-open-{i}")))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .gap(px(10.))
                        .when(editable, |d| d.cursor_pointer())
                        .child(div().w(px(3.)).flex_none().rounded(px(2.)).bg(rgb(color)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(div().text_size(px(14.)).text_color(rgb(t::TEXT_STRONG)).child(match str_of(ev, "title") {
                                    "" => "(no title)".to_string(),
                                    s => s.to_string(),
                                }))
                                .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).truncate().child(about.join(" · "))),
                        )
                        .on_click(open),
                )
            }
            Entry::Cycle { name, starts, project } => card().child(when("All day".into())).child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .text_color(rgb(t::TEXT_MUTED))
                    .child("⚑")
                    .child(div().text_color(rgb(t::TEXT_STRONG)).child(name.clone()))
                    .child(format!("{} · {project}", if *starts { "starts" } else { "ends" })),
            ),
            Entry::Due { project, item } => {
                let state = project.state(&item.state_id).map(|s| format!(" · {}", s.name)).unwrap_or_default();
                let color = project.glyph().bg;
                card().child(when("Due".into())).child(
                    div()
                        .id(SharedString::from(format!("tl-open-{i}")))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .cursor_pointer()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(12.))
                                .text_color(rgb(t::TEXT_DIM))
                                .child(div().size(px(8.)).rounded(px(2.)).bg(rgb(color)))
                                .child(format!("{} · {}{state}", project.name, item.key)),
                        )
                        .child(div().text_size(px(14.)).text_color(rgb(t::TEXT_STRONG)).child(item.name.clone()))
                        .on_click(open),
                )
            }
        }
    }
}

fn legend() -> gpui::Div {
    let dot = |c: u32, label: &str, round: bool| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().size(px(6.)).bg(rgb(c)).when(round, |d| d.rounded_full()).when(!round, |d| d.rounded(px(1.))))
            .child(label.to_string())
    };
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(16.))
        .gap_y(px(4.))
        .text_size(px(11.))
        .text_color(rgb(t::TEXT_DIM))
        .children(["scheduled", "needs_approval", "sent", "error"].map(|s| {
            let (c, l) = status_style(s);
            dot(c, l, true)
        }))
        .child(dot(ARTICLE, "Published on Dev.to", false))
        .child(dot(DUE, "Due in Plane", false))
        .child(div().flex().items_center().gap(px(6.)).child(div().w(px(8.)).h(px(4.)).rounded(px(2.)).bg(rgb(0x60a5fa))).child("Calendar event, in its calendar's colour"))
        .child(div().flex().items_center().gap(px(6.)).child("⚑").child("Cycle starts or ends"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn windows() {
        let sat = date(2026, 12, 19);
        assert_eq!(monday_of(sat), date(2026, 12, 14));
        assert_eq!(monday_of(date(2026, 12, 14)), date(2026, 12, 14));
        assert_eq!(window_for(true, sat), (date(2026, 12, 7), date(2026, 12, 28)));
        assert_eq!(window_for(false, sat), (sat, date(2026, 12, 20)));
        assert_eq!(week_of(sat).len(), 7);
    }

    #[test]
    fn entries_by_day() {
        let tz = TimeZone::UTC;
        let buffer = vec![
            json!({"id": "b2", "status": "scheduled", "dueAt": "2026-12-14T15:00:00Z"}),
            json!({"id": "b1", "status": "sent", "dueAt": "2026-12-13T09:00:00Z", "sentAt": "2026-12-14T08:00:00Z"}),
        ];
        let articles = vec![
            json!({"id": "a", "published": true, "publishedAt": "2026-12-14T10:00:00Z"}),
            json!({"id": "d", "published": false, "publishedAt": "2026-12-14T10:00:00Z"}),
        ];
        let mut p = Project { id: "p".into(), ..Default::default() };
        p.states = vec![
            plane::State { id: "todo".into(), group: "unstarted".into(), ..Default::default() },
            plane::State { id: "done".into(), group: "completed".into(), ..Default::default() },
        ];
        let item = |id: &str, state: &str| plane::Item { id: id.into(), state_id: state.into(), target_date: "2026-12-14".into(), ..Default::default() };
        p.items = vec![item("open", "todo"), item("finished", "done")];
        p.cycles = vec![plane::Cycle { name: "Sprint".into(), start_date: "2026-12-14".into(), end_date: "2026-12-14T00:00:00Z".into(), ..Default::default() }];
        let mut locked = p.clone();
        locked.locked = true;

        let events = vec![
            json!({"id": "e-lunch", "start": "2026-12-14T12:00:00Z", "end": "2026-12-14T13:00:00Z"}),
            json!({"id": "e-trip", "start": "2026-12-14T00:00:00Z", "end": "2026-12-14T23:59:59Z", "allDay": true}),
            json!({"id": "e-late", "start": "2026-12-14T23:00:00Z", "end": "2026-12-15T01:00:00Z"}),
        ];
        let days = by_day(&buffer, &articles, &[p, locked], &events, &tz);
        let ids = |d| -> Vec<String> {
            days[&d]
                .iter()
                .map(|e| match e {
                    Entry::Buffer { post, .. } | Entry::Article { row: post, .. } | Entry::Event { ev: post, .. } => str_of(post, "id").to_string(),
                    Entry::Due { item, .. } => item.id.clone(),
                    Entry::Cycle { name, .. } => name.clone(),
                })
                .collect()
        };
        // Cycles, all-day events, then due items; then by time, a sent post by
        // when it went out.
        assert_eq!(ids(date(2026, 12, 14)), ["Sprint", "Sprint", "e-trip", "open", "b1", "a", "e-lunch", "b2", "e-late"]);
        // The overnight event fills the next morning too.
        assert_eq!(ids(date(2026, 12, 15)), ["e-late"]);
        assert_eq!(days.len(), 2);
    }
}
