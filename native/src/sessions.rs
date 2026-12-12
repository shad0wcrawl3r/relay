//! The terminal's Sessions sidebar (design/README.md, Terminal canvas), as
//! tmux has them: each session is a set of tabs with its own directory. A
//! row shows its name (the directory's), what's running, and its tabs as
//! tags; + makes a session or a tab, × closes a session with all its tabs.

use gpui::{ClickEvent, Context, SharedString, div, prelude::*, px, rgb};
use term_proto::{Info, Status};

use crate::Relay;
use crate::theme::{self as t, icon, win};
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
    /// Sessions as Rex lists its windows: on the window colour, no divider,
    /// a pill for the selected one, a glyph chip coloured by what's running.
    pub(crate) fn sessions_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ws = &self.term;
        let header = div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .pl(px(16.))
            .pr(px(8.))
            .child(div().flex_1().text_size(px(12.)).text_color(rgb(win::DIM)).child("Sessions"))
            .child(
                crate::workspace::icon_button("new-session", icon::PLUS, "New session  ⌘N", 26.)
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
                let chip = if color == t::TEXT_DIM { if active { win::MUTED } else { win::GLYPH } } else { color };
                let tags: Vec<_> = g
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(ti, tab)| {
                        let current = ti == g.active;
                        let label = ws.info(&tab.focused).map(tab_label).unwrap_or_else(|| "…".into());
                        let panes = tab.root.panes().len();
                        div()
                            .id(SharedString::from(format!("tag-{gid}-{ti}")))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(7.))
                            .rounded(px(5.))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .when(current, |d| d.bg(rgb(win::TAG)).text_color(rgb(win::TITLE)))
                            .when(!current, |d| d.bg(rgb(win::CHIP)).text_color(rgb(win::MUTED)).hover(|d| d.text_color(rgb(win::TITLE))))
                            .child(label)
                            .when(panes > 1, |d| d.child(div().text_color(rgb(win::DIM)).child(format!("{panes}"))))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.select(i, Some(ti), cx);
                            }))
                    })
                    .collect();
                let add = div()
                    .id(SharedString::from(format!("tag-new-{gid}")))
                    .h(px(20.))
                    .w(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .font(t::icon_font())
                    .text_size(px(9.))
                    .text_color(rgb(win::GLYPH))
                    .hover(|d| d.bg(rgb(win::CHIP)).text_color(rgb(win::TITLE)))
                    .when(!active, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
                    .child(icon::PLUS)
                    .tooltip(|_, cx| tooltip("New tab  ⌘T", cx))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.select(i, None, cx);
                        this.new_tab(window, cx);
                    }));
                let line = div()
                    .relative()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(18.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .bg(rgb(win::CHIP))
                            .font(t::icon_font())
                            .text_size(px(10.))
                            .text_color(rgb(chip))
                            .child(icon::TERMINAL),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(if active { win::TITLE } else { win::MUTED }))
                                    .child(group_name(&g.cwd)),
                            )
                            .when(tilde(&g.cwd) != group_name(&g.cwd), |d| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_size(px(12.))
                                        .text_color(rgb(win::DIM))
                                        .child(tilde(&g.cwd)),
                                )
                            }),
                    )
                    // Tabs show as tags, so the note is only what's running or a crash.
                    .when(color != t::TEXT_DIM, |d| {
                        d.child(div().flex_none().text_size(px(11.)).text_color(rgb(color)).group_hover(group.clone(), |d| d.invisible()).child(note))
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("close-group-{gid}")))
                            .absolute()
                            .right(px(-1.))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .invisible()
                            .group_hover(group.clone(), |d| d.visible())
                            .text_color(rgb(win::GLYPH))
                            .hover(|d| d.bg(rgb(win::CHIP)).text_color(rgb(win::TITLE)))
                            .font(t::icon_font())
                            .text_size(px(10.))
                            .child(icon::CLOSE)
                            .tooltip(|_, cx| tooltip("Close the session and its tabs", cx))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.close_group(gid, cx);
                            })),
                    );
                div()
                    .id(SharedString::from(format!("group-{gid}")))
                    .group(group.clone())
                    .flex()
                    .flex_col()
                    .px(px(7.))
                    .pb(px(7.))
                    .rounded(px(win::R_PILL))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(win::PILL)))
                    .when(!active, |d| d.hover(|d| d.bg(rgb(win::HOVER))))
                    .child(line)
                    // Tags line up under the name: chip 18 + gap 8.
                    .child(div().pl(px(26.)).flex().flex_wrap().gap(px(4.)).children(tags).child(add))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_group(i, cx)))
            })
            .collect();

        div()
            .w(px(SESSIONS_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().id("sessions").flex_1().overflow_y_scroll().px(px(8.)).flex().flex_col().gap(px(2.)).children(rows))
            .child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .py(px(12.))
                    .text_size(px(11.))
                    .text_color(rgb(win::DIM))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_color(rgb(win::MUTED)).child(summary(ws.groups.len(), running)))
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
            .bg(rgb(win::PILL))
            .border_1()
            .border_color(rgb(win::EDGE_FOCUS))
            .text_size(px(12.))
            .text_color(rgb(win::TITLE))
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
