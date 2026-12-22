//! Settings → About and What's new (frontend/src/components/About.tsx,
//! Changelog.tsx, lib/bugReport.ts), from relay-core's UpdateService.
//!
//! - About: how this copy was built, Copy build info, Report a bug (a GitHub
//!   issue with the version, platform and build info only: never logs,
//!   settings or anything from projects, posts or the terminal), the update
//!   check and the changelog, one release per section.
//! - What's new: once, the first launch after an update. relay-core decides
//!   (never on a fresh install; in dev builds only with RELAY_WHATS_NEW);
//!   closing it records the version as seen.
//!
//! The changelog is plain text from CHANGELOG.md: nothing is rendered as
//! markup or links. Updating isn't offered here: the native app has no
//! release package yet, so a newer release opens its page.

use std::collections::HashSet;

use gpui::{ClickEvent, ClipboardItem, Context, SharedString, Window, div, prelude::*, px, rgb, rgba};
use serde_json::Value;

use crate::Relay;
use crate::posts_view::{button, str_of};
use crate::theme as t;

const REPO: &str = "https://github.com/shad0wcrawl3r/relay";

/// The rows About shows and Copy build info copies (bugReport.ts buildRows),
/// with the native app in place of Wails.
pub fn build_rows(b: &Value) -> Vec<(&'static str, String)> {
    let dev = b["dev"] == true;
    let version = if dev { format!("{} (dev build of {})", str_of(b, "display"), str_of(b, "version")) } else { str_of(b, "version").to_string() };
    let commit = match str_of(b, "commit") {
        "" => "Unknown".to_string(),
        c if b["dirty"] == true => format!("{c} with uncommitted changes"),
        c => c.to_string(),
    };
    let or_unknown = |s: &str| if s.is_empty() { "Unknown".to_string() } else { s.to_string() };
    vec![
        ("Version", version),
        ("Build", if dev { "Development" } else { "Release" }.to_string()),
        ("Commit", commit),
        ("Commit date", or_unknown(str_of(b, "commitDate"))),
        ("Platform", or_unknown(str_of(b, "platform"))),
        ("Go", or_unknown(str_of(b, "go"))),
        ("Interface", format!("Native (GPUI), relay-native {}", env!("CARGO_PKG_VERSION"))),
    ]
}

/// Copy build info's text.
pub fn build_text(b: &Value) -> String {
    std::iter::once("Relay".to_string()).chain(build_rows(b).into_iter().map(|(k, v)| format!("{k}: {v}"))).collect::<Vec<_>>().join("\n")
}

/// A new GitHub issue from the bug form, with only the version, platform and
/// build info filled in.
pub fn bug_report_url(b: Option<&Value>) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    q.append_pair("template", "bug_report.yml");
    if let Some(b) = b {
        q.append_pair("version", &build_rows(b)[0].1);
        q.append_pair("platform", str_of(b, "platform"));
        q.append_pair("build", &build_text(b));
    }
    format!("{REPO}/issues/new?{}", q.finish())
}

/// The changelog's version for this copy: dev builds are Unreleased.
pub fn current_entry(build: &Value) -> String {
    if build["dev"] == true { "Unreleased".to_string() } else { str_of(build, "version").to_string() }
}

/// "Nov 14, 2026" from a YYYY-MM-DD date; anything else as given.
pub fn release_day(iso: &str) -> String {
    iso.parse::<jiff::civil::Date>().map(|d| d.strftime("%b %-d, %Y").to_string()).unwrap_or_else(|_| iso.to_string())
}

pub struct About {
    /// UpdateService.Build.
    pub build: Option<Value>,
    /// UpdateService.Changelog: version, date, changes.
    pub changelog: Option<Vec<Value>>,
    /// Releases shown open.
    pub open: HashSet<String>,
    /// UpdateService.Status's autoCheck; None until it answers.
    pub auto_check: Option<bool>,
    pub checking: bool,
    /// The last check's answer, in words, and a release page to open.
    pub checked: Option<(String, Option<String>)>,
    pub copied: bool,
}

/// What's new: the version and its entries since the last one seen.
pub struct WhatsNew {
    pub version: String,
    pub entries: Vec<Value>,
}

