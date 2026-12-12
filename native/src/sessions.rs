//! The terminal's Sessions sidebar (design/README.md, Terminal canvas), as
//! tmux has them: each session is a set of tabs with its own directory. A
//! row shows its name (the directory's), what's running and where it starts
//! tabs; + makes one, × closes one with all its tabs.

use gpui::{ClickEvent, Context, SharedString, div, prelude::*, px, rgb};
use term_proto::{Info, Status};

use crate::Relay;
use crate::theme::{self as t, icon};
use crate::workspace::{Group, home};

pub const SESSIONS_WIDTH: f32 = 248.0;

const BLUE: u32 = 0x60a5fa;

/// A path with the home folder as ~.
pub fn tilde(path: &str) -> String {
    tilde_in(path, &home())
}

fn tilde_in(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// A session is named after its directory: "relay", "~", "/".
pub fn group_name(cwd: &str) -> String {
    let t = tilde(cwd);
    match t.rsplit('/').find(|p| !p.is_empty()) {
        Some(last) => last.to_string(),
        None if t.is_empty() => "~".into(),
        None => "/".into(),
    }
}

/// A tab or pane is named after what runs in it: "nvim", else the shell.
pub fn tab_label(s: &Info) -> String {
    if s.status != Status::Exited && !s.process.is_empty() { s.process.clone() } else { s.shell.clone() }
}

/// The note on a session's row and its colour: a crash, what's running,
/// else how many tabs.
pub fn group_meta(group: &Group, shells: &[&Info]) -> (String, u32) {
    if shells.iter().any(|s| s.status == Status::Exited && s.signal.is_some()) {
        return ("crashed".into(), t::DANGER);
    }
    let running: Vec<_> = shells.iter().filter(|s| s.status == Status::Running).collect();
    match running.as_slice() {
        [one] => (tab_label(one), BLUE),
        [_, ..] => (format!("{} running", running.len()), BLUE),
        [] => {
            let n = group.tabs.len();
            (format!("{n} tab{}", if n == 1 { "" } else { "s" }), t::TEXT_DIM)
        }
    }
}

/// The note over an ended shell's output.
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

/// Whether an ended shell is removed: only one that exited by itself, and
/// only when the user wants that. A crash keeps its output.
pub fn remove_when_ended(s: &Info, close_on_exit: bool) -> bool {
    s.status == Status::Exited && close_on_exit && s.signal.is_none()
}

/// "2 sessions · 1 running".
pub fn summary(groups: usize, running: usize) -> String {
    let mut out = format!("{groups} session{}", if groups == 1 { "" } else { "s" });
    if running > 0 {
        out += &format!(" · {running} running");
    }
    out
}

impl Relay {
    pub(crate) fn sessions_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ws = &self.term;
        let header = div()
            .h(px(48.))
            .flex_none()
            .flex()
            .items_center()
            .px(px(14.))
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
                    .tooltip(|_, cx| tooltip("New session  ⌘N", cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_group(window, cx))),
            );

        let mut running = 0;
        let rows: Vec<_> = ws
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let shells: Vec<&Info> = g.shells().iter().filter_map(|id| ws.info(id)).collect();
                running += shells.iter().filter(|s| s.status == Status::Running).count();
                let active = i == ws.active;
                let (note, color) = group_meta(g, &shells);
                let gid = g.id;
                let group: SharedString = format!("group-{gid}").into();
                div()
                    .id(SharedString::from(format!("group-{gid}")))
                    .group(group.clone())
                    .flex()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(t::R_CARD))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(t::NAV_ACTIVE)))
                    .when(!active, |d| d.hover(|d| d.bg(rgb(t::NAV_HOVER))))
                    .child(div().mt(px(6.)).size(px(7.)).flex_none().rounded_full().bg(rgb(color)))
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
                                            .child(group_name(&g.cwd)),
                                    )
                                    .child(div().flex_none().text_size(px(11.)).text_color(rgb(color)).child(note))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("close-group-{gid}")))
                                            .flex_none()
                                            .size(px(18.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(5.))
                                            .invisible()
                                            .group_hover(group, |d| d.visible())
                                            .text_color(rgb(t::TEXT_DIM))
                                            .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
                                            .font(t::icon_font())
                                            .text_size(px(10.))
                                            .child(icon::CLOSE)
                                            .tooltip(|_, cx| tooltip("Close the session and its tabs", cx))
                                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.close_group(gid, cx);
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
                                    .child(tilde(&g.cwd)),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_group(i, cx)))
            })
            .collect();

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
            .child(div().id("sessions").flex_1().overflow_y_scroll().px(px(8.)).flex().flex_col().gap(px(2.)).children(rows))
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
                    .child(div().text_color(rgb(t::TEXT_MUTED)).child(summary(ws.groups.len(), running)))
                    .child("New tabs start in the session's folder. With one tab, it follows that tab's cd; ⌘K changes it."),
            )
    }
}

