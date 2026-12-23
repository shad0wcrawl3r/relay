//! Plugins' own Settings tabs (`contributes.settings_page`). Relay asks the
//! plugin for its page (`relay_plugin::page`), checks it against the
//! manifest and draws it: text, the plugin's own fields (the same controls
//! as the generic form), and buttons that call its own methods. The page is
//! asked for again when the tab opens, after a setting changes and after a
//! button. A plugin draws no UI code of its own.

use std::collections::BTreeMap;
use std::time::Duration;

use gpui::{Animation, AnimationExt, ClickEvent, Context, SharedString, div, ease_out_quint, prelude::*, px, rgb};
use relay_plugin::manifest::Manifest;
use relay_plugin::page::{self, Block, Page, Tone};
use serde_json::Value;

use crate::plugin_host::running;
use crate::posts_view::button;
use crate::theme as t;
use crate::{Relay, plugins};

/// Each plugin's last page, or why it couldn't be shown.
#[derive(Default)]
pub struct Pages {
    pages: BTreeMap<String, Result<Page, String>>,
    /// Bumped per request, so only the latest answer is kept.
    asked: BTreeMap<String, u64>,
}

/// The enabled plugins with a settings tab: (title, plugin id).
pub fn tabs() -> Vec<(&'static str, &'static str)> {
    plugins::catalog()
        .plugins()
        .iter()
        .filter(|p| plugins::enabled(&p.manifest.id))
        .filter_map(|p| Some((p.manifest.contributes.settings_page.as_ref()?.title.as_str(), p.manifest.id.as_str())))
        .collect()
}

/// The plugin whose tab `title` is.
pub fn plugin_for(title: &str) -> Option<&'static Manifest> {
    let id = tabs().into_iter().find(|(t, _)| *t == title)?.1;
    plugins::catalog().get(id).map(|p| &p.manifest)
}

impl Relay {
    /// Asks the plugin for its page.
    pub(crate) fn load_plugin_page(&mut self, id: &str, cx: &mut Context<Self>) {
        let (Some(state), Some(p), Some(loaded)) = (&self.plugin_state, running(id), plugins::catalog().get(id)) else { return };
        let m: &'static Manifest = &loaded.manifest;
        let n = {
            let a = self.plugin_pages.asked.entry(id.to_string()).or_default();
            *a += 1;
            *a
        };
        let call = cx.background_executor().spawn(p.call(page::METHOD, vec![Value::Object(state.settings_for(m))]));
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let r = call.await;
            this.update(cx, |this, cx| {
                if this.plugin_pages.asked.get(&id) != Some(&n) {
                    return;
                }
                let page = r.map_err(|e| e.to_string()).and_then(|v| page::check(m, &v));
                this.plugin_pages.pages.insert(id, page);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// After a setting changes, once typing pauses.
    pub(crate) fn plugin_page_changed(&mut self, id: &str, cx: &mut Context<Self>) {
        if plugins::catalog().get(id).is_none_or(|p| p.manifest.contributes.settings_page.is_none()) {
            return;
        }
        let n = self.plugin_pages.asked.get(id).copied().unwrap_or(0);
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            this.update(cx, |this, cx| {
                if this.plugin_pages.asked.get(&id).copied().unwrap_or(0) == n {
                    this.load_plugin_page(&id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The plugin's tab.
    pub(crate) fn plugin_page(&self, m: &'static Manifest, cx: &mut Context<Self>) -> gpui::AnyElement {
        let title = m.contributes.settings_page.as_ref().map(|p| p.title.clone()).unwrap_or_default();
        let head = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .pb(px(8.))
            .child(div().text_size(px(20.)).text_color(rgb(t::TEXT_STRONG)).child(title))
            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(format!("From the {} plugin, by {}.", m.name, m.publisher)));
        let body: gpui::AnyElement = match self.plugin_pages.pages.get(&m.id) {
            None if running(&m.id).is_none() => note("The plugin isn't running yet.", Tone::Dim),
            None => note("Loading…", Tone::Dim),
            Some(Err(e)) => note(&format!("The plugin's page couldn't be shown: {e}"), Tone::Danger),
            Some(Ok(p)) => {
                let mut n = 0;
                div().flex().flex_col().gap(px(12.)).children(p.blocks.iter().map(|b| self.block(m, b, &mut n, cx))).into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(head)
            .child(body)
            .with_animation(SharedString::from(format!("plugin-page-{}", m.id)), Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |d, v| {
                d.opacity(v).mt(px(6. * (1. - v)))
            })
            .into_any_element()
    }

    fn block(&self, m: &'static Manifest, b: &Block, n: &mut usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        *n += 1;
        let key = *n;
        match b {
            Block::Heading { text } => div().pt(px(6.)).text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child(text.clone()).into_any_element(),
            Block::Text { text } => div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child(text.clone()).into_any_element(),
            Block::Note { text, tone } => note(text, *tone),
            Block::Code { text } => div()
                .p(px(10.))
                .rounded(px(6.))
                .bg(rgb(t::POPOVER))
                .border_1()
                .border_color(rgb(t::BORDER))
                .font_family(crate::ui::editor::FONT_FAMILY)
                .text_size(px(12.))
                .text_color(rgb(t::TEXT))
                .child(text.clone())
                .into_any_element(),
            Block::Field { key: k } => {
                let Some(s) = m.contributes.settings.iter().find(|s| &s.key == k) else { return div().into_any_element() };
                let values = self.plugin_state.as_ref().map(|st| st.settings_for(m)).unwrap_or_default();
                let control = self.setting_control(m, s, values.get(k), cx);
                Self::row(&s.title, s.help.clone().unwrap_or_default(), control).into_any_element()
            }
            Block::Button { label, call, primary } => {
                let (id, call) = (m.id.clone(), call.clone());
                button(SharedString::from(format!("plugin-page-{}-{key}", m.id)), label, *primary)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.call_plugin(&id, &call, cx);
                        this.plugin_page_changed(&id, cx);
                    }))
                    .into_any_element()
            }
            Block::Card { children } => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(14.))
                .rounded(px(t::R_CARD))
                .border_1()
                .border_color(rgb(t::BORDER))
                .bg(rgb(t::SURFACE))
                .children(children.iter().map(|c| self.block(m, c, n, cx)).collect::<Vec<_>>())
                .into_any_element(),
            Block::Row { children } => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .children(children.iter().map(|c| self.block(m, c, n, cx)).collect::<Vec<_>>())
                .into_any_element(),
        }
    }
}

fn note(text: &str, tone: Tone) -> gpui::AnyElement {
    let color = match tone {
        Tone::Dim => t::TEXT_DIM,
        Tone::Ok => t::OK,
        Tone::Warn => t::WARN,
        Tone::Danger => t::DANGER,
    };
    div().text_size(px(12.)).text_color(rgb(color)).child(text.to_string()).into_any_element()
}
