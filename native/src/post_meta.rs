//! The editor's remaining pieces (frontend/src/views/editor): series, AI
//! disclosure, linked Plane items, description and canonical URL, the
//! preview, and managing an article that's on Dev.to (unpublish, delete
//! there, keep as a local draft once it's gone).
//!
//! Each meta change sets the field on the post's JSON and saves it like
//! typing does. Unpublishing and deleting are confirmed user actions;
//! Forem's API can't delete, so Relay unpublishes, can remove the article's
//! pending promotions, and opens Dev.to's delete page. Plane items from
//! private or locked projects are never offered or shown. Never log a
//! post's text.

use gpui::{ClickEvent, Context, Focusable, SharedString, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

use crate::Relay;
use crate::html::{self, Block};
use crate::plane::Project;
use crate::posts_view::{Dialog, button, str_of};
use crate::theme as t;
use crate::toast::Action;

/// Dev.to's AI disclosure, as `posts.Meta.AI` stores it.
pub const AI_OPTIONS: [(&str, &str, &str); 3] = [
    ("none", "No AI", "You wrote it without AI."),
    ("assisted", "AI-assisted", "You wrote it, with help from AI."),
    ("generated", "AI-generated", "AI wrote most of it."),
];

/// The stored value, with empty (posts from before the setting) as "none".
pub fn ai_use(v: &str) -> &'static str {
    match v {
        "assisted" => "assisted",
        "generated" => "generated",
        _ => "none",
    }
}

pub fn ai_label(v: &str) -> &'static str {
    let v = ai_use(v);
    AI_OPTIONS.iter().find(|o| o.0 == v).map_or("No AI", |o| o.1)
}

/// Existing series matching what's typed, and whether the typed name is a
/// new one.
pub fn series_matches(all: &[String], typed: &str) -> (Vec<String>, bool) {
    let q = typed.trim().to_lowercase();
    let matches = all.iter().filter(|s| s.to_lowercase().contains(&q)).cloned().collect();
    let new = !q.is_empty() && !all.iter().any(|s| s.to_lowercase() == q);
    (matches, new)
}

/// A Plane item a post can link to.
#[derive(Clone, Debug, PartialEq)]
pub struct Linkable {
    pub project_id: String,
    pub project: String,
    pub id: String,
    pub key: String,
    pub name: String,
}

/// Items from projects that may be linked: never private, locked or the
/// Buffer planning board, unlocked or not (the same rule as Ship).
pub fn linkable(projects: &[Project]) -> Vec<Linkable> {
    projects
        .iter()
        .filter(|p| !p.private && !p.locked && p.source != "buffer")
        .flat_map(|p| {
            p.items.iter().map(|it| Linkable {
                project_id: p.id.clone(),
                project: p.name.clone(),
                id: it.id.clone(),
                key: it.key.clone(),
                name: it.name.clone(),
            })
        })
        .collect()
}

pub fn search_items(items: &[Linkable], typed: &str) -> Vec<Linkable> {
    let q = typed.trim().to_lowercase();
    items.iter().filter(|i| q.is_empty() || i.key.to_lowercase().contains(&q) || i.name.to_lowercase().contains(&q)).take(40).cloned().collect()
}

/// The post's linked item IDs.
fn linked_ids(post: &Value) -> Vec<String> {
    post["planeItems"].as_array().into_iter().flatten().map(|l| str_of(l, "itemId").to_string()).collect()
}

/// The markdown as Dev.to would show it, roughly: image placeholders as
/// image boxes and liquid tags ({% embed %}) as a note, since those only
/// render on Dev.to. Nothing is fetched: images show as boxes.
pub fn preview_blocks(md: &str) -> Vec<Block> {
    let text = rewrite(md, "<INSERT IMAGE HERE:", ">", |desc| {
        let desc = desc.trim();
        let desc = if desc.is_empty() { "Image" } else { desc };
        format!("\n\n<img alt=\"{}\">\n\n", esc(desc))
    });
    let out = rewrite(&text, "{%", "%}", |tag| format!("\n\n*{} (shows on Dev.to)*\n\n", esc(tag.trim())));
    let mut htm = String::new();
    pulldown_cmark::html::push_html(&mut htm, pulldown_cmark::Parser::new_ext(&out, markdown_options()));
    html::parse(&htm)
}