pub(crate) fn tooltip(text: &'static str, cx: &mut gpui::App) -> gpui::AnyView {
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
    use crate::layout::Tab;

    fn s(id: &str, status: Status) -> Info {
        Info {
            id: id.into(),
            name: String::new(),
            shell: "zsh".into(),
            title: String::new(),
            process: if status == Status::Running { "vim".into() } else { "zsh".into() },
            cwd: String::new(),
            status,
            exit_code: None,
            signal: None,
            cols: 80,
            rows: 24,
            created: 0,
        }
    }

    #[test]
    fn names_and_paths() {
        assert_eq!(tilde_in("/Users/a/src/relay", "/Users/a"), "~/src/relay");
        assert_eq!(tilde_in("/Users/a", "/Users/a"), "~");
        assert_eq!(tilde_in("/Users/ab", "/Users/a"), "/Users/ab");
        assert_eq!(group_name("/tmp/x/"), "x");
        assert_eq!(group_name("/"), "/");
        assert_eq!(group_name(&home()), "~");
        assert_eq!(tab_label(&s("a", Status::Running)), "vim");
        assert_eq!(tab_label(&Info { process: String::new(), ..s("a", Status::Idle) }), "zsh");
    }

    #[test]
    fn a_session_row_says_what_matters_most() {
        let g = Group { id: 1, cwd: "/".into(), tabs: vec![Tab::new("a".into()), Tab::new("b".into())], active: 0 };
        let (idle, run) = (s("a", Status::Idle), s("b", Status::Running));
        assert_eq!(group_meta(&g, &[&idle, &idle]), ("2 tabs".into(), t::TEXT_DIM));
        assert_eq!(group_meta(&g, &[&idle, &run]), ("vim".into(), BLUE));
        assert_eq!(group_meta(&g, &[&run, &run]).0, "2 running");
        let crash = Info { status: Status::Exited, signal: Some("Killed: 9".into()), ..idle.clone() };
        assert_eq!(group_meta(&g, &[&crash, &run]).0, "crashed");
        assert_eq!(summary(2, 1), "2 sessions · 1 running");
        assert_eq!(summary(1, 0), "1 session");
    }

    #[test]
    fn a_crash_is_kept_and_an_exit_follows_the_setting() {
        let quit = Info { status: Status::Exited, exit_code: Some(0), ..s("a", Status::Idle) };
        let crash = Info { signal: Some("Segmentation fault: 11".into()), exit_code: None, ..quit.clone() };
        assert!(remove_when_ended(&quit, true));
        assert!(!remove_when_ended(&quit, false));
        assert!(!remove_when_ended(&crash, true), "a crash keeps its output");
        assert!(!remove_when_ended(&s("b", Status::Idle), true));
        assert_eq!(ended(&crash).unwrap(), "The shell crashed: Segmentation fault: 11");
        assert_eq!(ended(&Info { exit_code: Some(3), ..quit }).unwrap(), "The shell exited with code 3");
        assert_eq!(ended(&s("d", Status::Idle)), None);
    }
}
