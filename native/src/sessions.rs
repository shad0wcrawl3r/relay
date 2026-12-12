//! The terminal's Sessions sidebar (design/README.md, Terminal canvas): every
//! shell relay-term-host is running, which one the pane shows, + for a new
//! one, × to close one. Sessions keep running whichever is shown.

use gpui::{ClickEvent, Context, SharedString, div, prelude::*, px, rgb};
use term_proto::{Info, Status};

use crate::Relay;
use crate::theme::{self as t, icon};

pub const SESSIONS_WIDTH: f32 = 248.0;

const BLUE: u32 = 0x60a5fa;

/// The right-hand note on a row and its colour: "exit 1" red, "running"
/// blue, "idle", "done" green.
pub fn meta(s: &Info) -> (String, u32) {
    match s.status {
        Status::Exited if s.signal.is_some() => ("crashed".into(), t::DANGER),
        Status::Exited => match s.exit_code {
            Some(0) => ("done".into(), t::OK),
            Some(n) => (format!("exit {n}"), t::DANGER),
            None => ("ended".into(), t::TEXT_DIM),
        },
        Status::Running => ("running".into(), BLUE),
        Status::Idle => ("idle".into(), t::TEXT_DIM),
    }
}

/// The mono line under the name: what's running, else the shell.
pub fn subline(s: &Info) -> String {
    match s.status {
        Status::Exited if s.signal.is_some() => s.signal.clone().unwrap_or_default(),
        Status::Running if !s.process.is_empty() => s.process.clone(),
        _ if !s.title.is_empty() => format!("{} · {}", s.shell, s.title),
        _ => s.shell.clone(),
    }
}

/// The note over an ended session's output.
pub fn ended(s: &Info) -> Option<String> {
    if s.status != Status::Exited {
        return None;
    }
    Some(match (&s.signal, s.exit_code) {
        (Some(sig), _) => format!("The shell crashed: {sig}"),
        (None, Some(code)) => format!("The shell exited with code {code}"),
        (None, None) => "The shell ended".into(),
    })
}

/// Whether an ended session is removed: only a shell that exited by itself,
/// and only when the user wants that. A crash keeps its output.
pub fn remove_when_ended(s: &Info, close_on_exit: bool) -> bool {
    s.status == Status::Exited && close_on_exit && s.signal.is_none()
}

/// "3 sessions · 1 running".
pub fn summary(list: &[Info]) -> String {
    let n = list.len();
    let running = list.iter().filter(|s| s.status == Status::Running).count();
    let mut out = format!("{n} session{}", if n == 1 { "" } else { "s" });
    if running > 0 {
        out += &format!(" · {running} running");
    }
    out
}

/// What to show after `gone` (shown in `old`) left: the nearest live session
/// at or after its place, else before it. None means start a new one.
pub fn next_to_show(old: &[Info], new: &[Info], gone: Option<&str>) -> Option<String> {
    let at = gone.and_then(|g| old.iter().position(|s| s.id == g)).unwrap_or(0).min(new.len());
    let live = |s: &&Info| s.status != Status::Exited;
    new[at..].iter().find(live).or_else(|| new[..at].iter().rev().find(live)).map(|s| s.id.clone())
}

/// The session `step` places from `id`, wrapping.
pub fn step(list: &[Info], id: Option<&str>, step: isize) -> Option<String> {
    if list.is_empty() {
        return None;
    }
    let n = list.len() as isize;
    let at = id.and_then(|i| list.iter().position(|s| s.id == i)).map_or(0, |p| p as isize + step);
    Some(list[at.rem_euclid(n) as usize].id.clone())
}

impl Relay {
    pub(crate) fn sessions_view(&self, shown: Option<&str>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = self.visible_sessions();
        let header = div()
            .h(px(48.))
            .flex_none()
            .flex()
            .items_center()
            .px(px(14.))
            .border_b_1()
            .border_color(rgb(t::HAIRLINE))
            .child(div().flex_1().text_color(rgb(t::TEXT_STRONG)).font_weight(gpui::FontWeight::MEDIUM).child("Sessions"))
            .child(
                div()
                    .id("new-session")
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(t::R_BUTTON))
                    .cursor_pointer()
                    .text_color(rgb(t::TEXT_MUTED))
                    .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
                    .font(t::icon_font())
                    .text_size(px(12.))
                    .child(icon::PLUS)
                    .tooltip(|_, cx| tooltip("New session  ⌘T", cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_session_here(window, cx))),
            );

