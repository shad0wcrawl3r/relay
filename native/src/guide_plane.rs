//! The setup guide's Plane step (Guide.tsx PlaneStep, PlaneAppGuide.tsx):
//! Relay connects as an OAuth app the user creates in their workspace. Five
//! parts: the workspace slug, creating the app, its scopes, its
//! credentials (SettingsService.SavePlaneApp: the ID in settings, the secret
//! in the keychain) and Connect (PlaneService.Connect, served by the Plane
//! plugin). Once connected it shows what the first sync is doing, from the
//! board the app already follows.

use gpui::{ClickEvent, ClipboardItem, Context, Entity, Subscription, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::plane::Snapshot;
use crate::posts_view::{button, str_of};
use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};

pub const PARTS: [&str; 5] = ["Workspace", "Create the app", "Scopes", "Credentials", "Connect"];
const READ_SCOPES: [&str; 10] = [
    "profile",
    "workspaces.members",
    "projects",
    "projects.states",
    "projects.labels",
    "projects.modules",
    "projects.cycles",
    "projects.work_items",
    "projects.work_items.comments",
    "projects.work_items.activities",
];
const WRITE_SCOPES: [&str; 2] = ["projects.work_items", "projects.work_items.comments"];

pub struct PlaneSetup {
    pub part: usize,
    /// SettingsService.Get's reply; None until it answers.
    pub settings: Option<Value>,
    pub workspace: Entity<TextInput>,
    pub client_id: Entity<TextInput>,
    pub secret: Entity<TextInput>,
    pub busy: bool,
    pub help_open: bool,
    _subs: Vec<Subscription>,
}

/// A pasted Plane address becomes its workspace slug: the first path part.
/// Anything else is kept as typed.
pub fn slug_from(input: &str, app_url: &str) -> String {
    let host = app_url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
    let t = input.trim();
    let rest = t.trim_start_matches("https://").trim_start_matches("http://");
    let prefix = format!("{}/", host.to_lowercase());
    if host.is_empty() || !rest.to_lowercase().starts_with(&prefix) {
        return input.to_string();
    }
    rest[prefix.len()..].split(['/', '?', '#']).next().unwrap_or("").to_string()
}

/// The workspace's Integrations page, where apps are built.
pub fn integrations_url(app_url: &str, workspace: &str) -> String {
    let w = workspace.trim();
    if w.is_empty() { String::new() } else { format!("{}/{w}/settings/integrations/", app_url.trim_end_matches('/')) }
}

#[derive(Debug, PartialEq)]
pub enum SyncState {
    Fetching,
    Failed,
    Cached,
    Fetched,
}

/// What the first sync is doing, and the counts so far.
pub fn sync_summary(s: &Snapshot, syncing: bool) -> (SyncState, String, usize) {
    let plane: Vec<_> = s.projects.iter().filter(|p| p.source != "buffer").collect();
    let open: Vec<_> = plane.iter().filter(|p| !p.locked).collect();
    let items: usize = open.iter().map(|p| p.items.len()).sum();
    let count = format!(
        "{} {} and {items} work {}",
        open.len(),
        if open.len() == 1 { "project" } else { "projects" },
        if items == 1 { "item" } else { "items" }
    );
    let state = if syncing || s.syncing {
        SyncState::Fetching
    } else if !s.error.is_empty() {
        SyncState::Failed
    } else if s.cached {
        SyncState::Cached
    } else {
        SyncState::Fetched
    };
    (state, count, plane.len() - open.len())
}

