//! The setup guide (frontend/src/views/guide/Guide.tsx), drawn over the
//! main window: each step checks the real state (is a key saved, a shell
//! picked), so it resumes at the first step that isn't set up. It opens at
//! launch until it's finished or skipped (`[onboarding] DONE`, shared with
//! the Wails app, through GuideService) and from ⌘K. Closing it (Escape)
//! doesn't finish it. Keys go through relay-core to the keychain and are
//! never shown again.

use gpui::{ClickEvent, Context, Entity, SharedString, Subscription, Window, div, prelude::*, px, rgb, rgba};
use serde_json::{Value, json};

use crate::ai_form::AiAt;
use crate::buffer_app::AppAt;
use crate::posts_view::{button, str_of};
use crate::theme as t;
use crate::ui::input::{InputEvent, TextInput};
use crate::{Relay, Route};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Welcome,
    Buffer,
    Ai,
    Devto,
    Plane,
    Terminal,
    Done,
}

/// The steps, in order.
pub const STEPS: [(Step, &str); 7] = [
    (Step::Welcome, "Welcome"),
    (Step::Buffer, "Buffer"),
    (Step::Ai, "AI"),
    (Step::Devto, "Dev.to"),
    (Step::Plane, "Plane"),
    (Step::Terminal, "Terminal"),
    (Step::Done, "Done"),
];

pub(crate) const DEVTO_KEYS: &str = "https://dev.to/settings/extensions";

/// What's set up; None while it's being asked.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Known {
    pub buffer: Option<bool>,
    /// A provider and model are saved (AIService.Status ready).
    pub ai: Option<bool>,
    pub devto: Option<bool>,
    pub plane: Option<bool>,
    /// The saved shell; "" when none is picked.
    pub shell: Option<String>,
}

impl Known {
    pub fn done(&self, s: Step) -> bool {
        match s {
            Step::Buffer => self.buffer == Some(true),
            Step::Ai => self.ai == Some(true),
            Step::Devto => self.devto == Some(true),
            Step::Plane => self.plane == Some(true),
            Step::Terminal => self.shell.as_deref().is_some_and(|s| !s.is_empty()),
            Step::Welcome | Step::Done => false,
        }
    }

    fn all_known(&self) -> bool {
        self.buffer.is_some() && self.ai.is_some() && self.devto.is_some() && self.plane.is_some() && self.shell.is_some()
    }
}

/// Where the guide opens: Welcome when nothing is set up, else the first
/// step that isn't, else Done.
pub fn resume_at(k: &Known) -> usize {
    let services = [Step::Buffer, Step::Ai, Step::Devto, Step::Plane];
    if !services.iter().any(|s| k.done(*s)) {
        return 0;
    }
    STEPS.iter().enumerate().skip(1).find(|(_, (s, _))| *s != Step::Done && !k.done(*s)).map_or(STEPS.len() - 1, |(i, _)| i)
}

pub struct Guide {
    /// None until every state is known.
    pub step: Option<usize>,
    pub known: Known,
    pub error: Option<String>,
    pub devto_key: Entity<TextInput>,
    pub busy: bool,
    /// TerminalService.Shells' list.
    pub shells: Vec<Value>,
    /// The Buffer account's name, once connected.
    pub buffer_account: String,
    /// A Buffer sign-in is waiting in the browser; its link, once sent.
    pub buffer_connecting: bool,
    pub buffer_link: String,
    pub buffer_app: Option<crate::buffer_app::BufferAppForm>,
    pub plane: crate::guide_plane::PlaneSetup,
    /// The AI step's provider form.
    pub ai: Option<crate::ai_form::AiForm>,
    _subs: Vec<Subscription>,
}

fn section(title: &str, lead: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(div().text_size(px(17.)).text_color(rgb(t::TEXT_STRONG)).child(title.to_string()))
        .child(div().text_color(rgb(t::TEXT_MUTED)).child(lead.to_string()))
}

fn status(ok: bool, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().size(px(8.)).rounded_full().bg(rgb(if ok { t::OK } else { t::BORDER_STRONG })))
        .child(div().text_color(rgb(t::TEXT)).child(text.into()))
}