        let rows = list.iter().map(|s| {
            let active = shown == Some(s.id.as_str());
            let (note, color) = meta(s);
            let dot = if s.status == Status::Exited && s.exit_code != Some(0) { t::DANGER } else { color };
            let (show_id, close_id) = (s.id.clone(), s.id.clone());
            let group: SharedString = format!("session-{}", s.id).into();
            div()
                .id(SharedString::from(format!("session-{}", s.id)))
                .group(group.clone())
                .flex()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(t::R_BUTTON))
                .cursor_pointer()
                .when(active, |d| d.bg(rgb(t::NAV_ACTIVE)))
                .when(!active, |d| d.hover(|d| d.bg(rgb(t::NAV_HOVER))))
                .child(div().mt(px(6.)).size(px(7.)).flex_none().rounded_full().bg(rgb(dot)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_color(rgb(if active { t::TEXT_STRONG } else { t::TEXT }))
                                        .child(s.name.clone()),
                                )
                                .child(div().flex_none().text_size(px(11.)).text_color(rgb(color)).child(note))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("close-{}", s.id)))
                                        .flex_none()
                                        .size(px(18.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .invisible()
                                        .group_hover(group, |d| d.visible())
                                        .text_color(rgb(t::TEXT_DIM))
                                        .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
                                        .font(t::icon_font())
                                        .text_size(px(10.))
                                        .child(icon::CLOSE)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.close_session(&close_id, window, cx);
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family(crate::terminal::FONT_FAMILY)
                                .text_size(px(11.))
                                .text_color(rgb(t::TEXT_DIM))
                                .child(subline(s)),
                        ),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.show_session(show_id.clone(), window, cx)))
        });

        div()
            .w(px(SESSIONS_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(t::SIDEBAR))
            .border_r_1()
            .border_color(rgb(t::HAIRLINE))
            .child(header)
            .child(div().id("sessions").flex_1().overflow_y_scroll().p(px(8.)).flex().flex_col().gap(px(2.)).children(rows))
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(rgb(t::HAIRLINE))
                    .text_size(px(11.))
                    .text_color(rgb(t::TEXT_DIM))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_color(rgb(t::TEXT_MUTED)).child(summary(&list)))
                    .child("Sessions keep running when you switch views. Quitting Relay ends them."),
            )
    }
}

fn tooltip(text: &'static str, cx: &mut gpui::App) -> gpui::AnyView {
    cx.new(|_| Tip(text)).into()
}

struct Tip(&'static str);

impl Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(t::R_BUTTON))
            .bg(rgb(t::POPOVER))
            .border_1()
            .border_color(rgb(t::BORDER))
            .text_size(px(12.))
            .text_color(rgb(t::TEXT))
            .font_family(t::UI_FONT)
            .child(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, status: Status, exit: Option<i32>) -> Info {
        Info {
            id: id.into(),
            name: id.into(),
            shell: "zsh".into(),
            title: String::new(),
            process: if status == Status::Running { "vim".into() } else { "zsh".into() },
            status,
            exit_code: exit,
            signal: None,
            cols: 80,
            rows: 24,
            created: 0,
        }
    }

    #[test]
    fn rows_say_what_each_session_is_doing() {
        assert_eq!(meta(&s("a", Status::Exited, Some(0))).0, "done");
        assert_eq!(meta(&s("a", Status::Exited, Some(2))), ("exit 2".into(), t::DANGER));
        assert_eq!(meta(&s("a", Status::Running, None)).0, "running");
        assert_eq!(subline(&s("a", Status::Running, None)), "vim");
        assert_eq!(subline(&s("a", Status::Idle, None)), "zsh");
        let list = [s("a", Status::Idle, None), s("b", Status::Running, None)];
        assert_eq!(summary(&list), "2 sessions · 1 running");
        assert_eq!(summary(&list[..1]), "1 session");
    }

    #[test]
    fn a_crash_is_kept_and_an_exit_follows_the_setting() {
        let quit = s("a", Status::Exited, Some(0));
        let crash = Info { signal: Some("Segmentation fault: 11".into()), exit_code: None, ..quit.clone() };
        assert!(remove_when_ended(&quit, true));
        assert!(!remove_when_ended(&quit, false));
        assert!(!remove_when_ended(&crash, true), "a crash keeps its output");
        assert!(!remove_when_ended(&s("b", Status::Idle, None), true));
        assert_eq!(meta(&crash), ("crashed".into(), t::DANGER));
        assert_eq!(ended(&crash).unwrap(), "The shell crashed: Segmentation fault: 11");
        assert_eq!(ended(&s("c", Status::Exited, Some(3))).unwrap(), "The shell exited with code 3");
        assert_eq!(ended(&s("d", Status::Idle, None)), None);
    }

    #[test]
    fn closing_shows_the_nearest_live_session() {
        let old = [s("a", Status::Idle, None), s("b", Status::Idle, None), s("c", Status::Exited, Some(0)), s("d", Status::Idle, None)];
        let without = |id: &str| old.iter().filter(|x| x.id != id).cloned().collect::<Vec<_>>();
        assert_eq!(next_to_show(&old, &without("b"), Some("b")).as_deref(), Some("d"), "skips the exited one after it");
        assert_eq!(next_to_show(&old, &without("d"), Some("d")).as_deref(), Some("b"), "the last goes back");
        assert_eq!(next_to_show(&old, &[s("c", Status::Exited, Some(0))], Some("a")), None, "none live: a new one");
        assert_eq!(next_to_show(&[], &old, None).as_deref(), Some("a"), "at launch, the first");
    }

    #[test]
    fn stepping_wraps() {
        let list = [s("a", Status::Idle, None), s("b", Status::Idle, None), s("c", Status::Idle, None)];
        assert_eq!(step(&list, Some("c"), 1).as_deref(), Some("a"));
        assert_eq!(step(&list, Some("a"), -1).as_deref(), Some("c"));
        assert_eq!(step(&list, None, 1).as_deref(), Some("a"));
        assert_eq!(step(&[], None, 1), None);
    }
}