impl Relay {
    pub(crate) fn new_plane_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> PlaneSetup {
        let workspace = cx.new(|cx| TextInput::new("my-workspace", cx));
        let client_id = cx.new(|cx| TextInput::new("Client ID", cx));
        let secret = cx.new(|cx| TextInput::new("Client secret", cx).masked());
        let mut subs = vec![cx.subscribe_in(&workspace, window, |this, input, ev: &InputEvent, _, cx| {
            if let InputEvent::Changed = ev {
                // A pasted address keeps just the slug.
                let app_url = this.guide.as_ref().and_then(|g| g.plane.settings.as_ref()).map(|s| str_of(s, "planeAppUrl").to_string()).unwrap_or_default();
                let typed = input.read(cx).text().to_string();
                let slug = slug_from(&typed, &app_url);
                if slug != typed {
                    input.update(cx, |i, cx| i.set_text(slug, cx));
                }
                cx.notify();
            }
        })];
        for i in [&client_id, &secret] {
            subs.push(cx.subscribe_in(i, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Changed = ev {
                    cx.notify()
                }
            }));
        }
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("SettingsService.Get", vec![]);
            cx.spawn(async move |this, cx| {
                let Ok(s) = call.await else { return };
                this.update(cx, |this, cx| this.plane_setup_loaded(s, true, cx)).ok();
            })
            .detach();
        }
        PlaneSetup { part: 0, settings: None, workspace, client_id, secret, busy: false, help_open: false, _subs: subs }
    }

    fn plane_setup_loaded(&mut self, s: Value, first: bool, cx: &mut Context<Self>) {
        let Some(p) = self.guide.as_mut().map(|g| &mut g.plane) else { return };
        if first {
            let ws = [str_of(&s, "connectedSlug"), str_of(&s, "planeWorkspace")].into_iter().find(|w| !w.is_empty()).unwrap_or("").to_string();
            p.workspace.update(cx, |i, cx| i.set_text(ws, cx));
            let id = str_of(&s, "planeClientId").to_string();
            // Credentials already saved: straight to Connect.
            if !id.is_empty() && s["planeSecretSet"] == true {
                p.part = 4;
            }
            p.client_id.update(cx, |i, cx| i.set_text(id, cx));
        }
        p.settings = Some(s);
        cx.notify();
    }

    fn plane_part(&mut self, part: usize, cx: &mut Context<Self>) {
        if let Some(g) = self.guide.as_mut() {
            g.plane.part = part.min(PARTS.len() - 1);
            g.error = None;
        }
        cx.notify();
    }

    fn plane_save_app(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(g) = self.guide.as_mut() else { return };
        let p = &mut g.plane;
        let (id, secret, ws) = (
            p.client_id.read(cx).text().trim().to_string(),
            p.secret.read(cx).text().trim().to_string(),
            p.workspace.read(cx).text().trim().to_string(),
        );
        let secret_set = p.settings.as_ref().is_some_and(|s| s["planeSecretSet"] == true);
        if p.busy || id.is_empty() || (secret.is_empty() && !secret_set) {
            return;
        }
        p.busy = true;
        g.error = None;
        cx.notify();
        let call = core.call("SettingsService.SavePlaneApp", vec![json!(id), json!(secret), json!(ws)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                g.plane.busy = false;
                match res {
                    Ok(s) => {
                        g.plane.secret.update(cx, |i, cx| i.set_text("", cx));
                        g.plane.part = 4;
                        this.plane_setup_loaded(s, false, cx);
                    }
                    Err(e) => g.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn plane_connect(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(g) = self.guide.as_mut().filter(|g| !g.plane.busy) else { return };
        g.plane.busy = true;
        g.error = None;
        cx.notify();
        let call = core.call("PlaneService.Connect", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                g.plane.busy = false;
                match res {
                    // The board's snapshot ticks the step off.
                    Ok(_) => g.known.plane = Some(true),
                    Err(e) => g.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn plane_step_body(&self, p: &PlaneSetup, cx: &mut Context<Self>) -> gpui::Div {
        let lead = "Optional. Relay connects as an OAuth app you create in your Plane workspace; about two minutes.";
        let title = |s: &str| div().text_size(px(17.)).text_color(rgb(t::TEXT_STRONG)).child(s.to_string());
        let mut out = div().flex().flex_col().gap(px(12.)).child(title("Connect Plane"));
        if self.guide.as_ref().is_some_and(|g| g.known.plane == Some(true)) {
            return out.child(self.plane_sync_status(cx));
        }
        out = out.child(div().text_color(rgb(t::TEXT_MUTED)).child(lead));
        let Some(s) = &p.settings else {
            return out.child(div().text_color(rgb(t::TEXT_DIM)).child("Loading…"));
        };
        let app_url = str_of(s, "planeAppUrl").to_string();
        let redirect = str_of(s, "redirectUri").to_string();
        let ws = p.workspace.read(cx).text().trim().to_string();
        let integrations = integrations_url(&app_url, &ws);
        let muted = |s: String| div().text_color(rgb(t::TEXT_MUTED)).child(s);
        let dim = |s: String| div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(s);
        let field = |input: &Entity<TextInput>| {
            div().px(px(10.)).py(px(7.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER_STRONG)).bg(rgb(t::BG)).child(input.clone())
        };
        let copy = |id: &'static str, value: String, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(t::R_BUTTON))
                .bg(rgb(t::BG))
                .cursor_pointer()
                .child(div().flex_1().min_w_0().font_family(crate::ui::editor::FONT_FAMILY).text_size(px(11.)).text_color(rgb(t::TEXT)).child(value.clone()))
                .child(div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child("Copy"))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                    this.toast("Copied", false, false, cx);
                }))
        };
        let host = app_url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_string();
        let body = match p.part {
            0 => {
                let open_url = integrations.clone();
                let mut b = div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(muted(format!("Your workspace slug is the part after {host}/ in Plane's address bar.")))
                    .child(field(&p.workspace))
                    .child(
                        div()
                            .id("guide-plane-help")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(rgb(0x93c5fd))
                            .child("Don't know your workspace slug?")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let Some(g) = this.guide.as_mut() {
                                    g.plane.help_open = !g.plane.help_open;
                                }
                                cx.notify();
                            })),
                    );
                if p.help_open {
                    let home = app_url.clone();
                    b = b.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .p(px(10.))
                            .rounded(px(t::R_BUTTON))
                            .border_1()
                            .border_color(rgb(t::BORDER))
                            .child(dim("1. Open Plane and sign in. It opens on your workspace.".into()))
                            .child(div().child(button("guide-plane-home", format!("Open {host}"), false).on_click(move |_, _, cx| cx.open_url(&home))))
                            .child(dim(format!("2. The slug is the first part after {host}/, e.g. {host}/acme-team/projects/ → acme-team.")))
                            .child(dim("3. Type it above, or paste the whole address and Relay keeps just the slug. It isn't always the display name: \"Acme Team\" may be acme-team.".into())),
                    );
                }
                b.child(
                    div().child(button("guide-plane-integrations", "Open Integrations in Plane", !open_url.is_empty()).on_click(move |_, _, cx| {
                        if !open_url.is_empty() {
                            cx.open_url(&open_url)
                        }
                    })),
                )
                .child(dim("Then click Build your own.".into()))
            }
            1 => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(muted("App Name: anything, e.g. Relay.".into()))
                .child(muted("Setup URL: Relay doesn't use it. If the form requires one, use the redirect URI.".into()))
                .child(copy("guide-plane-setup-url", redirect.clone(), cx))
                .child(muted("Redirect URI: must match exactly (127.0.0.1, not localhost; no trailing slash).".into()))
                .child(copy("guide-plane-redirect", redirect.clone(), cx))
                .child(muted("Webhook URL: leave empty. Relay polls Plane instead of receiving webhooks.".into()))
                .child(muted("Leave Enable App Mentions off.".into())),
            2 => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(muted("Under Scopes & Permissions, tick these:".into()))
                .child(dim(format!("Read: {}", READ_SCOPES.join(", "))))
                .child(dim(format!("Write: {}", WRITE_SCOPES.join(", ")))),
            3 => {
                let secret_set = s["planeSecretSet"] == true;
                let can = !p.busy && !p.client_id.read(cx).text().trim().is_empty() && (secret_set || !p.secret.read(cx).text().trim().is_empty());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(muted("Save the app in Plane. It shows the Client ID and Client Secret; the secret only once.".into()))
                    .child(dim("Client ID".into()))
                    .child(field(&p.client_id))
                    .child(dim(if secret_set { "Client secret (saved; paste to replace)".into() } else { "Client secret".to_string() }))
                    .child(field(&p.secret))
                    .child(div().child(button("guide-plane-save", if p.busy { "Saving…" } else { "Save" }, can).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.plane_save_app(cx)))))
                    .child(dim("The secret goes to your system keychain.".into()))
            }
            _ => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(muted("Plane opens in your browser. Approve Relay there, then come back.".into()))
                .child(div().child(
                    button("guide-plane-connect", if p.busy { "Waiting for Plane…" } else { "Connect Plane" }, !p.busy && !str_of(s, "planeClientId").is_empty())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.plane_connect(cx))),
                ))
                .child(dim("If Plane answers unauthorized_client, uninstall the app from the workspace, regenerate the secret and try again.".into())),
        };
        let part = p.part;
        out.child(
            div()
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(rgb(t::TEXT_DIM))
                .child(div().flex_1().child(format!("{} of {} · {}", part + 1, PARTS.len(), PARTS[part])))
                .when(part > 0, |d| {
                    d.child(
                        div()
                            .id("guide-plane-prev")
                            .cursor_pointer()
                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                            .child("Previous")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.plane_part(part - 1, cx))),
                    )
                })
                .when(part < 3, |d| {
                    d.child(
                        div()
                            .id("guide-plane-next")
                            .ml(px(12.))
                            .cursor_pointer()
                            .text_color(rgb(0x93c5fd))
                            .child("Next")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.plane_part(part + 1, cx))),
                    )
                }),
        )
        .child(div().p(px(14.)).rounded(px(t::R_CARD)).border_1().border_color(rgb(t::BORDER)).child(body))
    }

    /// What the first sync is doing, from the board the app follows.
    fn plane_sync_status(&self, cx: &mut Context<Self>) -> gpui::Div {
        let snap = &self.plane.snapshot;
        let (state, count, locked) = sync_summary(snap, self.plane.syncing);
        let workspace = self.guide.as_ref().and_then(|g| g.plane.settings.as_ref()).map(|s| str_of(s, "connectedSlug").to_string()).unwrap_or_default();
        let dim = |s: String| div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(s);
        let mut d = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(super_status(if workspace.is_empty() { "Connected".into() } else { format!("Connected to {workspace}") }));
        d = match state {
            SyncState::Fetching => d.child(dim(format!(
                "Fetching your projects, states, labels and work items from Plane ({count} so far). The first sync can take a minute on a big workspace; you can continue while it runs."
            ))),
            SyncState::Failed => d
                .child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(format!("The last fetch from Plane failed: {}", snap.error)))
                .child(dim("Relay keeps retrying in the background. You can continue and come back to it later.".into()))
                .child(div().child(button("guide-plane-retry", if self.plane.syncing { "Trying…" } else { "Try again now" }, false).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.sync_now(cx)),
                ))),
            SyncState::Cached => d.child(dim(format!("Showing what Relay saved last time ({count}) while it refreshes from Plane. Changes wait until the refresh finishes."))),
            SyncState::Fetched => {
                let ago = crate::plane::synced_ago(&snap.synced_at, jiff::Timestamp::now());
                d.child(dim(if ago.is_empty() { format!("Fetched {count}.") } else { format!("Fetched {count}, {ago}.") }))
            }
        };
        if state == SyncState::Fetched && snap.projects.iter().all(|p| p.source == "buffer") {
            d = d.child(dim("No projects came back. Check that you're a member of a project in this workspace, then sync again.".into()));
        }
        if locked > 0 {
            d = d.child(dim(format!(
                "{locked} private {} hidden until you unlock {}.",
                if locked == 1 { "project stays" } else { "projects stay" },
                if locked == 1 { "it" } else { "them" }
            )));
        }
        d.child(dim("Your boards are in the sidebar. Relay syncs with Plane in the background while it runs, and changes you make on a board are written back to Plane.".into()))
    }
}

