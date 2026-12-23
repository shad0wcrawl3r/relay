//! The sidebar, as frontend/src/components/Sidebar.tsx: the plugins'
//! entries by section (Attention and Timeline, the Plane projects, Write,
//! Run), then the ones whose service isn't signed in, then Settings and the
//! sync line. Posts stays in Write even without a Dev.to key: it writes
//! locally.
//! ⌘\ folds it to an icon rail. Also the notification inbox it opens.

use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, ClickEvent, Context, ElementId, SharedString, Window, div, prelude::*, px, rgb};

use crate::theme::{self as t, icon};
use relay_plugin::manifest::Section;

use crate::{RAIL_WIDTH, Relay, Route, SIDEBAR_WIDTH, plane, plugins};

enum Icon {
    Glyph(&'static str),
    Project(plane::Glyph),
}

impl Icon {
    fn render(self) -> AnyElement {
        match self {
            Icon::Glyph(g) => div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .font(t::icon_font())
                .text_size(px(14.))
                .child(g)
                .into_any_element(),
            Icon::Project(g) => div()
                .size(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .bg(rgb(g.bg))
                .text_color(rgb(g.fg))
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(g.letter)
                .into_any_element(),
        }
    }
}

type OnClick = Box<dyn Fn(&mut Relay, &mut Window, &mut Context<Relay>)>;

impl Relay {
    fn nav_item(
        &self,
        id: ElementId,
        active: bool,
        icon: Icon,
        label: SharedString,
        badge: Option<AnyElement>,
        on_click: OnClick,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rail = self.rail;
        // Hover and selection fade (ui/fade.rs); ids are element ids' text.
        let key = SharedString::from(format!("{id:?}"));
        let h = crate::ui::fade::hover_state(&key);
        let a = crate::ui::fade::state(&SharedString::from(format!("active:{key}")), active);
        let bg = crate::ui::fade::mix_rgba(crate::ui::fade::clear(t::NAV_HOVER), rgb(t::NAV_HOVER), h);
        let bg = crate::ui::fade::mix_rgba(bg, rgb(t::NAV_ACTIVE), a);
        let fg = crate::ui::fade::mix(t::TEXT_MUTED, t::TEXT_STRONG, h.max(a));
        div()
            .id(id)
            .on_hover(crate::ui::fade::hover(key))
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(34.))
            .rounded(px(t::R_BUTTON))
            .cursor_pointer()
            .when(rail, |d| d.w(px(44.)).justify_center())
            .when(!rail, |d| d.px(px(10.)))
            .bg(bg)
            .text_color(fg)
            .child(icon.render())
            .when(!rail, |d| {
                d.child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
                    .when_some(badge, |d, b| d.child(b))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| on_click(this, window, cx)))
    }

    fn go_to(route: Route) -> OnClick {
        Box::new(move |this, window, cx| this.go(route.clone(), window, cx))
    }

    fn section(&self, title: &str) -> Option<impl IntoElement + use<>> {
        (!self.rail).then(|| {
            div()
                .px(px(10.))
                .pb(px(4.))
                .text_size(px(11.))
                .text_color(rgb(t::TEXT_DIM))
                .child(title.to_uppercase())
        })
    }