impl Relay {
    /// Opens the guide if it was never finished (at launch).
    pub(crate) fn guide_at_launch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let status = core.call("GuideService.Status", vec![]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(st) = status.await else { return };
            if st["done"] == true {
                return;
            }
            cx.update_window(handle, |_, window, cx| this.update(cx, |this, cx| this.open_guide(window, cx))).ok();
        })
        .detach();
    }

    pub(crate) fn open_guide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.guide.is_some() {
            return;
        }
        let Some(core) = self.plane.core.clone() else {
            self.toast("The setup guide needs relay-core.", true, false, cx);
            return;
        };
        let devto_key = cx.new(|cx| TextInput::new("Paste your Dev.to API key", cx).masked());
        let subs = vec![cx.subscribe_in(&devto_key, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.guide_save_devto(cx),
            InputEvent::Cancel => this.close_guide(window, cx),
            InputEvent::Changed => cx.notify(),
            _ => {}
        })];
        self.palette = None;
        let plane = self.new_plane_setup(window, cx);
        self.guide = Some(Guide {
            step: None,
            known: Known { plane: Some(self.plane.snapshot.connected), ..Default::default() },
            error: None,
            devto_key,
            busy: false,
            shells: vec![],
            buffer_account: String::new(),
            buffer_connecting: false,
            buffer_link: String::new(),
            buffer_app: None,
            plane,
            ai: None,
            _subs: subs,
        });
        let form = self.new_buffer_app_form(AppAt::Guide, window, cx);
        let ai = self.new_ai_form(AiAt::Guide, window, cx);
        if let Some(g) = self.guide.as_mut() {
            g.buffer_app = Some(form);
            g.ai = Some(ai);
        }
        self.focus.focus(window, cx);
        cx.notify();
        self.guide_buffer_status(cx);

        let settings = core.call("SettingsService.Get", vec![]);
        let shells = core.call("TerminalService.Shells", vec![]);
        cx.spawn(async move |this, cx| {
            let (s, sh) = (settings.await, shells.await);
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                g.known.devto = Some(s.is_ok_and(|s| s["devtoKeySet"] == true));
                match sh {
                    Ok(c) => {
                        g.known.shell = Some(str_of(&c, "chosen").to_string());
                        g.shells = c["shells"].as_array().cloned().unwrap_or_default();
                    }
                    Err(_) => g.known.shell = Some(String::new()),
                }
                if g.step.is_none() && g.known.all_known() {
                    g.step = Some(resume_at(&g.known));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Hides the guide; it opens again at the next launch until finished.
    pub(crate) fn close_guide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.guide_buffer_cancel(cx);
        self.guide = None;
        let route = self.route.clone();
        self.go(route, window, cx);
    }

    /// Marks the guide done (finished or skipped), then shows `then`.
    fn finish_guide(&mut self, then: Option<Route>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("GuideService.Finish", vec![]);
            cx.spawn(async move |this, cx| {
                if let Err(e) = call.await {
                    this.update(cx, |this, cx| this.toast(format!("Couldn't save that setup is done: {e:#}"), true, false, cx)).ok();
                }
            })
            .detach();
        }
        self.guide_buffer_cancel(cx);
        self.guide = None;
        let route = then.unwrap_or_else(|| self.route.clone());
        self.go(route, window, cx);
    }

    fn guide_go(&mut self, to: usize, cx: &mut Context<Self>) {
        if let Some(g) = self.guide.as_mut() {
            g.error = None;
            g.step = Some(to.min(STEPS.len() - 1));
        }
        cx.notify();
    }

    /// The AI step's state, from the provider form's Status.
    pub(crate) fn guide_ai_known(&mut self, ready: bool, cx: &mut Context<Self>) {
        let Some(g) = self.guide.as_mut() else { return };
        g.known.ai = Some(ready);
        if g.step.is_none() && g.known.all_known() {
            g.step = Some(resume_at(&g.known));
        }
        cx.notify();
    }

    /// Asks the Buffer plugin whether it's signed in, and as whom.
    pub(crate) fn guide_buffer_status(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone().filter(|_| self.guide.is_some()) else { return };
        let call = core.call("BufferService.Status", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                let st = res.unwrap_or_default();
                g.known.buffer = Some(st["connected"] == true);
                g.buffer_account = str_of(&st, "account").to_string();
                if g.step.is_none() && g.known.all_known() {
                    g.step = Some(resume_at(&g.known));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Signs in to Buffer in the browser; the step ticks itself off.
    fn guide_buffer_connect(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(g) = self.guide.as_mut().filter(|g| !g.buffer_connecting) else { return };
        g.buffer_connecting = true;
        g.buffer_link.clear();
        g.error = None;
        cx.notify();
        let call = core.call("BufferService.Connect", vec![]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                g.buffer_connecting = false;
                g.buffer_link.clear();
                match res {
                    Ok(st) => {
                        g.known.buffer = Some(st["connected"] == true);
                        g.buffer_account = str_of(&st, "account").to_string();
                    }
                    Err(e) => {
                        let e = format!("{e:#}");
                        if !e.contains("cancel") {
                            g.error = Some(e);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Ends a sign-in still waiting in the browser.
    fn guide_buffer_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.guide.as_mut().filter(|g| g.buffer_connecting) else { return };
        g.buffer_connecting = false;
        g.buffer_link.clear();
        if let Some(core) = self.plane.core.clone() {
            let call = core.call("BufferService.CancelConnect", vec![]);
            cx.spawn(async move |_, _| {
                let _ = call.await;
            })
            .detach();
        }
        cx.notify();
    }

    /// The Buffer plugin's sign-in link, to copy into another browser.
    pub(crate) fn guide_buffer_link(&mut self, link: &str, cx: &mut Context<Self>) {
        if let Some(g) = self.guide.as_mut().filter(|g| g.buffer_connecting) {
            g.buffer_link = link.to_string();
            cx.notify();
        }
    }

    fn guide_save_devto(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(g) = self.guide.as_mut() else { return };
        let key = g.devto_key.read(cx).text().trim().to_string();
        if key.is_empty() || g.busy {
            return;
        }
        g.busy = true;
        g.error = None;
        cx.notify();
        let call = core.call("SettingsService.SaveDevtoKey", vec![json!(key)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                g.busy = false;
                match res {
                    Ok(s) if s["devtoKeySet"] == true => {
                        g.known.devto = Some(true);
                        g.devto_key.update(cx, |i, cx| i.set_text("", cx));
                    }
                    Ok(_) => g.error = Some("Dev.to didn't take that key.".into()),
                    Err(e) => g.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Saves a shell; "" saves the system's default by its path, so the
    /// step counts as done.
    fn guide_pick_shell(&mut self, path: String, advance: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(g) = self.guide.as_mut().filter(|g| !g.busy) else { return };
        let path = if path.is_empty() {
            g.shells.iter().find(|s| s["default"] == true).map(|s| str_of(s, "path").to_string()).unwrap_or_default()
        } else {
            path
        };
        g.busy = true;
        g.error = None;
        cx.notify();
        let call = core.call("TerminalService.SetShell", vec![json!(path)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(g) = this.guide.as_mut() else { return };
                g.busy = false;
                match res {
                    Ok(c) => {
                        g.known.shell = Some(str_of(&c, "chosen").to_string());
                        if advance && let Some(s) = g.step {
                            g.step = Some((s + 1).min(STEPS.len() - 1));
                        }
                    }
                    Err(e) => g.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn guide_body(&self, g: &Guide, step: Step, cx: &mut Context<Self>) -> gpui::Div {
        match step {
            Step::Welcome => section(
                "Welcome to Relay",
                "Write on Dev.to, promote on LinkedIn through Buffer, and keep your Plane board beside it. This guide sets each one up. Every step is optional.",
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .text_color(rgb(t::TEXT_MUTED))
                    .child("• Buffer: write and schedule posts for any of your channels, or promote your articles on LinkedIn.")
                    .child("• AI: draft those posts from the article (optional, local models work).")
                    .child("• Dev.to: send drafts and publish from Relay.")
                    .child("• Plane: your boards and work items (optional).")
                    .child("• Terminal: the shell Relay's terminal runs."),
            )
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                "Close it any time with Escape; it picks up where you left off.",
            ))
            .child(self.guide_import_note(cx)),
            Step::Buffer => {
                let mut s = section("Connect Buffer", "Relay sends LinkedIn posts through your Buffer account. Nothing is posted until you review it.");
                if g.known.done(Step::Buffer) {
                    let who = if g.buffer_account.is_empty() { String::new() } else { format!(" as {}", g.buffer_account) };
                    s = s.child(status(true, format!("Connected{who}")));
                    if let Some(card) = g.buffer_app.as_ref().and_then(|f| self.buffer_app_card(f, AppAt::Guide, "Buffer app", cx)) {
                        s = s.child(card);
                    }
                    return s;
                }
                s = s
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .text_color(rgb(t::TEXT_MUTED))
                            .child("1. Click Connect. Buffer opens in your default browser.")
                            .child("2. Sign in and approve Relay.")
                            .child("3. Come back here; this step ticks itself off."),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                button("guide-buffer-connect", if g.buffer_connecting { "Waiting for Buffer…" } else { "Connect Buffer" }, !g.buffer_connecting)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.guide_buffer_connect(cx))),
                            )
                            .when(g.buffer_connecting, |d| {
                                d.child(button("guide-buffer-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.guide_buffer_cancel(cx))))
                            }),
                    );
                if g.buffer_connecting {
                    let link = g.buffer_link.clone();
                    s = s.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(rgb(t::TEXT_DIM))
                            .child("Wrong browser or profile? Copy the sign-in link and open it where you're signed in to Buffer.")
                            .when(!link.is_empty(), |d| {
                                d.child(
                                    div()
                                        .id("guide-buffer-copy")
                                        .cursor_pointer()
                                        .text_color(rgb(0x93c5fd))
                                        .child("Copy sign-in link")
                                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.clone()));
                                            this.toast("Sign-in link copied", false, false, cx);
                                        })),
                                )
                            }),
                    );
                } else {
                    s = s.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(
                        "Relay signs in with its own Buffer app. If Buffer says it's rate limited, or you'd rather use yours, set up your own app first, then Connect.",
                    ));
                    if let Some(card) = g.buffer_app.as_ref().and_then(|f| self.buffer_app_card(f, AppAt::Guide, "Use your own Buffer app (optional)", cx)) {
                        s = s.child(card);
                    }
                }
                s
            }
            Step::Ai => {
                let s = section("Pick a model provider", "Relay can summarise a post into a LinkedIn draft. It only sends an article when you ask it to.");
                match g.ai.as_ref() {
                    Some(f) => s.child(self.ai_form_view(f, AiAt::Guide, cx)),
                    None => s,
                }
            }
            Step::Plane => self.plane_step_body(&g.plane, cx),
            Step::Devto => {
                let saved = g.known.done(Step::Devto);
                let mut s = section(
                    "Add your Dev.to key",
                    "Relay sends posts to Dev.to as unpublished drafts. The key is kept in your system keychain.",
                );
                if saved {
                    s = s.child(status(true, "Key saved"));
                }
                s.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_color(rgb(t::TEXT_MUTED))
                        .child(
                            div()
                                .id("guide-devto-link")
                                .cursor_pointer()
                                .text_color(rgb(0x93c5fd))
                                .child("1. Open Dev.to → Settings → Extensions.")
                                .on_click(|_, _, cx| cx.open_url(DEVTO_KEYS)),
                        )
                        .child("2. Under DEV Community API Keys, give it a name (e.g. Relay) and click Generate API Key.")
                        .child("3. Paste the key here. Relay checks it with Dev.to, then saves it."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(t::R_BUTTON))
                                .border_1()
                                .border_color(rgb(t::BORDER_STRONG))
                                .bg(rgb(t::BG))
                                .child(g.devto_key.clone()),
                        )
                        .child(
                            button("guide-devto-save", if g.busy { "Checking…" } else if saved { "Replace" } else { "Save" }, !saved)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.guide_save_devto(cx))),
                        ),
                )
            }
            Step::Terminal => {
                let chosen = g.known.shell.clone().unwrap_or_default();
                let mut list = div().flex().flex_col().gap(px(4.));
                for (i, sh) in g.shells.iter().enumerate() {
                    let path = str_of(sh, "path").to_string();
                    let on = !chosen.is_empty() && chosen == path;
                    let label = if sh["default"] == true { format!("{} (default)", str_of(sh, "name")) } else { str_of(sh, "name").to_string() };
                    list = list.child(
                        div()
                            .id(("guide-shell", i))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(t::R_BUTTON))
                            .border_1()
                            .border_color(rgb(if on { t::TEXT_MUTED } else { t::BORDER }))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                            .child(div().size(px(8.)).rounded_full().bg(rgb(if on { t::OK } else { t::BORDER_STRONG })))
                            .child(div().text_color(rgb(t::TEXT)).child(label))
                            .child(div().ml_auto().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(path.clone()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.guide_pick_shell(path.clone(), false, cx))),
                    );
                }
                section(
                    "Pick a shell",
                    "Relay's terminal runs this for new sessions. These are the shells on this computer; change it any time in Settings → Terminal.",
                )
                .child(list)
                .when(chosen.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Click one to use it, the default included.")))
            }
            Step::Done => {
                let rows = STEPS.iter().filter(|(s, _)| !matches!(s, Step::Welcome | Step::Done));
                section("You're set", "Anything you skipped is in Settings, and ⌘K → Set up Relay brings this guide back.").child(
                    div().flex().flex_col().gap(px(6.)).children(rows.map(|(s, label)| {
                        let ok = g.known.done(*s);
                        status(ok, format!("{label} · {}", if ok { "set up" } else { "skipped" }))
                    })),
                )
            }
        }
    }

    pub(crate) fn guide_view(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let g = self.guide.as_ref()?;
        let at = g.step.unwrap_or(0);
        let step = STEPS[at].0;
        let done_here = g.known.done(step);
        let nav = div().w(px(150.)).flex_none().flex().flex_col().gap(px(2.)).p(px(12.)).border_r_1().border_color(rgb(t::BORDER)).children(
            STEPS.iter().enumerate().map(|(i, (s, label))| {
                let active = i == at && g.step.is_some();
                let ok = g.known.done(*s);
                div()
                    .id(("guide-step", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(t::R_BUTTON))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(t::NAV_ACTIVE)).text_color(rgb(t::TEXT_STRONG)))
                    .when(!active, |d| d.text_color(rgb(t::TEXT_MUTED)).hover(|d| d.bg(rgb(t::NAV_HOVER))))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(if ok { t::OK } else { t::BORDER_STRONG })))
                    .child(label.to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.guide_go(i, cx)))
            }),
        );
        let body = match g.step {
            None => div().text_color(rgb(t::TEXT_DIM)).child("Checking what's set up…"),
            Some(_) => self.guide_body(g, step, cx),
        };
        let mut footer = div().flex().items_center().gap(px(8.)).px(px(20.)).py(px(12.)).border_t_1().border_color(rgb(t::BORDER));
        if step == Step::Done {
            footer = footer
                .child(button("guide-back", "Back", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.guide_go(at.saturating_sub(1), cx))))
                .child(div().flex_1())
                .child(button("guide-write", "Write a post", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.finish_guide(Some(Route::Posts), window, cx)
                })));
        } else {
            footer = if at > 0 {
                footer.child(button("guide-back", "Back", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.guide_go(at - 1, cx))))
            } else {
                footer.child(
                    div()
                        .id("guide-skip-all")
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(rgb(t::TEXT_DIM))
                        .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                        .child("Skip setup")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.finish_guide(None, window, cx))),
                )
            };
            footer = footer.child(div().flex_1());
            if at > 0 && !done_here && step == Step::Terminal {
                footer = footer.child(button("guide-default-shell", if g.busy { "Saving…" } else { "Use Default" }, false).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.guide_pick_shell(String::new(), true, cx),
                )));
            } else if at > 0 && !done_here {
                footer = footer.child(button("guide-skip", "Skip", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.guide_go(at + 1, cx))));
            }
            if at == 0 || done_here {
                footer = footer.child(
                    button("guide-next", if at == 0 { "Start" } else { "Continue" }, true)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.guide_go(at + 1, cx))),
                );
            }
        }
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
                        .id("guide")
                        .w(px(680.))
                        .h(px(520.))
                        .flex()
                        .flex_col()
                        .rounded(px(t::R_DIALOG))
                        .border_1()
                        .border_color(rgb(t::BORDER))
                        .bg(rgb(t::POPOVER))
                        .occlude()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .px(px(20.))
                                .py(px(12.))
                                .border_b_1()
                                .border_color(rgb(t::BORDER))
                                .child(div().flex_1().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Set up Relay"))
                                .child(button("guide-close", "Close", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_guide(window, cx)))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .child(nav)
                                .child(
                                    div()
                                        .id("guide-body")
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_y_scroll()
                                        .p(px(20.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(12.))
                                        .child(body)
                                        .when_some(g.error.clone(), |d, e| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e))),
                                ),
                        )
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(devto: bool, shell: &str) -> Known {
        Known { buffer: Some(false), ai: Some(false), devto: Some(devto), plane: Some(false), shell: Some(shell.into()) }
    }

    #[test]
    fn resumes_where_it_was_left() {
        // Nothing set up: Welcome, even with a shell (it has a default).
        assert_eq!(resume_at(&known(false, "/bin/zsh")), 0);
        // Dev.to done, Buffer not: Buffer, the first step that isn't set up.
        assert_eq!(STEPS[resume_at(&known(true, ""))].0, Step::Buffer);
        // Buffer, Dev.to and Plane done, no shell yet: Terminal.
        let k = Known { buffer: Some(true), ai: Some(true), plane: Some(true), ..known(true, "") };
        assert_eq!(STEPS[resume_at(&k)].0, Step::Terminal);
        // Plane is skipped past while it isn't set up.
        let k = Known { buffer: Some(true), ai: Some(true), ..known(true, "/bin/zsh") };
        assert_eq!(STEPS[resume_at(&k)].0, Step::Plane);
        // Everything: Done.
        let k = Known { buffer: Some(true), ai: Some(true), plane: Some(true), ..known(true, "/bin/zsh") };
        assert_eq!(STEPS[resume_at(&k)].0, Step::Done);
    }

    #[test]
    fn what_counts_as_done() {
        let k = known(true, "");
        assert!(k.done(Step::Devto) && !k.done(Step::Terminal) && !k.done(Step::Welcome) && !k.done(Step::Done));
        assert!(!Known::default().all_known());
        assert!(!Known { buffer: None, ..known(false, "") }.all_known());
        assert!(known(false, "").all_known());
        // Buffer set up, Dev.to not: Dev.to is next.
        let k = Known { buffer: Some(true), ai: Some(true), ..known(false, "/bin/zsh") };
        assert_eq!(STEPS[resume_at(&k)].0, Step::Devto);
    }

    #[test]
    fn the_ai_step() {
        // Buffer done, no model saved: AI is next.
        let k = Known { buffer: Some(true), ..known(false, "/bin/zsh") };
        assert_eq!(STEPS[resume_at(&k)].0, Step::Ai);
        // A model alone counts as something set up, so Welcome is skipped.
        let k = Known { ai: Some(true), ..known(false, "") };
        assert_eq!(STEPS[resume_at(&k)].0, Step::Buffer);
        assert!(k.done(Step::Ai));
        // The guide waits for AIService.Status before it picks a step.
        assert!(!Known { ai: None, ..known(false, "") }.all_known());
        assert_eq!(STEPS.iter().map(|s| s.1).collect::<Vec<_>>(), ["Welcome", "Buffer", "AI", "Dev.to", "Plane", "Terminal", "Done"]);
    }
}
