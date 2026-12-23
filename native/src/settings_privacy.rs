//! Settings → Privacy (Settings.tsx's "Security & privacy" tab and
//! views/settings/DataFlows.tsx): where each kind of data goes, how unlocking
//! confirms it's you, and which Plane projects and modules are locked.
//! Locking goes through PlaneService.SetLockable, served by the Plane plugin
//! or relay-core; taking a lock off asks the OS for the same confirmation as
//! unlocking. The list shows only what the snapshot already shows: a locked
//! project's modules appear once it's unlocked.

use gpui::{ClickEvent, Context, SharedString, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::plane::Project;
use crate::theme as t;

/// Where each kind of data goes, in plain words. Keep it in step with
/// frontend/src/views/settings/DataFlows.tsx and docs/threat-model.md.
pub const FLOWS: &[(&str, &str)] = &[
    ("Tokens and API keys", "Your system keychain only. Never in the config file, never shown again after you save them."),
    ("Posts, caches and backups", "On this machine, encrypted (AES-256-GCM) with a key kept in your keychain. A copied app folder can't be read elsewhere."),
    ("Plane", "Relay reads your boards and writes back only the changes you make. Its offline copy is encrypted and read-only until the first live sync."),
    ("Dev.to", "Articles you send arrive as drafts. Publishing and unpublishing happen only when you confirm."),
    ("Buffer", "Posts you write or schedule. A promotion needs a live article, and Relay adds its link itself."),
    ("Insights", "Read-only. Dev.to's numbers come from the article list Relay already syncs. Buffer's post metrics use your sign-in, or an optional personal key kept in the keychain and used for nothing else."),
    ("Calendar", "Native app on macOS only, once macOS asks you. Relay reads the events for the days the Timeline shows from your Mac's calendars, and changes only the events you add, edit or delete there. It keeps no copy, and event text is never logged."),
    ("Webhooks", "Native app, when you set them up. Only the events you pick: an article's title, description, tags, views and public link (never its body), or a failed Buffer post's channel and error. Hook URLs stay in the keychain, and they must be https unless they're on your own network."),
    ("Discord", "Native app, when you connect your own Discord app. It answers only the Discord users you list, privately: post titles, states and views, and Plane items from projects that can't be locked. It can start a draft but can't send or publish. Optionally it posts published articles' links to one channel."),
    ("Leak check", "Native app, when it's on. It runs on this machine with no network access, checks what's about to go to Dev.to or Buffer, and keeps nothing."),
    ("AI providers", "Only what you ask them to draft. Content from private projects only goes to a provider you marked private, or Ollama and LM Studio on their default ports."),
    ("Logs", "In memory, gone when Relay quits. They never contain article text, prompts, terminal output or private projects."),
    ("Plugins", "Native app only, and only what each plugin's permissions allow. Locked projects reach a plugin only with the locked-data permission, and only while you have them unlocked. In the native app the Plane plugin keeps its own encrypted copy of the board; Relay still decides what's locked. Plugins installed from Relay's index are checked against its signature and their file's hash before they're installed and before each launch; the index is fetched only when you open the Plugins settings, and nothing about you is sent."),
    ("Terminal", "Runs on this machine. Its connection only listens on 127.0.0.1 and needs a key made fresh at each launch."),
];

const REPO: &str = "https://github.com/shad0wcrawl3r/relay";

pub fn links() -> [(&'static str, String); 3] {
    [
        ("How Relay is secured", format!("{REPO}/blob/main/docs/threat-model.md")),
        ("Security policy", format!("{REPO}/blob/main/SECURITY.md")),
        ("Report a vulnerability", format!("{REPO}/security/advisories/new")),
    ]
}

/// PlaneService.UnlockMethod's reply, in words (as Settings.tsx).
pub fn unlock_text(method: Option<&Value>) -> String {
    let Some(m) = method else { return "…".into() };
    if !m.get("available").and_then(Value::as_bool).unwrap_or(false) {
        return "Not available".into();
    }
    if m.get("biometry").and_then(Value::as_str).unwrap_or("").is_empty() {
        return "Your login password".into();
    }
    let label = m.get("label").and_then(Value::as_str).unwrap_or("");
    format!("{}, or your login password", label.strip_prefix("Unlock with ").unwrap_or(label))
}

pub fn unlock_hint(method: Option<&Value>) -> &'static str {
    match method.and_then(|m| m.get("available")).and_then(Value::as_bool) {
        Some(false) => "Unlocking needs macOS for now; locked items stay hidden on this system.",
        _ => "Turning a lock off asks for the same confirmation.",
    }
}

pub fn project_key(identifier: &str) -> String {
    format!("project:{}", identifier.to_uppercase())
}

pub fn module_key(id: &str) -> String {
    format!("module:{id}")
}

/// The projects that can be locked: Plane's, never the Buffer planning board.
pub fn lockable_projects(projects: &[Project]) -> Vec<&Project> {
    projects.iter().filter(|p| p.source != "buffer").collect()
}

fn switch(id: SharedString, on: bool, busy: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(30.))
        .h(px(18.))
        .flex_none()
        .rounded(px(9.))
        .p(px(2.))
        .flex()
        .when(on, |d| d.justify_end().bg(rgb(0x3b82f6)))
        .when(!on, |d| d.bg(rgb(t::BORDER_STRONG)))
        .when(busy, |d| d.opacity(0.5))
        .when(!busy, |d| d.cursor_pointer())
        .child(div().size(px(14.)).rounded(px(7.)).bg(rgb(t::TEXT_STRONG)))
}