    fn icon_button(&self, id: &'static str, glyph: &'static str, cx: &mut Context<Self>, on_click: OnClick) -> impl IntoElement + use<> {
        div()
            .id(id)
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t::R_BUTTON))
            .cursor_pointer()
            .font(t::icon_font())
            .text_size(px(13.))
            .text_color(rgb(t::TEXT_DIM))
            .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
            .child(glyph)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| on_click(this, window, cx)))
    }

    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let snap = &self.plane.snapshot;
        let plane_on = snap.boards_on();
        let route = &self.route;
        let rail = self.rail;

        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(28.))
            .when(rail, |d| d.flex_col().h_auto().gap(px(6.)))
            .when(!rail, |d| d.px(px(10.)).child(div().text_color(rgb(t::TEXT_STRONG)).font_weight(gpui::FontWeight::SEMIBOLD).child("Relay")))
            .when(!rail, |d| d.child(div().flex_1()))
            .child(self.inbox_button(cx))
            .child(self.icon_button(
                "rail",
                if rail { icon::EXPAND } else { icon::COLLAPSE },
                cx,
                Box::new(|this, _, cx| this.toggle_rail(cx)),
            ));

        let top = div().flex().flex_col().gap(px(2.)).children(self.plugin_items(Section::Top, cx));

        // With the Buffer board beside Plane's, the section is just "Projects".
        let mixed = snap.projects.iter().any(|p| p.source == "buffer") && snap.projects.iter().any(|p| p.source != "buffer");
        let projects = (plane_on && plugins::enabled("relay.plane")).then(|| {
            let rows: Vec<_> = snap
                .projects
                .iter()
                .map(|p| {
                    let badge = if p.private && p.locked {
                        div().font(t::icon_font()).text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(icon::LOCK)
                    } else if p.private {
                        div().font(t::icon_font()).text_size(px(12.)).text_color(rgb(t::UNLOCKED)).child(icon::UNLOCK)
                    } else {
                        div().text_size(px(11.)).text_color(rgb(t::TEXT_DIM)).child(p.open_count().to_string())
                    };
                    let label: SharedString =
                        if p.source == "buffer" { format!("{} (experimental)", p.name).into() } else { p.name.clone().into() };
                    let r = Route::Project(p.id.clone());
                    self.nav_item(
                        ElementId::from(SharedString::from(format!("project-{}", p.id))),
                        *route == r,
                        Icon::Project(p.glyph()),
                        label,
                        Some(badge.into_any_element()),
                        Self::go_to(r),
                        cx,
                    )
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(self.section(if snap.connected && !mixed { "Plane projects" } else { "Projects" }))
                .children(rows)
                .when(!rail && snap.projects.is_empty(), |d| {
                    d.child(div().px(px(10.)).text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Loading projects…"))
                })
        });

        let write = self.plugin_section(Section::Write, "Write", cx);
        let run = self.plugin_section(Section::Run, "Run", cx);
        let signed_out = self.signed_out_section(cx);

        let settings = self.nav_item(ElementId::from("settings"), *route == Route::Settings, Icon::Glyph(icon::SETTINGS), "Settings".into(), None, Self::go_to(Route::Settings), cx);
        let sync = plane_on.then(|| self.sync_line(cx));

        div()
            .id("sidebar")
            .w(px(if rail { RAIL_WIDTH } else { SIDEBAR_WIDTH }))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            // Groups are spaced by their headings; the rail has none, so its
            // icons sit evenly.
            .gap(px(if rail { 2. } else { 20. }))
            .pt(px(12.))
            .pb(px(12.))
            .when(rail, |d| d.items_center().px(px(6.)))
            .when(!rail, |d| d.px(px(10.)))
            // On the terminal, the nav joins its window: one surface, no divider.
            // On the terminal page, the terminal windows' edge colour.
            .when(*route == Route::Terminal, |d| d.bg(rgb(t::win::BG)).border_r_1().border_color(rgb(t::win::EDGE)))
            .when(*route != Route::Terminal, |d| d.bg(rgb(t::SIDEBAR)).border_r_1().border_color(rgb(t::HAIRLINE)))
            .overflow_y_scroll()
            .child(header)
            .child(top)
            .children(projects)
            .children(write)
            .children(run)
            .child(div().flex_1())
            .children(signed_out)
            .child(div().flex().flex_col().gap(px(2.)).child(settings).children(sync))
    }

    /// The service an entry needs signed in, when it isn't: those entries
    /// move to the bottom group.
    fn needs_sign_in(&self, view: &str) -> Option<&'static str> {
        match view {
            // Attention lists Plane items: nothing to show without boards.
            "attention" if !self.plane.snapshot.boards_on() => Some("Plane"),
            "buffer" if self.buffer_connected() == Some(false) => Some("Buffer"),
            _ => None,
        }
    }

    /// Needs action: everything that hasn't finished signing in, getting
    /// permission or being set up, at the bottom. Each entry says what's
    /// missing and opens where to fix it.
    fn signed_out_section(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let mut items = vec![];
        let entry = |this: &Self, id: String, icon: &'static str, title: SharedString, what: &'static str, active: bool, open: OnClick, cx: &mut Context<Self>| {
            let badge = div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .text_color(rgb(t::WARN))
                .child(div().size(px(6.)).rounded_full().bg(rgb(t::WARN)))
                .child(what)
                .into_any_element();
            this.nav_item(ElementId::from(SharedString::from(id)), active, Icon::Glyph(icon), title, Some(badge), open, cx).into_any_element()
        };
        for e in plugins::registry().sidebar() {
            let Some(service) = self.needs_sign_in(&e.view) else { continue };
            let Some(r) = plugins::route_for_view(&e.view) else { continue };
            let open: OnClick = if r == Route::Attention {
                Box::new(|this, window, cx| {
                    this.settings_tab = "Plane";
                    this.go(Route::Settings, window, cx);
                })
            } else {
                Self::go_to(r.clone())
            };
            let what = if service == "Plane" { "Sign in to Plane" } else { "Sign in" };
            items.push(entry(self, format!("nav-signin-{}", e.id), icon::by_name(&e.icon), e.title.into(), what, self.route == r, open, cx));
        }
        // Dev.to without a key: Posts works locally, but nothing can be sent.
        if self.devto_key_missing == Some(true) && plugins::enabled("relay.devto") {
            let open: OnClick = Box::new(|this, window, cx| {
                this.go(Route::Posts, window, cx);
                this.open_post_dialog(crate::posts_view::Dialog::DevtoKey, window, cx);
            });
            items.push(entry(self, "nav-need-devto".into(), icon::PEN, "Dev.to".into(), "Add key", false, open, cx));
        }
        // Calendar installed but macOS hasn't allowed it yet.
        if plugins::enabled("relay.calendar") && matches!(self.calendar_access.as_deref(), Some("notAsked" | "denied" | "writeOnly")) {
            let what = if self.calendar_access.as_deref() == Some("notAsked") { "Allow access" } else { "Access refused" };
            items.push(entry(self, "nav-need-calendar".into(), icon::CALENDAR, "Calendar".into(), what, false, Self::go_to(Route::Timeline), cx));
        }
        // Installed plugins with nothing set up, or that failed to start.
        let failed: Vec<(String, String)> = self
            .plugin_host
            .errors
            .keys()
            .filter_map(|id| plugins::catalog().get(id).map(|p| (id.clone(), p.manifest.name.clone())))
            .collect();
        let setup = self.plugins_needing_setup().into_iter().filter(|(id, _)| !self.plugin_host.errors.contains_key(id));
        for (pid, name, what) in setup.map(|(i, n)| (i, n, "Set up")).chain(failed.into_iter().map(|(i, n)| (i, n, "Didn't start"))) {
            // Its own settings tab when it has one and is running.
            let tab = crate::plugin_page::tabs().into_iter().find(|(_, id)| *id == pid && what == "Set up").map(|(t, _)| t);
            let page_id = pid.clone();
            let open: OnClick = Box::new(move |this, window, cx| {
                this.settings_tab = tab.unwrap_or("Plugins");
                this.go(Route::Settings, window, cx);
                if tab.is_some() {
                    this.load_plugin_page(&page_id, cx);
                }
            });
            items.push(entry(self, format!("nav-need-{pid}"), icon::PUZZLE, name.into(), what, false, open, cx));
        }
        if items.is_empty() {
            return None;
        }
        let n = items.len();
        let open = self.signin_open || self.rail;
        // A header that opens the group upwards, like an accordion.
        let header = (!self.rail).then(|| {
            div()
                .id("nav-signin-toggle")
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(t::R_BUTTON))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                .text_size(px(11.))
                .text_color(rgb(t::TEXT_DIM))
                .child(div().flex_1().child("NEEDS ACTION"))
                // The notifier: a count that gently pulses while anything waits.
                .child(
                    div()
                        .px(px(6.))
                        .rounded(px(8.))
                        .bg(rgb(0x3a2a0a))
                        .text_color(rgb(t::WARN))
                        .child(n.to_string())
                        .with_animation(
                            "needs-action-pulse",
                            Animation::new(Duration::from_millis(1800)).repeat().with_easing(gpui::pulsating_between(0.55, 1.)),
                            |d, v| d.opacity(v),
                        ),
                )
                .child(div().child(if self.signin_open { "▾" } else { "▴" }))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.signin_open = !this.signin_open;
                    crate::ui::fade::pump(window, cx);
                    cx.notify();
                }))
        });
        // Opening grows the group from the bottom edge: the header rises and
        // the entries are drawn under it as it goes (each 34px plus a 2px gap).
        let full = n as f32 * 36. - 2.;
        // Opens and closes both ways (ui/fade.rs), drawn from the bottom edge.
        let p = if self.rail { 1. } else { crate::ui::fade::state(&SharedString::from("needs-action-open"), open) };
        let body = (p > 0.).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .overflow_hidden()
                .h(px(full * p))
                .opacity(0.3 + 0.7 * p)
                .children(items)
        });
        Some(div().flex().flex_col().gap(px(2.)).children(header).children(body))
    }

    /// The built-in plugins' sidebar entries for one section, in order.
    fn plugin_items(&self, section: Section, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![];
        for e in plugins::registry().sidebar().into_iter().filter(|e| e.section == section) {
            if self.needs_sign_in(&e.view).is_some() {
                continue;
            }
            let Some(r) = plugins::route_for_view(&e.view) else { continue };
            let mut badge = if r == Route::Attention { self.attention_badge() } else { None };
            // A plugin changed what this view shows: a dot until it's opened.
            if self.changed_views.contains(e.view.as_str()) {
                let dot = div().size(px(7.)).rounded_full().bg(rgb(0x60a5fa)).into_any_element();
                badge = Some(match badge {
                    Some(b) => div().flex().items_center().gap(px(6.)).child(b).child(dot).into_any_element(),
                    None => dot,
                });
            }
            let id = ElementId::from(SharedString::from(format!("nav-{}", e.id)));
            let item = self.nav_item(id, self.route == r, Icon::Glyph(icon::by_name(&e.icon)), e.title.into(), badge, Self::go_to(r), cx);
            out.push(item.into_any_element());
        }
        out
    }

    /// A titled section of plugin entries; none when it would be empty.
    fn plugin_section(&self, section: Section, title: &str, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let items = self.plugin_items(section, cx);
        (!items.is_empty()).then(|| div().flex().flex_col().gap(px(2.)).children(self.section(title)).children(items))
    }

    fn attention_badge(&self) -> Option<AnyElement> {
        let n = plane::attention_count(&self.plane.snapshot.projects, &plane::today());
        (n > 0).then(|| {
            div()
                .rounded_full()
                .bg(rgb(t::ATTENTION_BG))
                .text_color(rgb(t::ATTENTION_FG))
                .px(px(7.))
                .text_size(px(11.))
                .child(n.to_string())
                .into_any_element()
        })
    }

    /// "Synced 3m ago" with its dot, and the sync button (⌘R).
    fn sync_line(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let snap = &self.plane.snapshot;
        let syncing = self.plane.syncing || snap.syncing;
        let ago = plane::synced_ago(&snap.synced_at, jiff::Timestamp::now());
        let label = if snap.cached {
            if snap.error.is_empty() { "Saved data · syncing…".to_string() } else { "Saved data · sync failed".to_string() }
        } else if syncing {
            "Syncing…".to_string()
        } else if !ago.is_empty() {
            format!("Synced {ago}")
        } else {
            "Not synced yet".to_string()
        };
        let color = if !snap.error.is_empty() || !snap.buffer_plan_error.is_empty() {
            t::RED
        } else if snap.cached {
            t::WARN
        } else {
            t::OK
        };
        let button = self.icon_button("sync", icon::SYNC, cx, Box::new(|this, _, cx| this.sync_now(cx)));
        if self.rail {
            return div().child(button);
        }
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(34.))
            .pl(px(10.))
            .text_size(px(12.))
            .text_color(rgb(t::TEXT_DIM))
            .child(div().size(px(7.)).flex_none().rounded_full().bg(rgb(color)))
            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .child(button)
    }

    fn inbox_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let unread = self.toasts.unread;
        div()
            .relative()
            .child(self.icon_button(
                "inbox",
                icon::BELL,
                cx,
                Box::new(|this, _, cx| {
                    this.inbox_open = !this.inbox_open;
                    this.toasts.unread = 0;
                    cx.notify();
                }),
            ))
            .when(unread > 0, |d| {
                d.child(div().absolute().top(px(5.)).right(px(5.)).size(px(6.)).rounded_full().bg(rgb(t::RED)))
            })
    }

    /// Errors kept from toasts, newest first (in memory only).
    pub(crate) fn inbox_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let left = if self.rail { RAIL_WIDTH } else { SIDEBAR_WIDTH } + 8.;
        div()
            .id("inbox-panel")
            .absolute()
            .top(px(12.))
            .left(px(left))
            .w(px(360.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .rounded(px(t::R_DIALOG))
            .bg(rgb(t::POPOVER))
            .border_1()
            .border_color(rgb(t::BORDER_STRONG))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(t::BORDER))
                    .child(div().flex_1().text_color(rgb(t::TEXT_STRONG)).child("Notifications"))
                    .when(!self.toasts.inbox.is_empty(), |d| {
                        d.child(
                            div()
                                .id("inbox-clear")
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(rgb(t::TEXT_DIM))
                                .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                                .child("Clear")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toasts.inbox.clear();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(self.toasts.inbox.is_empty(), |d| {
                d.child(div().px(px(14.)).py(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Nothing new."))
            })
            .children(self.toasts.inbox.iter().map(|n| {
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(rgb(t::HAIRLINE))
                    .text_color(rgb(0xfca5a5))
                    .child(n.text.clone())
            }))
    }
}