fn changes(list: &Value) -> gpui::Div {
    let items: Vec<String> = list.as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect();
    if items.is_empty() {
        return div().text_size(px(13.)).text_color(rgb(t::TEXT_DIM)).child("No changes listed.");
    }
    div().flex().flex_col().gap(px(6.)).children(items.into_iter().map(|c| {
        div()
            .flex()
            .gap(px(8.))
            .text_size(px(13.))
            .child(div().flex_none().text_color(rgb(t::TEXT_DIM)).child("•"))
            .child(div().flex_1().min_w_0().text_color(rgb(t::TEXT)).child(c))
    }))
}

impl Relay {
    /// Loads About the first time its tab opens.
    pub(crate) fn load_about(&mut self, cx: &mut Context<Self>) {
        if self.about.is_some() {
            return;
        }
        let Some(core) = self.plane.core.clone() else { return };
        self.about = Some(About { build: None, changelog: None, open: HashSet::new(), auto_check: None, checking: false, checked: None, copied: false });
        let build = core.call("UpdateService.Build", vec![]);
        let log = core.call("UpdateService.Changelog", vec![]);
        let status = core.call("UpdateService.Status", vec![]);
        cx.spawn(async move |this, cx| {
            let (build, log, status) = (build.await, log.await, status.await);
            this.update(cx, |this, cx| {
                let Some(a) = this.about.as_mut() else { return };
                a.build = build.ok();
                a.changelog = Some(log.ok().and_then(|l| l.as_array().cloned()).unwrap_or_default());
                a.auto_check = status.ok().and_then(|s| s["autoCheck"].as_bool());
                // This copy's release starts open; in dev builds, Unreleased.
                let current = a.build.as_ref().map(current_entry).unwrap_or_default();
                let first = a.changelog.iter().flatten().map(|e| str_of(e, "version").to_string()).find(|v| *v == current);
                let open = first.or_else(|| a.changelog.iter().flatten().next().map(|e| str_of(e, "version").to_string()));
                a.open.extend(open);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Turns the update check at launch on or off (Privacy and About).
    pub(crate) fn set_auto_check(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        if let Some(a) = self.about.as_mut() {
            a.auto_check = Some(on);
        }
        cx.notify();
        let call = core.call("UpdateService.SetAutoCheck", vec![serde_json::json!(on)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(s) => {
                        if let Some(a) = this.about.as_mut() {
                            a.auto_check = s["autoCheck"].as_bool();
                        }
                    }
                    Err(e) => this.toast(format!("Couldn't change the update check: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks GitHub's public releases list for a newer Relay. Nothing about
    /// the user is sent and nothing is downloaded.
    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(a) = self.about.as_mut().filter(|a| !a.checking) else { return };
        a.checking = true;
        a.checked = None;
        cx.notify();
        let call = core.call("UpdateService.Check", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(a) = this.about.as_mut() else { return };
                a.checking = false;
                a.checked = Some(match res {
                    Ok(info) if info["available"] == true => {
                        let url = str_of(&info, "url").to_string();
                        (format!("Relay {} is out.", str_of(&info, "version")), (!url.is_empty()).then_some(url))
                    }
                    Ok(_) => ("You have the newest Relay.".to_string(), None),
                    Err(e) => (format!("Couldn't check: {e:#}"), None),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// relay-core's update:available, from its check at launch.
    pub(crate) fn update_available(&mut self, info: &Value, cx: &mut Context<Self>) {
        let url = str_of(info, "url").to_string();
        if url.is_empty() {
            return;
        }
        let text = format!("Relay {} is available", str_of(info, "version"));
        self.toasts.tell(text, crate::toast::Action::OpenUrl(url), std::time::Instant::now());
        cx.notify();
    }

    /// Asks relay-core whether there's anything new to show, at launch.
    pub(crate) fn whats_new_at_launch(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call("UpdateService.WhatsNew", vec![]);
        cx.spawn(async move |this, cx| {
            let Ok(w) = call.await else { return };
            let entries = w["entries"].as_array().cloned().unwrap_or_default();
            if entries.is_empty() {
                return;
            }
            this.update(cx, |this, cx| {
                this.whats_new = Some(WhatsNew { version: str_of(&w, "version").to_string(), entries });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Closes What's new and records the version as seen; `all` opens About.
    fn close_whats_new(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.whats_new = None;
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("UpdateService.MarkSeen", vec![]);
            cx.spawn(async move |_, _| {
                let _ = call.await;
            })
            .detach();
        }
        if all {
            self.settings_tab = "About";
            self.go(crate::Route::Settings, window, cx);
            self.load_about(cx);
        }
        cx.notify();
    }

    /// The What's new dialog, over everything but the setup guide.
    pub(crate) fn whats_new_view(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.guide.is_some() {
            return None;
        }
        let w = self.whats_new.as_ref()?;
        let n = w.entries.len();
        let lead = if n > 1 { format!("Here's what changed in the {n} releases since you last opened it.") } else { "Here's what changed.".to_string() };
        let list = div().id("whats-new-list").max_h(px(380.)).overflow_y_scroll().flex().flex_col().gap(px(16.)).children(w.entries.iter().map(|e| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .when(n > 1, |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .items_baseline()
                            .child(div().font_family(crate::ui::editor::FONT_FAMILY).text_color(rgb(t::TEXT_STRONG)).child(str_of(e, "version").to_string()))
                            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(release_day(str_of(e, "date")))),
                    )
                })
                .child(changes(&e["changes"]))
        }));
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x00000099))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("whats-new")
                        .w(px(520.))
                        .p(px(20.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .rounded(px(t::R_DIALOG))
                        .border_1()
                        .border_color(rgb(t::BORDER))
                        .bg(rgb(t::POPOVER))
                        .occlude()
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .items_center()
                                .child(div().text_color(rgb(0x818cf8)).child("✦"))
                                .child(div().text_size(px(16.)).text_color(rgb(t::TEXT_STRONG)).child(format!("Relay updated to {}", w.version))),
                        )
                        .child(div().text_color(rgb(t::TEXT_MUTED)).child(lead))
                        .child(list)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button("whats-new-all", "All changes", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_whats_new(true, window, cx))))
                                .child(button("whats-new-ok", "Got it", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_whats_new(false, window, cx)))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Settings → About.
    pub(crate) fn about_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(a) = &self.about else { return self.not_loaded() };
        let Some(b) = &a.build else { return self.not_loaded() };
        let rows = build_rows(b).into_iter().map(|(k, v)| {
            div()
                .flex()
                .gap(px(16.))
                .child(div().w(px(140.)).flex_none().text_color(rgb(t::TEXT_DIM)).child(k))
                .child(div().flex_1().min_w_0().font_family(crate::ui::editor::FONT_FAMILY).text_size(px(12.5)).text_color(rgb(t::TEXT)).child(v))
        });
        let text = build_text(b);
        let url = bug_report_url(Some(b));
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(button("about-copy", if a.copied { "Copied" } else { "Copy build info" }, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                if let Some(a) = this.about.as_mut() {
                    a.copied = true;
                }
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                    this.update(cx, |this, cx| {
                        if let Some(a) = this.about.as_mut() {
                            a.copied = false;
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            })))
            .child(button("about-bug", "Report a bug", false).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url))));

        let check_label = if a.checking { "Checking…" } else { "Check for updates" };
        let mut updates = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(button("about-check", check_label, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.check_for_updates(cx))))
                    .when_some(a.auto_check, |d, on| {
                        d.child(crate::settings::checkbox("about-auto-check", "Check when Relay starts", on, true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_auto_check(!on, cx))))
                    }),
            )
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                "Asks GitHub's public releases list for a newer Relay. Nothing about you or your data is sent, and nothing is downloaded.",
            ));
        if let Some((said, page)) = &a.checked {
            let page = page.clone();
            updates = updates.child(
                div().flex().items_center().gap(px(10.)).child(div().text_color(rgb(t::TEXT)).child(said.clone())).when_some(page, |d, url| {
                    d.child(button("about-release", "Open the release page", true).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url))))
                }),
            );
        }

        let current = current_entry(b);
        let log = match &a.changelog {
            None => div().text_color(rgb(t::TEXT_DIM)).child("Loading…"),
            Some(list) if list.is_empty() => div().text_size(px(13.)).text_color(rgb(t::TEXT_DIM)).child("No changelog in this build."),
            Some(list) => div().flex().flex_col().rounded(px(10.)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::SURFACE)).children(list.iter().enumerate().map(|(i, e)| {
                let version = str_of(e, "version").to_string();
                let open = a.open.contains(&version);
                let v = version.clone();
                div()
                    .flex()
                    .flex_col()
                    .when(i > 0, |d| d.border_t_1().border_color(rgb(t::BORDER)))
                    .child(
                        div()
                            .id(SharedString::from(format!("release-{version}")))
                            .px(px(14.))
                            .py(px(10.))
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                            .child(div().text_color(rgb(t::TEXT_DIM)).child(if open { "▾" } else { "▸" }))
                            .child(div().font_family(crate::ui::editor::FONT_FAMILY).text_color(rgb(t::TEXT_STRONG)).child(version.clone()))
                            .when(version == current, |d| {
                                d.child(div().px(px(6.)).rounded(px(4.)).bg(rgb(t::NAV_ACTIVE)).text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child("This version"))
                            })
                            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(release_day(str_of(e, "date"))))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(a) = this.about.as_mut()
                                    && !a.open.remove(&v)
                                {
                                    a.open.insert(v.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .when(open, |d| d.child(div().px(px(14.)).pb(px(12.)).pl(px(34.)).child(changes(&e["changes"]))))
            })),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .pt(px(12.))
            .child(div().text_color(rgb(t::TEXT_DIM)).child("A desktop workbench for building in public."))
            .child(div().flex().flex_col().gap(px(8.)).p(px(16.)).rounded(px(10.)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::SURFACE)).children(rows))
            .child(actions)
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                "Report a bug opens a GitHub issue with the version, platform and build info above filled in. Nothing else from Relay is sent; describe the problem in your own words.",
            ))
            .child(div().pt(px(8.)).text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Updates"))
            .child(updates)
            .child(div().pt(px(8.)).text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Changelog"))
            .child(log)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dev() -> Value {
        json!({"version": "0.4.0", "display": "abc1234-dirty", "dev": true, "commit": "abc1234", "dirty": true, "commitDate": "", "go": "go1.27.4", "platform": "darwin/arm64"})
    }

    #[test]
    fn rows_describe_the_build() {
        let rows = build_rows(&dev());
        assert_eq!(rows[0], ("Version", "abc1234-dirty (dev build of 0.4.0)".to_string()));
        assert_eq!(rows[1].1, "Development");
        assert_eq!(rows[2].1, "abc1234 with uncommitted changes");
        assert_eq!(rows[3].1, "Unknown");
        assert!(rows[6].1.starts_with("Native (GPUI)"));
        let release = json!({"version": "0.4.0", "dev": false, "commit": "", "platform": "darwin/arm64"});
        assert_eq!(build_rows(&release)[0].1, "0.4.0");
        assert_eq!(build_rows(&release)[2].1, "Unknown");
        assert_eq!(current_entry(&release), "0.4.0");
        assert_eq!(current_entry(&dev()), "Unreleased");
    }

    #[test]
    fn the_bug_report_carries_only_build_info() {
        let url = bug_report_url(Some(&dev()));
        assert!(url.starts_with("https://github.com/shad0wcrawl3r/relay/issues/new?template=bug_report.yml&version="), "{url}");
        let parsed = url::Url::parse(&url).unwrap();
        let keys: Vec<String> = parsed.query_pairs().map(|(k, _)| k.into_owned()).collect();
        assert_eq!(keys, ["template", "version", "platform", "build"]);
        let build = parsed.query_pairs().find(|(k, _)| k == "build").unwrap().1.into_owned();
        assert!(build.starts_with("Relay\nVersion: abc1234-dirty"), "{build}");
        assert_eq!(bug_report_url(None), "https://github.com/shad0wcrawl3r/relay/issues/new?template=bug_report.yml");
    }

    #[test]
    fn release_days_read_as_dates() {
        assert_eq!(release_day("2026-11-14"), "Nov 14, 2026");
        assert_eq!(release_day(""), "");
        assert_eq!(release_day("soon"), "soon");
    }
}