fn super_status(text: String) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().size(px(8.)).rounded_full().bg(rgb(t::OK)))
        .child(div().text_color(rgb(t::TEXT)).child(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plane::{Item, Project};

    #[test]
    fn a_pasted_address_keeps_the_slug() {
        let app = "https://app.plane.so";
        assert_eq!(slug_from("https://app.plane.so/acme-team/projects/x", app), "acme-team");
        assert_eq!(slug_from("app.plane.so/acme?x=1", app), "acme");
        assert_eq!(slug_from("acme-te", app), "acme-te", "typing is left alone");
        assert_eq!(slug_from("https://other.host/acme", app), "https://other.host/acme");
        assert_eq!(integrations_url("https://app.plane.so/", " acme "), "https://app.plane.so/acme/settings/integrations/");
        assert_eq!(integrations_url(app, ""), "");
    }

    #[test]
    fn first_sync_summary() {
        let p = |locked: bool, items: usize, source: &str| Project {
            locked,
            source: source.into(),
            items: (0..items).map(|_| Item::default()).collect(),
            ..Default::default()
        };
        let mut s = Snapshot { projects: vec![p(false, 2, ""), p(true, 0, ""), p(false, 5, "buffer")], ..Default::default() };
        assert_eq!(sync_summary(&s, false), (SyncState::Fetched, "1 project and 2 work items".into(), 1));
        assert_eq!(sync_summary(&s, true).0, SyncState::Fetching);
        s.error = "401".into();
        assert_eq!(sync_summary(&s, false).0, SyncState::Failed);
        s.error.clear();
        s.cached = true;
        assert_eq!(sync_summary(&s, false).0, SyncState::Cached);
    }
}