fn markdown_options() -> pulldown_cmark::Options {
    use pulldown_cmark::Options;
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// Replaces each `open`…`close` with what `with` makes of the text between
/// them. Code spans and blocks stay as written, and an unclosed `open` is
/// left as text.
fn rewrite(md: &str, open: &str, close: &str, with: impl Fn(&str) -> String) -> String {
    use pulldown_cmark::{Event, Parser, Tag};
    let code: Vec<_> = Parser::new_ext(md, markdown_options())
        .into_offset_iter()
        .filter(|(e, _)| matches!(e, Event::Code(_) | Event::Start(Tag::CodeBlock(_))))
        .map(|(_, range)| range)
        .collect();
    let in_code = |i: usize| code.iter().any(|r| r.contains(&i));
    let mut out = String::with_capacity(md.len());
    let mut done = 0;
    for (start, _) in md.match_indices(open) {
        if start < done || in_code(start) {
            continue;
        }
        // Searched past the opener: in `{%}` the two would overlap.
        let inner = start + open.len();
        let Some(end) = md[inner..].find(close).map(|e| inner + e) else { break };
        if in_code(end) {
            continue;
        }
        out.push_str(&md[done..start]);
        out.push_str(&with(&md[inner..end]));
        done = end + close.len();
    }
    out.push_str(&md[done..]);
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

impl Relay {
    /// Sets a field of the open post and saves it like typing does.
    fn set_post_field(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let Some(o) = self.posts.as_mut().and_then(|v| v.open.as_mut()) else { return };
        if o.post[key] == value {
            return;
        }
        o.post[key] = value;
        self.post_edited(cx);
    }

    pub(crate) fn open_series(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut() else { return };
        v.series_query.update(cx, |i, cx| i.set_text("", cx));
        v.dialog = Some(Dialog::Series);
        v.series_query.read(cx).focus_handle(cx).focus(window, cx);
        let call = core.call("PostService.Series", vec![]);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                if let (Some(v), Ok(list)) = (this.posts.as_mut(), res) {
                    v.series_list = list.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn pick_series(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_post_field("series", json!(name.trim()), cx);
        self.close_post_dialog(window, cx);
    }

    /// Enter in the series field: an existing series by name, or a new one.
    pub(crate) fn pick_typed_series(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_ref() else { return };
        let typed = v.series_query.read(cx).text().trim().to_string();
        if typed.is_empty() {
            return;
        }
        let name = v.series_list.iter().find(|s| s.to_lowercase() == typed.to_lowercase()).cloned().unwrap_or(typed);
        self.pick_series(name, window, cx);
    }

    pub(crate) fn open_plane_links(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        v.plane_query.update(cx, |i, cx| i.set_text("", cx));
        v.dialog = Some(Dialog::PlaneLinks);
        v.plane_query.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn toggle_plane_link(&mut self, item: &Linkable, cx: &mut Context<Self>) {
        let Some(o) = self.posts.as_ref().and_then(|v| v.open.as_ref()) else { return };
        let mut links: Vec<Value> = o.post["planeItems"].as_array().cloned().unwrap_or_default();
        if links.iter().any(|l| str_of(l, "itemId") == item.id) {
            links.retain(|l| str_of(l, "itemId") != item.id);
        } else {
            links.push(json!({"projectId": item.project_id, "itemId": item.id}));
        }
        self.set_post_field("planeItems", Value::Array(links), cx);
    }

    pub(crate) fn open_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        let Some(o) = v.open.as_ref() else { return };
        let (desc, canon) = (str_of(&o.post, "description").to_string(), str_of(&o.post, "canonicalUrl").to_string());
        v.description.update(cx, |e, cx| e.set_text(desc, cx));
        v.canonical.update(cx, |i, cx| i.set_text(canon, cx));
        v.dialog = Some(Dialog::Details);
        let e = v.description.clone();
        e.update(cx, |e, cx| e.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn save_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_ref() else { return };
        let desc = v.description.read(cx).text().trim().to_string();
        let canon = v.canonical.read(cx).text().trim().to_string();
        if !canon.is_empty() && !canon.starts_with("https://") && !canon.starts_with("http://") {
            self.toast("The canonical URL must start with https://", true, false, cx);
            return;
        }
        self.set_post_field("description", json!(desc), cx);
        self.set_post_field("canonicalUrl", json!(canon), cx);
        self.close_post_dialog(window, cx);
    }

    /// Unpublishes on Dev.to (it becomes a draft there), after the user
    /// confirmed, and with the switch on removes its pending promotions.
    pub(crate) fn unpublish_post(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut().filter(|v| !v.busy) else { return };
        let Some(o) = v.open.as_ref() else { return };
        let id = str_of(&o.post, "id").to_string();
        let promos = v.remove_promos && o.post["promotions"].as_array().is_some_and(|a| !a.is_empty());
        v.busy = true;
        cx.notify();
        let unpublish = core.call("PostService.Unpublish", vec![json!(id)]);
        cx.spawn(async move |this, cx| {
            let res = unpublish.await;
            let removed = match (&res, promos) {
                (Ok(_), true) => Some(core.call("BufferService.RemoveScheduledPromotions", vec![json!(id)]).await),
                _ => None,
            };
            this.update(cx, |this, cx| {
                let Some(v) = this.posts.as_mut() else { return };
                v.busy = false;
                match res {
                    Ok(p) => {
                        v.dialog = None;
                        if let Some(o) = v.open.as_mut().filter(|o| str_of(&o.post, "id") == id) {
                            o.post["devtoUrl"] = p["devtoUrl"].clone();
                            o.post["promotions"] = p["promotions"].clone();
                        }
                        let extra = match removed {
                            Some(Ok(n)) if n.as_i64().unwrap_or(0) > 0 => {
                                let n = n.as_i64().unwrap_or(0);
                                format!(" Removed {n} scheduled promotion{} from Buffer.", if n == 1 { "" } else { "s" })
                            }
                            Some(Err(e)) => {
                                this.toast(format!("Couldn't remove the promotions from Buffer: {e:#}. Check the Buffer tab: they may still go out."), true, true, cx);
                                String::new()
                            }
                            _ => String::new(),
                        };
                        this.toast(format!("Unpublished on Dev.to. It's a draft again, out of feeds and search.{extra}"), false, true, cx);
                        this.sync_posts(cx);
                    }
                    Err(e) => this.toast(format!("Couldn't unpublish: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Deleting from Dev.to: unpublish first if it's public (so it's gone
    /// for readers even if the last step doesn't happen), remove pending
    /// promotions if asked, then open Dev.to's delete page to confirm there.
    pub(crate) fn delete_on_devto(&mut self, published: bool, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut().filter(|v| !v.busy) else { return };
        let Some(o) = v.open.as_ref() else { return };
        let id = str_of(&o.post, "id").to_string();
        let promos = v.remove_promos && o.post["promotions"].as_array().is_some_and(|a| !a.is_empty());
        v.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let step = async {
                if published {
                    core.call("PostService.Unpublish", vec![json!(id)]).await?;
                }
                let removed = if promos { Some(core.call("BufferService.RemoveScheduledPromotions", vec![json!(id)]).await) } else { None };
                let link = core.call("PostService.DeleteURL", vec![json!(id)]).await?;
                anyhow::Ok((link.as_str().unwrap_or_default().to_string(), removed))
            };
            let res = step.await;
            this.update(cx, |this, cx| {
                if let Some(v) = this.posts.as_mut() {
                    v.busy = false;
                    v.dialog = None;
                }
                match res {
                    Ok((link, removed)) => {
                        if let Some(Err(e)) = removed {
                            this.toast(format!("Couldn't remove the promotions from Buffer: {e:#}. Check the Buffer tab: they may still go out."), true, true, cx);
                        }
                        if link.starts_with("https://") {
                            cx.open_url(&link);
                            let first = if published { "Relay unpublished it. " } else { "" };
                            this.toasts.tell(
                                format!("{first}Confirm the delete on Dev.to's page in your browser. Once it's gone there, Relay offers to keep this post as a local draft."),
                                Action::OpenUrl(link),
                                std::time::Instant::now(),
                            );
                        }
                        this.sync_posts(cx);
                    }
                    Err(e) => this.toast(format!("Couldn't start the delete: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The article is gone from Dev.to: make the post local again.
    pub(crate) fn unlink_post(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(id) = self.posts.as_ref().and_then(|v| v.open.as_ref()).map(|o| str_of(&o.post, "id").to_string()) else { return };
        let call = core.call("PostService.Unlink", vec![json!(id)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(p) => {
                        if let Some(o) = this.posts.as_mut().and_then(|v| v.open.as_mut()).filter(|o| str_of(&o.post, "id") == id) {
                            for k in ["devtoId", "devtoUrl", "sentAt", "devtoHash", "promotions"] {
                                o.post[k] = p[k].clone();
                            }
                        }
                        this.toast("Kept as a local draft. Send it again to make a new Dev.to draft.", false, false, cx);
                        this.refresh_post_list(cx);
                    }
                    Err(e) => this.toast(format!("Couldn't change the post: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // Drawing.

    /// The row under the tags: series, AI use, Plane links, details.
    pub(crate) fn meta_row(&self, post: &Value, cx: &mut Context<Self>) -> gpui::Div {
        let chip = |id: SharedString, label: String, set: bool| {
            div()
                .id(id)
                .h(px(26.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(t::R_BUTTON))
                .text_size(px(13.))
                .cursor_pointer()
                .text_color(rgb(if set { t::TEXT } else { t::TEXT_DIM }))
                .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                .child(label)
        };
        let series = str_of(post, "series").to_string();
        let ai = str_of(post, "ai").to_string();
        let items = linkable(&self.plane.snapshot.projects);
        let linked: Vec<Linkable> = linked_ids(post).iter().filter_map(|id| items.iter().find(|i| &i.id == id).cloned()).collect();
        let has_details = !str_of(post, "description").is_empty() || !str_of(post, "canonicalUrl").is_empty();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .child(
                chip("meta-series".into(), if series.is_empty() { "Add to a series".into() } else { format!("Series: {series}") }, !series.is_empty())
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_series(window, cx))),
            )
            .child(
                chip("meta-ai".into(), ai_label(&ai).to_string(), ai_use(&ai) != "none")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_post_dialog(Dialog::AiUse, window, cx))),
            )
            .children(linked.into_iter().map(|i| {
                let item = i.clone();
                chip(SharedString::from(format!("meta-link-{}", i.id)), format!("{} {} ×", i.key, i.name), true)
                    .max_w(px(320.))
                    .truncate()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_plane_link(&item, cx)))
            }))
            .child(
                chip("meta-plane".into(), "Link Plane items".into(), false)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_plane_links(window, cx))),
            )
            .child(
                chip("meta-details".into(), "Description & canonical URL".into(), has_details)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_details(window, cx))),
            )
    }

    pub(crate) fn preview_view(&self, title: &str, tags: &[String], body: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let blocks = preview_blocks(body);
        div()
            .id("post-preview")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .max_w(px(760.))
                    .mx_auto()
                    .pb(px(64.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .h(px(160.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(10.))
                            .border_1()
                            .border_dashed()
                            .border_color(rgb(t::BORDER_STRONG))
                            .text_size(px(13.))
                            .text_color(rgb(t::TEXT_MUTED))
                            .child("Cover image: add on Dev.to"),
                    )
                    .child(div().text_size(px(34.)).text_color(rgb(t::TEXT_STRONG)).child(if title.is_empty() { "Untitled post".to_string() } else { title.to_string() }))
                    .when(!tags.is_empty(), |d| d.child(div().flex().gap(px(12.)).text_color(rgb(t::TEXT_MUTED)).children(tags.iter().map(|t| format!("#{t}")))))
                    .child(html::render(&blocks, "preview", cx, |_: &mut Relay, _, _, _, _| {})),
            )
            .into_any_element()
    }

    /// The meta dialogs; None for the others.
    pub(crate) fn meta_dialog(&self, d: &Dialog, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let v = self.posts.as_ref()?;
        let o = v.open.as_ref()?;
        let cancel = |id: &'static str, cx: &mut Context<Self>| button(id, "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx)));
        let field = |child: gpui::AnyElement| div().px(px(10.)).py(px(7.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(child);
        let row = |id: SharedString, label: String, hint: Option<String>, on: bool| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(6.))
                .rounded(px(t::R_BUTTON))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(t::NAV_HOVER)))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(13.)).text_color(rgb(t::TEXT)).truncate().child(label))
                        .children(hint.map(|h| div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(h))),
                )
                .when(on, |d| d.child(div().text_color(rgb(t::TEXT_STRONG)).child("✓")))
        };
        let list = |id: &'static str| div().id(id).max_h(px(280.)).overflow_y_scroll().flex().flex_col();
        let body = match d {
            Dialog::Series => {
                let typed = v.series_query.read(cx).text().trim().to_string();
                let (matches, new) = series_matches(&v.series_list, &typed);
                let current = str_of(&o.post, "series").to_string();
                let mut rows = list("series-list").children(matches.into_iter().map(|s| {
                    let name = s.clone();
                    row(SharedString::from(format!("series-{s}")), s.clone(), None, s == current)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.pick_series(name.clone(), window, cx)))
                }));
                if new {
                    let name = typed.clone();
                    rows = rows.child(
                        row("series-new".into(), format!("New series “{typed}”"), None, false)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.pick_series(name.clone(), window, cx))),
                    );
                }
                let mut actions = div().flex().justify_end().gap(px(8.));
                if !current.is_empty() {
                    actions = actions.child(
                        button("series-remove", "Remove from series", false)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.pick_series(String::new(), window, cx))),
                    );
                }
                ("Series", div().flex().flex_col().gap(px(10.)).child(field(v.series_query.clone().into_any_element())).child(rows).child(actions.child(cancel("series-cancel", cx))))
            }
            Dialog::AiUse => {
                let current = ai_use(str_of(&o.post, "ai"));
                let rows = list("ai-list").children(AI_OPTIONS.iter().map(|&(value, label, hint)| {
                    row(SharedString::from(format!("ai-{value}")), label.to_string(), Some(hint.to_string()), value == current).on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.set_post_field("ai", json!(value), cx);
                            this.close_post_dialog(window, cx);
                        },
                    ))
                }));
                (
                    "AI use",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("Dev.to asks you to disclose AI use. Relay sets Dev.to's AI marker (the “AI:” setting in its editor) when it sends the article."))
                        .child(rows)
                        .child(div().flex().justify_end().child(cancel("ai-cancel", cx))),
                )
            }
            Dialog::PlaneLinks => {
                let items = linkable(&self.plane.snapshot.projects);
                let linked = linked_ids(&o.post);
                let found = search_items(&items, v.plane_query.read(cx).text());
                let rows = if found.is_empty() {
                    list("plane-list").child(div().px(px(8.)).py(px(10.)).text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("No items match. Private projects aren't listed."))
                } else {
                    list("plane-list").children(found.into_iter().map(|i| {
                        let on = linked.contains(&i.id);
                        let item = i.clone();
                        row(SharedString::from(format!("plane-{}", i.id)), format!("{}  {}", i.key, i.name), Some(i.project.clone()), on)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_plane_link(&item, cx)))
                    }))
                };
                (
                    "Link Plane items",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(field(v.plane_query.clone().into_any_element()))
                        .child(rows)
                        .child(div().flex().justify_end().child(button("plane-done", "Done", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))),
                )
            }
            Dialog::Details => (
                "Description & canonical URL",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child("Description: a short summary for previews and SEO"))
                    .child(div().h(px(90.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).bg(rgb(t::BG)).child(v.description.clone()))
                    .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child("Canonical URL, if it was published elsewhere first"))
                    .child(field(v.canonical.clone().into_any_element()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(cancel("details-cancel", cx))
                            .child(button("details-save", "Save", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.save_details(window, cx)))),
                    ),
            ),
            Dialog::Unpublish | Dialog::DevtoDelete { .. } => {
                let title = match str_of(&o.post, "title") {
                    "" => "Untitled post".to_string(),
                    t => t.to_string(),
                };
                let has_promos = o.post["promotions"].as_array().is_some_and(|a| !a.is_empty());
                let switch = has_promos.then(|| {
                    row(
                        "remove-promos".into(),
                        "Remove its promotions that haven't gone out".into(),
                        Some("Scheduled, awaiting approval and draft posts in Buffer, so none goes out linking to it. Sent posts stay.".into()),
                        v.remove_promos,
                    )
                    .border_1()
                    .border_color(rgb(t::BORDER))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(v) = this.posts.as_mut() {
                            v.remove_promos = !v.remove_promos;
                        }
                        cx.notify();
                    }))
                });
                let danger = |id: &'static str, label: String| {
                    div().id(id).px(px(12.)).py(px(6.)).rounded(px(t::R_BUTTON)).cursor_pointer().bg(rgb(t::DANGER)).text_color(rgb(t::TEXT_STRONG)).child(label)
                };
                if let Dialog::DevtoDelete { published } = *d {
                    let steps = if published {
                        "1. Relay unpublishes it now, so readers can't see it.\n2. Relay opens Dev.to's delete page in your browser; confirm there. Deleting removes it and its comments for good."
                    } else {
                        "Relay opens Dev.to's delete page in your browser; confirm there. Deleting removes it and its comments for good."
                    };
                    let label = if v.busy { "Working…".to_string() } else if published { "Unpublish and open Dev.to".into() } else { "Open Dev.to's delete page".into() };
                    return Some(self.dialog_frame_w(
                        &format!("Delete “{title}” from Dev.to?"),
                        480.,
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(div().text_color(rgb(t::TEXT_MUTED)).child("Dev.to's API can't delete articles, so this takes two steps:"))
                            .child(div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child(steps))
                            .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child("Relay's copy stays. Once Dev.to no longer lists the article, the editor offers to keep it as a local draft."))
                            .children(switch)
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap(px(8.))
                                    .child(cancel("devto-delete-cancel", cx))
                                    .child(danger("devto-delete-confirm", label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.delete_on_devto(published, cx)))),
                            ),
                    ));
                }
                (
                    "Unpublish",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(div().text_color(rgb(t::TEXT_MUTED)).child(format!("Unpublish “{title}”? Dev.to turns it back into a draft: it leaves feeds and search, and its link stops working for readers. Comments are kept. You can publish it again later.")))
                        .children(switch)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(cancel("unpublish-cancel", cx))
                                .child(danger("unpublish-confirm", if v.busy { "Unpublishing…".into() } else { "Unpublish".into() }).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.unpublish_post(cx)))),
                        ),
                )
            }
            _ => return None,
        };
        Some(self.dialog_frame_w(body.0, 480., body.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plane::Item;

    #[test]
    fn ai_values() {
        assert_eq!(ai_use(""), "none");
        assert_eq!(ai_use("assisted"), "assisted");
        assert_eq!(ai_use("bogus"), "none");
        assert_eq!(ai_label("generated"), "AI-generated");
    }

    #[test]
    fn series_search() {
        let all = vec!["Native Relay".to_string(), "Rust notes".to_string()];
        assert_eq!(series_matches(&all, "rust"), (vec!["Rust notes".to_string()], true));
        assert_eq!(series_matches(&all, "rust notes"), (vec!["Rust notes".to_string()], false));
        assert_eq!(series_matches(&all, " ").1, false);
    }

    #[test]
    fn private_projects_are_never_offered() {
        let item = |id: &str| Item { id: id.into(), key: id.to_uppercase(), name: format!("Item {id}"), ..Default::default() };
        let open = Project { id: "p".into(), name: "Open".into(), items: vec![item("a")], ..Default::default() };
        let private = Project { id: "q".into(), private: true, items: vec![item("b")], ..Default::default() };
        let locked = Project { id: "r".into(), locked: true, items: vec![item("c")], ..Default::default() };
        let plan = Project { id: "s".into(), source: "buffer".into(), items: vec![item("d")], ..Default::default() };
        let all = linkable(&[open, private, locked, plan]);
        assert_eq!(all.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(search_items(&all, "item a").len(), 1);
        assert!(search_items(&all, "zzz").is_empty());
    }

    #[test]
    fn preview_shows_placeholders_and_embeds() {
        let blocks = preview_blocks("# Hi\n\nText with **bold**.\n\n<INSERT IMAGE HERE: a diagram>\n\n{% embed https://x.dev %}\n");
        let dbg = format!("{blocks:?}");
        assert!(matches!(blocks[0], Block::Heading(1, _)), "{dbg}");
        assert!(blocks.iter().any(|b| matches!(b, Block::Image(alt) if alt == "a diagram")), "{dbg}");
        assert!(dbg.contains("embed https://x.dev (shows on Dev.to)"), "{dbg}");
    }

    #[test]
    fn preview_survives_unfinished_tags() {
        for md in ["{%} rest", "{%", "a {% b", "{%}", "{% a %} {%}", "%} {%", "{%é", "<INSERT IMAGE HERE:"] {
            preview_blocks(md);
        }
        assert!(format!("{:?}", preview_blocks("{%} rest")).contains("{%} rest"));
        assert!(format!("{:?}", preview_blocks("{%} then {% embed x %}")).contains("(shows on Dev.to)"));
    }

    #[test]
    fn preview_leaves_code_alone() {
        for md in ["`{% raw %}`", "```\n{% raw %}\n```\n", "    {% raw %}\n", "`<INSERT IMAGE HERE: x>`", "```\n<INSERT IMAGE HERE: x>\n```\n"] {
            let dbg = format!("{:?}", preview_blocks(md));
            assert!(!dbg.contains("shows on Dev.to") && !dbg.contains("Image("), "{md}: {dbg}");
            assert!(dbg.contains("{% raw %}") || dbg.contains("<INSERT IMAGE HERE: x>"), "{md}: {dbg}");
        }
        // A stray opener doesn't pair with a closer inside code.
        let dbg = format!("{:?}", preview_blocks("a {% b\n\n```\nc %}\n```\n"));
        assert!(!dbg.contains("shows on Dev.to") && dbg.contains("a {% b"), "{dbg}");
        // Tags after code still show as notes.
        assert!(format!("{:?}", preview_blocks("`x` {% embed y %}")).contains("embed y (shows on Dev.to)"));
    }
}
