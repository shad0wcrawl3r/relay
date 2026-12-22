//! Moving Relay to another computer (frontend/src/components/SettingsTransfer.tsx):
//! export seals the settings and API keys into a file in Downloads that only
//! opens with six words; import asks for the words. All offline; the sealing
//! is relay-core's (backupservice.go). Settings → Storage has both, the
//! guide's first page has Import.
//!
//! The file to import is picked here, in the app's own dialog: relay-core
//! has no window to open one from.

use gpui::{ClickEvent, ClipboardItem, Context, Entity, Focusable, Subscription, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::{button, str_of};
use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};

/// The export's file name, from its path.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// How many words are typed: any case, spaces or hyphens between them.
pub fn word_count(s: &str) -> usize {
    s.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()).count()
}

/// Where an import was started; after it, that place reloads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum From {
    Settings,
    Guide,
}

pub struct Import {
    pub path: String,
    pub words: Entity<TextInput>,
    pub busy: bool,
    pub error: Option<String>,
    /// ImportResult once it worked.
    pub done: Option<Value>,
    pub from: From,
    _subs: Vec<Subscription>,
}

#[derive(Default)]
pub struct Transfer {
    pub exporting: bool,
    /// ExportResult: path, passphrase, words.
    pub exported: Option<Value>,
    pub copied: bool,
    pub import: Option<Import>,
}

impl Relay {
    pub(crate) fn export_settings(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        if self.transfer.exporting {
            return;
        }
        self.transfer.exporting = true;
        cx.notify();
        let call = core.call("SettingsService.ExportSettings", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                this.transfer.exporting = false;
                match res {
                    Ok(r) => this.transfer.exported = Some(r),
                    Err(e) => this.toast(format!("Couldn't export settings: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Picks an export, then asks for its words.
    pub(crate) fn choose_import(&mut self, from: From, window: &mut Window, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) });
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = pick.await else { return };
            let Some(path) = paths.first().map(|p| p.to_string_lossy().into_owned()) else { return };
            cx.update_window(handle, |_, window, cx| this.update(cx, |this, cx| this.start_import(path, from, window, cx))).ok();
        })
        .detach();
    }