impl Relay {
    /// Asks how unlocking confirms it's you, for the Privacy section.
    pub(crate) fn load_unlock_method(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let call = core.call("PlaneService.UnlockMethod", vec![]);
        cx.spawn(async move |this, cx| {
            let method = call.await.ok();
            this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.unlock_method = method;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes key lockable or not. The new snapshot shows the result.
    fn set_lockable(&mut self, key: String, locked: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.settings.as_mut().filter(|s| s.lock_busy.is_none()) else { return };
        s.lock_busy = Some(key.clone());
        cx.notify();
        let call = core.call("PlaneService.SetLockable", vec![json!(key), json!(locked)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.lock_busy = None;
                }
                match res {
                    Ok(_) if locked => this.toast("Locked. It stays hidden until you unlock it.", false, false, cx),
                    Ok(_) => this.toast("No longer locked", false, false, cx),
                    // Never name the project: the error may be about a locked one.
                    Err(e) => this.toast(format!("Couldn't change the lock: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Where your data goes, and the links under it.
    pub(crate) fn data_flows(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let rows = FLOWS.iter().map(|(what, place)| {
            div()
                .flex()
                .gap(px(16.))
                .child(div().w(px(160.)).flex_none().text_color(rgb(t::TEXT_MUTED)).child(*what))
                .child(div().flex_1().min_w_0().text_color(rgb(t::TEXT)).child(*place))
        });
        let links = links().into_iter().enumerate().map(|(i, (label, url))| {
            div()
                .id(SharedString::from(format!("privacy-link-{i}")))
                .cursor_pointer()
                .text_color(rgb(0x93c5fd))
                .hover(|d| d.underline())
                .child(format!("↗ {label}"))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(12.))
            .child(div().flex().items_center().gap(px(8.)).child(div().text_color(rgb(0x46a758)).child("✓")).child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Where your data goes")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(t::BORDER))
                    .bg(rgb(t::SURFACE))
                    .text_size(px(13.))
                    .children(rows),
            )
            .child(div().flex().flex_wrap().gap(px(16.)).text_size(px(12.)).children(links))
            .into_any_element()
    }

    /// How unlocking works, and the projects and modules to lock.
    pub(crate) fn lock_rows(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(s) = &self.settings else { return div() };
        let busy = s.lock_busy.clone();
        let projects = lockable_projects(&self.plane.snapshot.projects);
        let mut list = div().flex().flex_col().gap(px(8.)).pt(px(4.));
        if projects.is_empty() {
            list = list.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Connect Plane to choose projects."));
        }
        for p in projects {
            let key = project_key(&p.identifier);
            let on = p.private;
            let is_busy = busy.is_some();
            let k = key.clone();
            let state = if !p.private { "" } else if p.locked { "· locked" } else { "· unlocked" };
            let mut entry = div().flex().flex_col().gap(px(6.)).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child(switch(SharedString::from(format!("lock-{key}")), on, is_busy).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_lockable(k.clone(), !on, cx);
                    })))
                    .child(div().text_color(rgb(t::TEXT)).child(p.name.clone()))
                    .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(p.identifier.clone()))
                    .when(busy.as_deref() == Some(key.as_str()), |d| d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("…")))
                    .when(!state.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(state))),
            );
            if !p.locked {
                for m in &p.modules {
                    let mkey = module_key(&m.id);
                    let mon = m.private;
                    let k = mkey.clone();
                    let mstate = if !m.private { "" } else if m.locked { "· locked" } else { "· unlocked" };
                    entry = entry.child(
                        div()
                            .ml(px(40.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .text_size(px(12.))
                            .child(switch(SharedString::from(format!("lock-{mkey}")), mon, is_busy).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set_lockable(k.clone(), !mon, cx);
                            })))
                            .child(div().text_color(rgb(t::TEXT_MUTED)).child(m.name.clone()))
                            .when(busy.as_deref() == Some(mkey.as_str()), |d| d.child(div().text_color(rgb(t::TEXT_DIM)).child("…")))
                            .when(!mstate.is_empty(), |d| d.child(div().text_color(rgb(t::TEXT_DIM)).child(mstate))),
                    );
                }
            }
            list = list.child(entry);
        }
        let method = s.unlock_method.as_ref();
        div()
            .flex()
            .flex_col()
            .pt(px(20.))
            .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Private projects"))
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                "Everything Relay stores on disk is encrypted with a key kept in your system keychain. Locked projects and modules stay hidden until you unlock them.",
            ))
            .child(Self::row("Unlock with", unlock_hint(method), div().text_color(rgb(t::TEXT)).child(unlock_text(method))))
            .child(Self::row("Locked", "Projects and their modules (sub-projects). A locked project's modules appear once it's unlocked.", list))
            .when_some(self.about.as_ref().and_then(|a| a.auto_check), |d, on| {
                d.child(Self::row(
                    "Updates",
                    "Asks GitHub's public releases list for a newer Relay when it starts. Nothing about you or your data is sent, and nothing is downloaded until you choose to.",
                    crate::settings::checkbox("privacy-auto-check", "Check for updates when Relay starts", on, true)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_auto_check(!on, cx))),
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlock_method_in_words() {
        assert_eq!(unlock_text(None), "…");
        assert_eq!(unlock_text(Some(&json!({"available": false}))), "Not available");
        assert_eq!(unlock_text(Some(&json!({"available": true, "biometry": ""}))), "Your login password");
        assert_eq!(
            unlock_text(Some(&json!({"available": true, "biometry": "touchid", "label": "Unlock with Touch ID"}))),
            "Touch ID, or your login password"
        );
        assert!(unlock_hint(Some(&json!({"available": false}))).starts_with("Unlocking needs macOS"));
        assert!(unlock_hint(None).starts_with("Turning a lock off"));
    }

    #[test]
    fn keys_match_relay_core() {
        assert_eq!(project_key("eng"), "project:ENG");
        assert_eq!(module_key("5f2c"), "module:5f2c");
    }

    #[test]
    fn the_buffer_board_is_never_lockable() {
        let projects = vec![
            Project { identifier: "ENG".into(), ..Default::default() },
            Project { identifier: "BUF".into(), source: "buffer".into(), ..Default::default() },
        ];
        let ids: Vec<&str> = lockable_projects(&projects).iter().map(|p| p.identifier.as_str()).collect();
        assert_eq!(ids, ["ENG"]);
    }

    #[test]
    fn flows_match_the_wails_list() {
        // Same entries, same order as DataFlows.tsx, so the two apps say the same.
        let tsx = include_str!("../../frontend/src/views/settings/DataFlows.tsx");
        let mut at = 0;
        for (what, place) in FLOWS {
            let i = tsx[at..].find(&format!("what: \"{what}\"")).unwrap_or_else(|| panic!("{what} missing or out of order"));
            at += i;
            assert!(tsx.contains(place), "{what}'s text differs from DataFlows.tsx");
        }
    }
}
