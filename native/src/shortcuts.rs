//! The ⌘? sheet, as frontend/src/components/ShortcutSheet.tsx. It lists only
//! what the native app handles, so it can't promise a key that does nothing;
//! groups join as their views are ported.

use gpui::{ClickEvent, Context, div, prelude::*, px, rgb, rgba};

use crate::Relay;
use crate::theme as t;

pub const GROUPS: &[(&str, Option<&str>, &[(&str, &str)])] = &[
    (
        "Anywhere",
        None,
        &[
            ("⌘ K", "Quick capture and go to"),
            ("⌘ ?", "Keyboard shortcuts"),
            ("⌘ \\", "Show or hide the sidebar"),
            ("⌘ ,", "Settings"),
            ("⌘ R", "Sync with Plane"),
            ("⌘ ⇧ W", "Close the window"),
            ("⌘ Q", "Quit (hold, or press twice)"),
        ],
    ),
    (
        "Go to",
        Some("when you're not typing"),
        &[
            ("G A", "Attention"),
            ("1…9", "Boards, in sidebar order"),
            ("E", "Posts"),
            ("B", "Buffer"),
            ("L", "Timeline"),
            ("T", "Terminal"),
        ],
    ),
    (
        "Terminal",
        None,
        &[
            ("⌘ N", "New session"),
            ("⌘ ⌥ ↓ / ⌘ ⌥ ↑", "Next / previous session"),
            ("⌘ T", "New tab, in the session's folder"),
            ("⌘ D", "Split right"),
            ("⌘ ⇧ D", "Split down"),
            ("⌘ W", "Close the pane"),
            ("⌘ ] / ⌘ [", "Next / previous pane"),
            ("⌘ ⇧ ] / ⌘ ⇧ [", "Next / previous tab"),
        ],
    ),
];

impl Relay {
    pub(crate) fn shortcuts_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.shortcuts_open {
            return None;
        }
        let groups = GROUPS.iter().map(|(title, when, items)| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().text_color(rgb(t::TEXT_STRONG)).child(*title))
                        .children(when.map(|w| div().text_color(rgb(t::TEXT_DIM)).child(w))),
                )
                .children(items.iter().map(|(keys, label)| {
                    div()
                        .flex()
                        .items_center()
                        .child(div().flex_1().text_color(rgb(t::TEXT_MUTED)).child(*label))
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(t::BORDER_STRONG))
                                .text_size(px(11.))
                                .text_color(rgb(t::TEXT))
                                .child(*keys),
                        )
                }))
        });
        Some(
            div()
                .id("shortcuts-backdrop")
                .absolute()
                .inset_0()
                .bg(rgba(0x00000080))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.set_shortcuts(false, window, cx)))
                .child(
                    div()
                        .w(px(440.))
                        .flex()
                        .flex_col()
                        .gap(px(18.))
                        .p(px(20.))
                        .rounded(px(t::R_DIALOG))
                        .bg(rgb(t::POPOVER))
                        .border_1()
                        .border_color(rgb(t::BORDER_STRONG))
                        .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Keyboard shortcuts"))
                        .children(groups),
                ),
        )
    }
}