    fn start_import(&mut self, path: String, from: From, window: &mut Window, cx: &mut Context<Self>) {
        let words = cx.new(|cx| TextInput::new("six words, in order", cx));
        let subs = vec![cx.subscribe_in(&words, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.run_import(cx),
            InputEvent::Cancel => this.close_import(window, cx),
            InputEvent::Changed => {
                if let Some(i) = this.transfer.import.as_mut() {
                    i.error = None;
                }
                cx.notify()
            }
            _ => {}
        })];
        words.focus_handle(cx).focus(window, cx);
        self.transfer.import = Some(Import { path, words, busy: false, error: None, done: None, from, _subs: subs });
        cx.notify();
    }

    fn run_import(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(i) = self.transfer.import.as_mut().filter(|i| !i.busy && i.done.is_none()) else { return };
        let words = i.words.read(cx).text().to_string();
        if word_count(&words) == 0 {
            return;
        }
        i.busy = true;
        i.error = None;
        cx.notify();
        let call = core.call("SettingsService.ImportSettings", vec![json!(i.path), json!(words)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(i) = this.transfer.import.as_mut() else { return };
                i.busy = false;
                match res {
                    Ok(r) => i.done = Some(r),
                    Err(e) => i.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Closes the import; after one that worked, Settings or the guide
    /// reload with what it brought in.
    fn close_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.transfer.import.take_if(|i| !i.busy) else { return };
        if i.done.is_some() {
            if self.settings.is_some() {
                self.settings = None;
                self.load_settings(window, cx);
            }
            if i.from == From::Guide && self.guide.is_some() {
                // Start over from the first step the import didn't cover.
                self.guide = None;
                self.open_guide(window, cx);
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Settings → Storage's "Move to another computer" buttons.
    pub(crate) fn transfer_buttons(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .gap(px(8.))
            .child(
                button("export-settings", if self.transfer.exporting { "Exporting…" } else { "Export settings" }, false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.export_settings(cx))),
            )
            .child(button("import-settings", "Import settings", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.choose_import(From::Settings, window, cx))))
    }

    /// The guide's "Moving from another computer?" note.
    pub(crate) fn guide_import_note(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(t::BORDER))
            .bg(rgb(t::SURFACE))
            .text_size(px(12.))
            .text_color(rgb(t::TEXT_MUTED))
            .child("Moving from another computer?")
            .child(
                div()
                    .id("guide-import")
                    .text_color(rgb(0x93c5fd))
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child("Import your settings")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.choose_import(From::Guide, window, cx))),
            )
            .child("with the six words from your export, then sign in to Buffer and Plane.")
    }

    /// The export's words, or the import's, over everything.
    pub(crate) fn transfer_view(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if let Some(i) = &self.transfer.import {
            return Some(self.import_dialog(i, cx));
        }
        let r = self.transfer.exported.as_ref()?;
        let path = str_of(r, "path").to_string();
        let pass = str_of(r, "passphrase").to_string();
        let words: Vec<String> = r["words"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_string)).collect();
        let grid = div().flex().flex_wrap().gap(px(8.)).children(words.into_iter().enumerate().map(|(n, w)| {
            div()
                .w(px(128.))
                .flex()
                .items_baseline()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(t::BORDER))
                .bg(rgb(t::SURFACE))
                .child(div().w(px(12.)).text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child((n + 1).to_string()))
                .child(div().font_family(crate::ui::editor::FONT_FAMILY).text_size(px(14.)).text_color(rgb(t::TEXT_STRONG)).child(w))
        }));
        let name = file_name(&path).to_string();
        let steps = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(13.))
            .text_color(rgb(t::TEXT_MUTED))
            .child(div().text_color(rgb(t::TEXT_STRONG)).child("To use it on another computer"))
            .child(format!("1. Copy {name} there: a USB stick, AirDrop, or a cloud folder."))
            .child("2. Install Relay and open Settings → Storage → Import settings, or Import on the setup guide's first page.")
            .child("3. Pick the file and type the six words in order.");
        let reveal = path.clone();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().text_color(rgb(t::TEXT_MUTED)).child(format!("Saved to {path}. It holds your settings and API keys, locked with these words.")))
            .child(grid)
            .child(steps)
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                "Write the words down or keep them in a password manager, and keep them apart from the file: together they unlock your API keys. Relay doesn't store them. Lost them? Export again on this computer; while your settings haven't changed, you get the same words, and they open this file too. Buffer and Plane sign-ins aren't included: sign in again on the new computer.",
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(button("export-reveal", "Show file", false).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.reveal_path(std::path::Path::new(&reveal)))))
                    .child(div().flex_1())
                    .child(button("export-copy", if self.transfer.copied { "Copied" } else { "Copy words" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(pass.clone()));
                        this.transfer.copied = true;
                        cx.notify();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                            this.update(cx, |this, cx| {
                                this.transfer.copied = false;
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    })))
                    .child(button("export-done", "Done", true).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.transfer.exported = None;
                        cx.notify();
                    }))),
            );
        Some(self.dialog_frame_w("Settings exported", 520., body))
    }

    fn import_dialog(&self, i: &Import, cx: &mut Context<Self>) -> gpui::AnyElement {
        if let Some(done) = &i.done {
            let brought: Vec<&str> = done["imported"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let body = div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(div().text_color(rgb(t::TEXT_MUTED)).child(format!("Brought in: {}.", brought.join(", "))))
                .child(div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("• Sign in to Buffer and Plane again; sign-ins stay with the computer they were made on."))
                .when(done["shellKept"] == true, |d| {
                    d.child(div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("• The exported terminal shell isn't on this computer, so Relay kept the current one."))
                })
                .child(div().flex().justify_end().child(button("import-done", "Done", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_import(window, cx)))));
            return self.dialog_frame_w("Settings imported", 460., body);
        }
        let count = word_count(i.words.read(cx).text());
        let hint = if count == 0 { "Any case; spaces or hyphens between words.".to_string() } else { format!("{count} of 6 words") };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_color(rgb(t::TEXT_MUTED)).child(format!(
                "Type the six words shown when {} was exported. Its settings and API keys replace the ones on this computer; projects locked here stay locked.",
                file_name(&i.path)
            )))
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child("Passphrase"))
            .child(div().px(px(10.)).py(px(6.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::SURFACE)).font_family(crate::ui::editor::FONT_FAMILY).child(i.words.clone()))
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(hint))
            .when_some(i.error.clone(), |d, e| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("import-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_import(window, cx))))
                    .child(button("import-run", if i.busy { "Unlocking…" } else { "Import" }, count > 0 && !i.busy).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_import(cx)))),
            );
        self.dialog_frame_w("Import settings", 460., body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_names() {
        assert_eq!(word_count(""), 0);
        assert_eq!(word_count("Apple-banana  cherry\tdog-egg fig"), 6);
        assert_eq!(word_count(" -- "), 0);
        assert_eq!(file_name("/Users/a/Downloads/relay-settings-2026-12-22.relaysettings"), "relay-settings-2026-12-22.relaysettings");
        assert_eq!(file_name("C:\\x\\y.relaysettings"), "y.relaysettings");
        assert_eq!(file_name("plain"), "plain");
    }
}
