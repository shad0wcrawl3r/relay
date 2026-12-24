//! Posts: the Dev.to editor (design/README.md §2, editor/Main.dc.html).
//! Every call is PostService's, with Go's names and JSON, so the same view
//! works whether relay-core or the relay-devto plugin serves it. A post is
//! kept as the JSON Get returned; the view edits only its title, tags and
//! body, so fields it doesn't show yet (series, AI disclosure, Plane
//! links) go back unchanged.
//!
//! Sending creates or updates an unpublished draft. Publishing is a
//! separate step the user confirms; Go refuses it while image placeholders
//! remain. Never log a post's title or text.

use std::time::{Duration, Instant};

use gpui::{AnimationExt, 
    ClickEvent, Context, Entity, Focusable, SharedString, Subscription, Window, div, prelude::*, px, rgb, rgba,
};
use serde_json::{Value, json};

use crate::Relay;
use crate::theme::{self as t, icon};
use crate::toast::Action;
use crate::ui::editor::{EditorEvent, PLACEHOLDER_OPEN, TextEditor};
use crate::ui::input::{InputEvent, TextInput};

/// A pause in typing this long saves.
const SAVE_AFTER: Duration = Duration::from_millis(600);
const MAX_TAGS: usize = 4;

#[derive(Clone, Copy, PartialEq)]
pub enum Filter {
    All,
    Drafts,
    Published,
}

pub enum Save {
    Saved,
    Dirty,
    Saving,
    Error(String),
}

pub enum Dialog {
    Publish,
    Image,
    /// Edited on Dev.to since the last send: Drift's JSON.
    Drift(Value),
    Delete,
    /// Promote on LinkedIn (promote_view.rs).
    Promote,
    /// How a published post did (insights_view.rs).
    Insights,
    /// The article's promotions as Buffer has them (promotions_view.rs).
    Promotions,
    // post_meta.rs:
    Series,
    AiUse,
    PlaneLinks,
    Details,
    Unpublish,
    DevtoDelete { published: bool },
    /// Ship: a post about what you finished (ship_view.rs).
    Ship,
    /// No Dev.to key yet: paste one.
    DevtoKey,
    /// The Leak check found something (leak_guard.rs).
    Leaks,
}

pub struct OpenPost {
    /// As Get or Save returned it.
    pub post: Value,
    pub title: Entity<TextInput>,
    pub tags: Entity<TextInput>,
    pub body: Entity<TextEditor>,
    pub save: Save,
    /// Bumped by each edit, so only the last pause saves.
    edits: u64,
    _subs: Vec<Subscription>,
}

pub struct PostsView {
    /// PostService.List's reply.
    pub list: Option<Value>,
    pub syncing: bool,
    pub filter: Filter,
    pub search: Entity<TextInput>,
    pub open: Option<OpenPost>,
    pub busy: bool,
    pub dialog: Option<Dialog>,
    pub image: Entity<TextInput>,
    pub promote: Option<crate::promote_view::Promote>,
    pub insights: Option<crate::insights_view::Insights>,
    pub promotions: Option<crate::promotions_view::Promotions>,
    pub ship: Option<crate::ship_view::Ship>,
    pub ship_since: Entity<TextInput>,
    pub ship_notes: Entity<TextEditor>,
    pub promo_text: Entity<TextEditor>,
    pub promo_due: Entity<TextInput>,
    /// The follow-ups' texts (promote_view::FOLLOW_UP_DAYS).
    pub promo_follow: Vec<Entity<TextEditor>>,
    pub series_query: Entity<TextInput>,
    /// PostService.Series: the series the user's posts use.
    pub series_list: Vec<String>,
    pub plane_query: Entity<TextInput>,
    pub description: Entity<TextEditor>,
    pub canonical: Entity<TextInput>,
    /// Unpublish and delete also remove pending promotions.
    pub remove_promos: bool,
    /// Showing the preview instead of the editor.
    pub preview: bool,
    /// The Dev.to key being added (Dialog::DevtoKey), and why it was refused.
    pub devto_key: Entity<TextInput>,
    pub key_error: Option<String>,
    /// A post was asked for (from an item's linked posts), so the first
    /// list doesn't open the newest one over it.
    pub asked: bool,
    /// The Leak check: what it found, whether it's scanning, and the
    /// action it just cleared (leak_guard.rs).
    pub leaks: Option<crate::leak_guard::LeakReview>,
    pub leak_scanning: bool,
    pub leak_pass: Option<crate::leak_guard::Pending>,
    _subs: Vec<Subscription>,
}

pub(crate) fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn int_of(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

fn bool_of(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

/// Dev.to tags from what was typed: lowercase letters and digits, comma or
/// space separated, no repeats, at most four.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for t in text.split([',', ' ', '#']) {
        let tag: String = t.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        if !tag.is_empty() && !out.contains(&tag) && out.len() < MAX_TAGS {
            out.push(tag);
        }
    }
    out
}

/// How many `<INSERT IMAGE HERE: …>` placeholders a body has.
pub fn placeholders(body: &str) -> usize {
    body.matches(PLACEHOLDER_OPEN).count()
}

/// The placeholder for an image description, as the editor inserts it
/// (ImageDialog.tsx's placeholderToken): no `<`, `>` or line breaks, so it
/// stays one placeholder. None for an empty description: there's nothing
/// to insert.
pub fn placeholder_for(description: &str) -> Option<String> {
    let d: String = description.chars().filter(|c| !matches!(c, '<' | '>' | '\n' | '\r')).collect();
    let d = d.trim();
    (!d.is_empty()).then(|| format!("{PLACEHOLDER_OPEN} {d}>"))
}

/// Which step a post has reached: 0 local, 1 draft on Dev.to, 2 published,
/// 3 promoted (only while live).
pub fn step(sent: bool, published: bool, promotions: usize) -> usize {
    match (sent, published) {
        (_, true) if promotions > 0 => 3,
        (_, true) => 2,
        (true, false) => 1,
        _ => 0,
    }
}

/// The list row's badge and second line.
pub fn row_status(row: &Value, now: jiff::Timestamp) -> (&'static str, u32, String) {
    let views = int_of(row, "views");
    if bool_of(row, "gone") {
        return ("Gone", t::DANGER, "Missing from Dev.to".into());
    }
    if bool_of(row, "published") {
        let date = str_of(row, "publishedAt").get(..10).unwrap_or("").to_string();
        let views = if views == 1 { "1 view".to_string() } else { format!("{views} views") };
        return ("Published", t::OK, if date.is_empty() { views } else { format!("{date} · {views}") });
    }
    if !bool_of(row, "local") {
        return ("Draft", t::TEXT_DIM, "On Dev.to only".into());
    }
    if int_of(row, "devtoId") != 0 {
        let sent = crate::plane::synced_ago(str_of(row, "sentAt"), now);
        return ("Draft", t::TEXT_DIM, if sent.is_empty() { "On Dev.to".into() } else { format!("On Dev.to · sent {sent}") });
    }
    let edited = crate::plane::synced_ago(str_of(row, "updatedAt"), now);
    ("Draft", t::TEXT_DIM, if edited.is_empty() { "Local only".into() } else { format!("Local only · edited {edited}") })
}

/// The rows a filter and search show.
pub fn shown_rows<'a>(list: &'a Value, filter: Filter, search: &str) -> Vec<&'a Value> {
    let q = search.trim().to_lowercase();
    list.get("posts")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|r| match filter {
                    Filter::All => true,
                    Filter::Drafts => !bool_of(r, "published"),
                    Filter::Published => bool_of(r, "published"),
                })
                .filter(|r| q.is_empty() || str_of(r, "title").to_lowercase().contains(&q))
                .collect()
        })
        .unwrap_or_default()
}

/// Runs `next`, which leads away from the open post, once that post's save
/// (`flush`, if it needed one) has succeeded. None when it failed: `next` is
/// never run, so the caller keeps the post, and its text, open.
async fn after_save<F: Future>(flush: Option<impl Future<Output = Option<Value>>>, next: impl FnOnce() -> F) -> Option<F::Output> {
    if let Some(f) = flush {
        f.await?;
    }
    Some(next().await)
}

pub(crate) fn button(id: impl Into<SharedString>, label: impl Into<SharedString>, primary: bool) -> gpui::Stateful<gpui::Div> {
    use crate::ui::fade;
    let id: SharedString = id.into();
    // Hover fades in and out (ui/fade.rs).
    let h = fade::hover_state(&id);
    let d = div()
        .id(id.clone())
        .on_hover(fade::hover(id))
        .h(px(30.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(t::R_BUTTON))
        .text_size(px(13.))
        .cursor_pointer()
        .child(label.into());
    if primary {
        d.bg(fade::mix(t::TEXT_STRONG, t::TEXT, h)).text_color(rgb(t::BG))
    } else {
        d.border_1()
            .border_color(fade::mix(t::BORDER, t::BORDER_STRONG, h))
            .text_color(rgb(t::TEXT_STRONG))
            .bg(fade::mix_rgba(fade::clear(t::BUTTON_HOVER), rgb(t::BUTTON_HOVER), h))
    }
}

fn tool(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.))
        .min_w(px(26.))
        .px(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(rgb(t::TEXT_MUTED))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(t::BUTTON_HOVER)).text_color(rgb(t::TEXT_STRONG)))
        .child(label)
}

impl Relay {
    /// Builds the view and loads the list the first time Posts opens.
    pub(crate) fn load_posts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.posts.is_some() {
            return;
        }
        let search = cx.new(|cx| TextInput::new("Search posts", cx));
        let image = cx.new(|cx| TextInput::new("architecture diagram", cx));
        let promo_text = cx.new(|cx| TextEditor::new("What do you want to say about it?", cx));
        let promo_due = cx.new(|cx| TextInput::new("2026-12-14 09:00", cx));
        let promo_follow: Vec<Entity<TextEditor>> = (0..2).map(|_| cx.new(|cx| TextEditor::new("A follow-up", cx))).collect();
        let subs = vec![
            cx.subscribe_in(&search, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Changed = ev {
                    cx.notify()
                }
            }),
            cx.subscribe_in(&image, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Submit => this.insert_image(window, cx),
                InputEvent::Cancel => this.close_post_dialog(window, cx),
                InputEvent::Changed => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(&promo_text, window, |this, _, ev: &EditorEvent, window, cx| match ev {
                EditorEvent::Changed => cx.notify(),
                EditorEvent::Cancel => this.close_post_dialog(window, cx),
            }),
            cx.subscribe_in(&promo_due, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Cancel => this.close_post_dialog(window, cx),
                InputEvent::Changed => cx.notify(),
                _ => {}
            }),
        ];
        let mut subs = subs;
        let series_query = cx.new(|cx| TextInput::new("Find or name a series", cx));
        let plane_query = cx.new(|cx| TextInput::new("Search items by key or title", cx));
        let description = cx.new(|cx| TextEditor::new("Short summary for previews and SEO", cx));
        let canonical = cx.new(|cx| TextInput::new("https://… if published elsewhere first", cx));
        subs.push(cx.subscribe_in(&series_query, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.pick_typed_series(window, cx),
            InputEvent::Cancel => this.close_post_dialog(window, cx),
            InputEvent::Changed => cx.notify(),
            _ => {}
        }));
        subs.push(cx.subscribe_in(&plane_query, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Cancel | InputEvent::Submit => this.close_post_dialog(window, cx),
            InputEvent::Changed => cx.notify(),
            _ => {}
        }));
        subs.push(cx.subscribe_in(&description, window, |this, _, ev: &EditorEvent, window, cx| match ev {
            EditorEvent::Changed => cx.notify(),
            EditorEvent::Cancel => this.close_post_dialog(window, cx),
        }));
        subs.push(cx.subscribe_in(&canonical, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.save_details(window, cx),
            InputEvent::Cancel => this.close_post_dialog(window, cx),
            InputEvent::Changed => cx.notify(),
            _ => {}
        }));
        let devto_key = cx.new(|cx| TextInput::new("Paste your Dev.to API key", cx).masked());
        subs.push(cx.subscribe_in(&devto_key, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.save_devto_key(window, cx),
            InputEvent::Cancel => this.close_post_dialog(window, cx),
            InputEvent::Changed => {
                if let Some(v) = this.posts.as_mut() {
                    v.key_error = None;
                }
                cx.notify()
            }
            _ => {}
        }));
        let ship_since = cx.new(|cx| TextInput::new("YYYY-MM-DD", cx));
        let ship_notes = cx.new(|cx| TextEditor::new("What it was like, what you learned, what's next. The draft only says what's here or above.", cx));
        subs.push(cx.subscribe_in(&ship_since, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Submit => this.ship_typed_since(cx),
            InputEvent::Cancel => this.close_post_dialog(window, cx),
            InputEvent::Changed => cx.notify(),
            _ => {}
        }));
        subs.push(cx.subscribe_in(&ship_notes, window, |this, _, ev: &EditorEvent, window, cx| match ev {
            EditorEvent::Changed => cx.notify(),
            EditorEvent::Cancel => this.close_post_dialog(window, cx),
        }));
        for e in &promo_follow {
            subs.push(cx.subscribe_in(e, window, |this, _, ev: &EditorEvent, window, cx| match ev {
                EditorEvent::Changed => cx.notify(),
                EditorEvent::Cancel => this.close_post_dialog(window, cx),
            }));
        }
        self.posts = Some(PostsView {
            list: None,
            syncing: false,
            filter: Filter::All,
            search,
            open: None,
            busy: false,
            dialog: None,
            image,
            promote: None,
            insights: None,
            promotions: None,
            ship: None,
            ship_since,
            ship_notes,
            promo_text,
            promo_due,
            promo_follow,
            series_query,
            series_list: vec![],
            plane_query,
            description,
            canonical,
            remove_promos: true,
            preview: false,
            devto_key,
            key_error: None,
            asked: false,
            leaks: None,
            leak_scanning: false,
            leak_pass: None,
            _subs: subs,
        });
        let Some(core) = self.plane.core.clone() else { return };
        let list = core.call("PostService.List", vec![]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = list.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    match res {
                        Ok(l) => {
                            // The newest local post opens first.
                            let first = l["posts"]
                                .as_array()
                                .and_then(|r| r.iter().find(|r| bool_of(r, "local")))
                                .map(|r| str_of(r, "id").to_string());
                            let mut asked = false;
                            if let Some(v) = this.posts.as_mut() {
                                v.list = Some(l);
                                asked = v.asked || v.open.is_some();
                            }
                            if let Some(id) = first.filter(|_| !asked) {
                                this.open_post(id, window, cx);
                            }
                        }
                        Err(e) => this.toast(format!("Couldn't list posts: {e:#}"), true, true, cx),
                    }
                    this.sync_posts(cx);
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn refresh_post_list(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let list = core.call("PostService.List", vec![]);
        cx.spawn(async move |this, cx| {
            if let Ok(l) = list.await {
                this.update(cx, |this, cx| {
                    this.devto_key_missing = Some(l["noKey"] == true);
                    cx.notify();
                    if let Some(v) = this.posts.as_mut() {
                        v.list = Some(l);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Fetches Dev.to's articles and merges them into the list.
    pub(crate) fn sync_posts(&mut self, cx: &mut Context<Self>) {
        let (Some(core), Some(v)) = (self.plane.core.clone(), self.posts.as_mut()) else { return };
        if v.syncing {
            return;
        }
        v.syncing = true;
        cx.notify();
        let sync = core.call("PostService.Sync", vec![]);
        cx.spawn(async move |this, cx| {
            let res = sync.await;
            this.update(cx, |this, cx| {
                if let Some(v) = this.posts.as_mut() {
                    v.syncing = false;
                }
                match res {
                    Ok(l) => {
                        if let Some(v) = this.posts.as_mut() {
                            v.list = Some(l);
                        }
                    }
                    Err(e) => this.toast(format!("Dev.to sync failed: {e:#}"), true, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Says why the post being left is still open.
    fn kept_unsaved_post(&mut self, cx: &mut Context<Self>) {
        let why = match self.posts.as_ref().and_then(|v| v.open.as_ref()).map(|o| &o.save) {
            Some(Save::Error(e)) => format!(": {e}"),
            _ => String::new(),
        };
        self.toast(format!("Couldn't save this post, so it's still open{why}"), true, true, cx);
    }

    /// Opens a post, saving the open one first. A failed save keeps it open.
    pub(crate) fn open_post(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        if let Some(v) = self.posts.as_mut() {
            v.asked = true;
        }
        let flush = self.save_post(cx);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Some(res) = after_save(flush, || core.call("PostService.Get", vec![json!(id)])).await else {
                this.update(cx, |this, cx| this.kept_unsaved_post(cx)).ok();
                return;
            };
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    match res {
                        Ok(p) => this.show_post(p, window, cx),
                        Err(e) => this.toast(format!("Couldn't open the post: {e:#}"), true, false, cx),
                    }
                    // Opening a Dev.to-only article imports it.
                    this.refresh_post_list(cx);
                })
            })
            .ok();
        })
        .detach();
    }

    fn show_post(&mut self, post: Value, window: &mut Window, cx: &mut Context<Self>) {
        let title = cx.new(|cx| {
            let mut i = TextInput::new("Title", cx).sized(30., 40.);
            i.set_text(str_of(&post, "title").to_string(), cx);
            i
        });
        let tags_text = post["tags"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        let tags = cx.new(|cx| {
            let mut i = TextInput::new("Add up to 4 tags, comma separated", cx);
            i.set_text(tags_text, cx);
            i
        });
        let body = cx.new(|cx| {
            let mut e = TextEditor::new("Write in markdown…", cx);
            e.set_text(str_of(&post, "body").to_string(), cx);
            e
        });
        let body_focus = body.clone();
        let subs = vec![
            cx.subscribe_in(&title, window, move |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Changed => this.post_edited(cx),
                InputEvent::Submit | InputEvent::Down => body_focus.read(cx).focus_handle(cx).focus(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&tags, window, |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Changed = ev {
                    this.post_edited(cx)
                }
            }),
            cx.subscribe_in(&body, window, |this, _, ev: &EditorEvent, window, cx| match ev {
                EditorEvent::Changed => this.post_edited(cx),
                EditorEvent::Cancel => this.focus.focus(window, cx),
            }),
        ];
        let empty = str_of(&post, "title").is_empty();
        if let Some(v) = self.posts.as_mut() {
            v.open = Some(OpenPost { post, title: title.clone(), tags, body: body.clone(), save: Save::Saved, edits: 0, _subs: subs });
        }
        // A new post starts on its title; others on the text.
        if empty {
            title.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            body.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn post_edited(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.posts.as_mut().and_then(|v| v.open.as_mut()) else { return };
        o.save = Save::Dirty;
        o.edits += 1;
        let edits = o.edits;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            this.update(cx, |this, cx| {
                if this.posts.as_ref().and_then(|v| v.open.as_ref()).is_some_and(|o| o.edits == edits)
                    && let Some(f) = this.save_post(cx)
                {
                    cx.spawn(async move |_, _| f.await).detach();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The open post with the editors' text.
    pub(crate) fn edited_post(&self, cx: &Context<Self>) -> Option<Value> {
        let o = self.posts.as_ref()?.open.as_ref()?;
        let mut p = o.post.clone();
        p["title"] = json!(o.title.read(cx).text().trim());
        p["tags"] = json!(parse_tags(o.tags.read(cx).text()));
        p["body"] = json!(o.body.read(cx).text());
        Some(p)
    }

    /// Sends PostService.Save if the open post has anything unsaved (edits,
    /// a save still out, or one that failed): its id, the edit count sent,
    /// and Go's reply.
    fn start_save(&mut self, cx: &mut Context<Self>) -> Option<(String, u64, impl Future<Output = anyhow::Result<Value>> + use<>)> {
        let core = self.plane.core.clone()?;
        let p = self.edited_post(cx)?;
        let o = self.posts.as_mut()?.open.as_mut()?;
        if matches!(o.save, Save::Saved) {
            return None;
        }
        o.save = Save::Saving;
        let id = str_of(&p, "id").to_string();
        let edits = o.edits;
        let call = core.call("PostService.Save", vec![p]);
        cx.notify();
        Some((id, edits, call))
    }

    /// The last save, for quitting. It awaits the reply itself, not through
    /// a gpui task: GPUI blocks the main thread while it waits, so no task
    /// would run.
    pub(crate) fn save_post_on_quit(&mut self, cx: &mut Context<Self>) -> impl Future<Output = ()> + use<> {
        let save = self.start_save(cx);
        async move {
            if let Some((_, _, call)) = save {
                // Nothing left to show a failure in.
                let _ = call.await;
            }
        }
    }

    /// Saves the open post if it changed. The task resolves to the saved
    /// post, or None when saving failed.
    pub(crate) fn save_post(&mut self, cx: &mut Context<Self>) -> Option<gpui::Task<Option<Value>>> {
        let (id, edits, call) = self.start_save(cx)?;
        Some(cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let o = this.posts.as_mut().and_then(|v| v.open.as_mut()).filter(|o| str_of(&o.post, "id") == id);
                let out = match res {
                    Ok(saved) => {
                        if let Some(o) = o {
                            // Keep typing made while the save was out: take
                            // only what Go set.
                            o.post["updatedAt"] = saved["updatedAt"].clone();
                            o.post["title"] = saved["title"].clone();
                            o.post["tags"] = saved["tags"].clone();
                            o.post["body"] = saved["body"].clone();
                            if o.edits == edits {
                                o.save = Save::Saved;
                            }
                        }
                        Some(saved)
                    }
                    Err(e) => {
                        if let Some(o) = o {
                            o.save = Save::Error(format!("{e:#}"));
                        }
                        None
                    }
                };
                this.refresh_post_list(cx);
                cx.notify();
                out
            })
            .ok()
            .flatten()
        }))
    }

    pub(crate) fn new_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let flush = self.save_post(cx);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Some(res) = after_save(flush, || core.call("PostService.Create", vec![])).await else {
                this.update(cx, |this, cx| this.kept_unsaved_post(cx)).ok();
                return;
            };
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    match res {
                        Ok(p) => this.show_post(p, window, cx),
                        Err(e) => this.toast(format!("Couldn't create a post: {e:#}"), true, false, cx),
                    }
                    this.refresh_post_list(cx);
                })
            })
            .ok();
        })
        .detach();
    }

    /// Sends the post as an unpublished draft (or updates the draft or the
    /// live article). Edits on Dev.to since the last send hold it, unless
    /// `overwrite`.
    pub(crate) fn send_post(&mut self, overwrite: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(p) = self.edited_post(cx) else { return };
        if str_of(&p, "title").is_empty() {
            self.toast("Add a title first", true, false, cx);
            return;
        }
        if self.posts.as_ref().is_some_and(|v| v.busy) || !self.leak_cleared(crate::leak_guard::Pending::Send { overwrite }, window, cx) {
            return;
        }
        let Some(v) = self.posts.as_mut() else { return };
        if v.busy {
            return;
        }
        v.busy = true;
        v.dialog = None;
        let was_published = self.post_row(cx).is_some_and(|r| bool_of(&r, "published"));
        let was_sent = int_of(&p, "devtoId") != 0;
        let images = placeholders(str_of(&p, "body"));
        let id = str_of(&p, "id").to_string();
        let flush = self.save_post(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Some(f) = flush
                && f.await.is_none()
            {
                this.update(cx, |this, cx| {
                    if let Some(v) = this.posts.as_mut() {
                        v.busy = false;
                    }
                    cx.notify();
                })
                .ok();
                return;
            }
            let res = core.call("PostService.Send", vec![json!(id), json!(overwrite)]).await;
            this.update(cx, |this, cx| {
                let Some(v) = this.posts.as_mut() else { return };
                v.busy = false;
                match res {
                    Ok(r) if !r["drift"].is_null() => v.dialog = Some(Dialog::Drift(r["drift"].clone())),
                    Ok(r) => {
                        let sent = &r["post"];
                        if let Some(o) = v.open.as_mut().filter(|o| str_of(&o.post, "id") == id) {
                            for k in ["devtoId", "devtoUrl", "sentAt", "devtoHash", "updatedAt"] {
                                o.post[k] = sent[k].clone();
                            }
                        }
                        let url = str_of(sent, "devtoUrl").to_string();
                        let todo = match images {
                            0 => "the cover".to_string(),
                            1 => "1 image and the cover".to_string(),
                            n => format!("{n} images and the cover"),
                        };
                        let text = if was_published {
                            "Article updated on Dev.to.".to_string()
                        } else if was_sent {
                            format!("Draft updated on Dev.to. Add {todo} there, then publish.")
                        } else {
                            format!("Draft created on Dev.to, unpublished. Add {todo} there, then publish.")
                        };
                        if url.is_empty() {
                            this.toast(text, false, false, cx);
                        } else {
                            this.toasts.tell(text, Action::OpenUrl(url), Instant::now());
                        }
                        this.refresh_post_list(cx);
                    }
                    Err(e) => this.toast(format!("Couldn't send to Dev.to: {e:#}"), true, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Publishes the draft on Dev.to, after the user confirmed.
    pub(crate) fn publish_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        if self.posts.as_ref().is_some_and(|v| v.busy) || !self.leak_cleared(crate::leak_guard::Pending::Publish, window, cx) {
            return;
        }
        let Some(v) = self.posts.as_mut() else { return };
        let Some(id) = v.open.as_ref().map(|o| str_of(&o.post, "id").to_string()) else { return };
        if v.busy {
            return;
        }
        v.busy = true;
        cx.notify();
        let call = core.call("PostService.Publish", vec![json!(id)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                let Some(v) = this.posts.as_mut() else { return };
                v.busy = false;
                v.dialog = None;
                match res {
                    Ok(p) => {
                        if let Some(o) = v.open.as_mut().filter(|o| str_of(&o.post, "id") == id) {
                            o.post["devtoUrl"] = p["devtoUrl"].clone();
                        }
                        let url = str_of(&p, "devtoUrl").to_string();
                        this.toasts.tell("Published on Dev.to.", Action::OpenUrl(url), Instant::now());
                        this.sync_posts(cx);
                    }
                    Err(e) => this.toast(format!("Couldn't publish: {e:#}"), true, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks Dev.to whether its copy was edited since the last send.
    fn review_drift(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(id) = self.posts.as_ref().and_then(|v| v.open.as_ref()).map(|o| str_of(&o.post, "id").to_string()) else { return };
        let call = core.call("PostService.Drift", vec![json!(id)]);
        cx.spawn(async move |this, cx| {
            let res = call.await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(d) if d.is_null() => {
                        this.toast("Dev.to matches Relay", false, false, cx);
                        this.refresh_post_list(cx);
                    }
                    Ok(d) => {
                        if let Some(v) = this.posts.as_mut() {
                            v.dialog = Some(Dialog::Drift(d));
                        }
                    }
                    Err(e) => this.toast(format!("Couldn't check Dev.to: {e:#}"), true, false, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Replaces Relay's copy with Dev.to's.
    fn pull_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(id) = self.posts.as_ref().and_then(|v| v.open.as_ref()).map(|o| str_of(&o.post, "id").to_string()) else { return };
        let call = core.call("PostService.PullDevto", vec![json!(id)]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    if let Some(v) = this.posts.as_mut() {
                        v.dialog = None;
                    }
                    match res {
                        Ok(p) => {
                            this.show_post(p, window, cx);
                            this.toast("Took Dev.to's version", false, false, cx);
                        }
                        Err(e) => this.toast(format!("Couldn't load Dev.to's copy: {e:#}"), true, false, cx),
                    }
                    this.refresh_post_list(cx);
                })
            })
            .ok();
        })
        .detach();
    }

    /// Deletes the local file, after the user confirmed. A Dev.to article
    /// stays as it is.
    fn delete_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut() else { return };
        v.dialog = None;
        let Some(o) = v.open.take() else { return };
        let id = str_of(&o.post, "id").to_string();
        let sent = int_of(&o.post, "devtoId") != 0;
        let call = core.call("PostService.Delete", vec![json!(id)]);
        let handle = window.window_handle();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    match res {
                        Ok(_) => {
                            let msg = if sent { "Post deleted. Only the local copy: the Dev.to article is not affected." } else { "Post deleted." };
                            this.toast(msg, false, false, cx);
                            let next = this
                                .posts
                                .as_ref()
                                .and_then(|v| v.list.as_ref())
                                .and_then(|l| l["posts"].as_array())
                                .and_then(|r| r.iter().find(|r| bool_of(r, "local") && str_of(r, "id") != id))
                                .map(|r| str_of(r, "id").to_string());
                            if let Some(n) = next {
                                this.open_post(n, window, cx);
                            }
                        }
                        Err(e) => this.toast(format!("Couldn't delete the post: {e:#}"), true, true, cx),
                    }
                    this.refresh_post_list(cx);
                })
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn open_post_dialog(&mut self, d: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        let input = match d {
            Dialog::Image => Some(v.image.clone()),
            Dialog::DevtoKey => Some(v.devto_key.clone()),
            _ => None,
        };
        if matches!(d, Dialog::Unpublish | Dialog::DevtoDelete { .. }) {
            v.remove_promos = true;
        }
        v.key_error = None;
        v.dialog = Some(d);
        if let Some(input) = input {
            input.update(cx, |i, cx| i.set_text("", cx));
            input.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            // The frame takes keys, so Escape closes the dialog.
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_post_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        v.dialog = None;
        v.promote = None;
        v.insights = None;
        v.promotions = None;
        v.ship = None;
        if let Some(o) = &v.open {
            o.body.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn post_dialog_open(&self) -> bool {
        self.posts.as_ref().is_some_and(|v| v.dialog.is_some())
    }

    fn insert_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_ref() else { return };
        let Some(token) = placeholder_for(v.image.read(cx).text()) else { return };
        let Some(body) = v.open.as_ref().map(|o| o.body.clone()) else { return };
        self.close_post_dialog(window, cx);
        body.update(cx, |e, cx| e.insert(&token, window, cx));
    }

    /// The open post's row in the list (published, gone, views…).
    fn post_row(&self, _cx: &Context<Self>) -> Option<Value> {
        let v = self.posts.as_ref()?;
        let id = str_of(&v.open.as_ref()?.post, "id");
        v.list.as_ref()?["posts"].as_array()?.iter().find(|r| str_of(r, "id") == id).cloned()
    }

    // Drawing.

    pub(crate) fn posts_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.plane.core.is_none() {
            return self.placeholder("Posts", "relay-core").into_any_element();
        }
        let Some(v) = &self.posts else { return div().into_any_element() };
        div()
            .size_full()
            .flex()
            .relative()
            .child(self.posts_sidebar(v, cx))
            .child(self.post_main(v, cx))
            .children(self.post_dialog(v, cx))
            .into_any_element()
    }

    fn posts_sidebar(&self, v: &PostsView, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let now = jiff::Timestamp::now();
        let active = v.open.as_ref().map(|o| str_of(&o.post, "id").to_string());
        let list = v.list.clone().unwrap_or(json!({"posts": []}));
        let all = shown_rows(&list, Filter::All, "").len();
        let drafts = shown_rows(&list, Filter::Drafts, "").len();
        let published = all - drafts;
        let search = v.search.read(cx).text().to_string();
        let rows: Vec<Value> = shown_rows(&list, v.filter, &search).into_iter().cloned().collect();
        let seg = |f: Filter, label: &'static str, n: usize, cx: &mut Context<Self>| {
            let on = v.filter == f;
            div()
                .id(label)
                .flex_1()
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded(px(5.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(t::BG)).text_color(rgb(t::TEXT_STRONG)))
                .when(!on, |d| d.text_color(rgb(t::TEXT_MUTED)))
                .child(label)
                .child(div().text_color(rgb(t::TEXT_DIM)).child(n.to_string()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(v) = this.posts.as_mut() {
                        v.filter = f;
                    }
                    cx.notify();
                }))
        };
        let synced = crate::plane::synced_ago(str_of(&list, "syncedAt"), now);
        let no_key = bool_of(&list, "noKey");
        let footer = if no_key {
            ("No Dev.to key".to_string(), t::WARN)
        } else if !str_of(&list, "error").is_empty() {
            (format!("Dev.to sync failed: {}", str_of(&list, "error")), t::DANGER)
        } else if v.syncing {
            ("Syncing with Dev.to…".to_string(), t::TEXT_DIM)
        } else if synced.is_empty() {
            ("Not synced with Dev.to yet".to_string(), t::TEXT_DIM)
        } else {
            (format!("Synced with Dev.to · {synced}"), t::TEXT_DIM)
        };
        div()
            .w(px(280.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(t::HAIRLINE))
            .bg(rgb(t::SIDEBAR))
            .child(
                div()
                    .px(px(14.))
                    .pt(px(14.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(15.)).text_color(rgb(t::TEXT_STRONG)).child("Posts"))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(button("ship", "Ship", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_ship(vec![], window, cx))))
                            .child(button("new-post", "New post", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_post(window, cx)))),
                    ),
            )
            .child(
                div()
                    .mx(px(14.))
                    .mt(px(12.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(t::R_BUTTON))
                    .border_1()
                    .border_color(rgb(t::BORDER))
                    .child(v.search.clone()),
            )
            .child(
                div()
                    .mx(px(14.))
                    .mt(px(10.))
                    .p(px(3.))
                    .flex()
                    .gap(px(2.))
                    .rounded(px(t::R_BUTTON))
                    .bg(rgb(t::BORDER))
                    .child(seg(Filter::All, "All", all, cx))
                    .child(seg(Filter::Drafts, "Drafts", drafts, cx))
                    .child(seg(Filter::Published, "Published", published, cx)),
            )
            .child(
                div().id("post-rows").flex_1().min_h_0().overflow_y_scroll().mt(px(10.)).px(px(8.)).children(rows.into_iter().map(|r| {
                    let id = str_of(&r, "id").to_string();
                    let on = active.as_deref() == Some(id.as_str());
                    let (badge, color, sub) = row_status(&r, now);
                    let title = match str_of(&r, "title") {
                        "" => "Untitled post".to_string(),
                        t => t.to_string(),
                    };
                    div()
                        .id(SharedString::from(format!("post-{id}")))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(t::R_BUTTON))
                        .cursor_pointer()
                        .when(on, |d| d.bg(rgb(t::NAV_ACTIVE)))
                        .when(!on, |d| d.hover(|d| d.bg(rgb(t::NAV_HOVER))))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex_1().min_w_0().truncate().text_color(rgb(if on { t::TEXT_STRONG } else { t::TEXT })).child(title))
                                .child(div().text_size(px(11.)).text_color(rgb(color)).child(badge)),
                        )
                        .child(div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).truncate().child(sub))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_post(id.clone(), window, cx)))
                })),
            )
            .child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(rgb(t::HAIRLINE))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("posts-sync")
                            .font(t::icon_font())
                            .text_color(rgb(t::TEXT_MUTED))
                            .cursor_pointer()
                            .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                            .child(icon::SYNC)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sync_posts(cx))),
                    )
                    .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(rgb(footer.1)).truncate().child(footer.0))
                    .when(no_key, |d| {
                        d.child(
                            button("devto-add-key", "Add key", true)
                                .flex_none()
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_post_dialog(Dialog::DevtoKey, window, cx))),
                        )
                    }),
            )
    }

    /// Saves the Dev.to key (relay-core checks it with Dev.to first), then
    /// syncs.
    fn save_devto_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(v) = self.posts.as_mut().filter(|v| !v.busy) else { return };
        let key = v.devto_key.read(cx).text().trim().to_string();
        if key.is_empty() {
            return;
        }
        v.busy = true;
        v.key_error = None;
        cx.notify();
        let call = core.call("SettingsService.SaveDevtoKey", vec![json!(key)]);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    let Some(v) = this.posts.as_mut() else { return };
                    v.busy = false;
                    match res {
                        Ok(s) if s["devtoKeySet"] == true => {
                            v.devto_key.update(cx, |i, cx| i.set_text("", cx));
                            this.close_post_dialog(window, cx);
                            // Settings shows the key as saved next time it opens.
                            this.settings = None;
                            this.sync_posts(cx);
                        }
                        Ok(_) => v.key_error = Some("Dev.to didn't take that key.".into()),
                        Err(e) => v.key_error = Some(format!("{e:#}")),
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    fn post_main(&self, v: &PostsView, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(o) = &v.open else {
            return div()
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .child(div().text_color(rgb(t::TEXT_MUTED)).child("Pick a post on the left, or start a new one."))
                .child(button("empty-new-post", "New post", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_post(window, cx))))
                .into_any_element();
        };
        let row = self.post_row(cx);
        let published = row.as_ref().is_some_and(|r| bool_of(r, "published"));
        let gone = row.as_ref().is_some_and(|r| bool_of(r, "gone"));
        let remote_changed = row.as_ref().is_some_and(|r| bool_of(r, "remoteChanged"));
        let sent = int_of(&o.post, "devtoId") != 0;
        let url = row.as_ref().map(|r| str_of(r, "url").to_string()).filter(|u| !u.is_empty()).unwrap_or_else(|| str_of(&o.post, "devtoUrl").to_string());
        let promotions = o.post["promotions"].as_array().map_or(0, Vec::len);
        let body_text = o.body.read(cx).text().to_string();
        let images = placeholders(&body_text);
        let title = o.title.read(cx).text().trim().to_string();

        let header = div()
            .h(px(52.))
            .flex_none()
            .px(px(24.))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(rgb(t::HAIRLINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(t::TEXT_MUTED))
                    .child(format!("Posts  /  {}", if title.is_empty() { "Untitled post" } else { &title })),
            )
            .child(
                button("toggle-preview", if v.preview { "Edit" } else { "Preview" }, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(v) = this.posts.as_mut() {
                        v.preview = !v.preview;
                    }
                    cx.notify();
                })),
            )
            .when(sent && !gone && !url.is_empty(), |d| {
                let url = url.clone();
                d.child(button("open-devto", "Open on Dev.to", false).on_click(move |_, _, cx| cx.open_url(&url)))
            });

        let banner = if gone {
            Some(
                div()
                    .px(px(24.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(13.))
                    .bg(rgba(0xf8717112))
                    .text_color(rgb(0xfca5a5))
                    .child(div().flex_1().child("This article is missing from Dev.to, most likely deleted there."))
                    .child(button("gone-unlink", "Keep as a local draft", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.unlink_post(cx))))
                    .child(
                        button("gone-delete", "Delete Relay's copy", false)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_post_dialog(Dialog::Delete, window, cx))),
                    )
                    .into_any_element(),
            )
        } else if remote_changed {
            Some(
                div()
                    .px(px(24.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(13.))
                    .bg(rgba(0xf59e0b10))
                    .text_color(rgb(0xfbbf24))
                    .child(div().flex_1().child("Edited on Dev.to since you last sent it. Sending will ask before replacing those changes."))
                    .child(button("review-drift", "Review changes", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.review_drift(cx))))
                    .into_any_element(),
            )
        } else {
            None
        };

        let steps = ["Local", "Draft on Dev.to", "Published", "Promoted"];
        let at = step(sent, published, promotions);
        let steps_row = div().flex().gap(px(16.)).text_size(px(12.)).children(steps.iter().enumerate().map(|(i, label)| {
            let reached = i <= at;
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(rgb(if reached { t::TEXT_MUTED } else { 0x52525b }))
                .child(div().text_color(rgb(if reached { 0x4ade80 } else { 0x52525b })).child(if reached { "✓" } else { "•" }))
                .child(label.to_string())
        }));

        let editor = o.body.clone();
        let toolbar_btn = |id: &'static str, label: &'static str, before: &'static str, after: &'static str, cx: &mut Context<Self>| {
            let e = editor.clone();
            tool(id, label).on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                e.update(cx, |e, cx| {
                    e.wrap(before, after, window, cx);
                    e.focus(window, cx);
                })
            }))
        };
        let line_btn = |id: &'static str, label: &'static str, prefix: &'static str, cx: &mut Context<Self>| {
            let e = editor.clone();
            tool(id, label).on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                e.update(cx, |e, cx| {
                    e.prefix_line(prefix, window, cx);
                    e.focus(window, cx);
                })
            }))
        };
        let sep = || div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(rgb(t::BORDER));
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .py(px(6.))
            .border_b_1()
            .border_color(rgb(t::HAIRLINE))
            .child(toolbar_btn("md-bold", "B", "**", "**", cx))
            .child(toolbar_btn("md-italic", "I", "_", "_", cx))
            .child(toolbar_btn("md-link", "Link", "[", "](https://)", cx))
            .child(sep())
            .child(line_btn("md-ol", "1.", "1. ", cx))
            .child(line_btn("md-ul", "•", "- ", cx))
            .child(line_btn("md-h", "H", "## ", cx))
            .child(line_btn("md-quote", "❝", "> ", cx))
            .child(sep())
            .child(toolbar_btn("md-code", "`code`", "`", "`", cx))
            .child(toolbar_btn("md-fence", "```", "\n```\n", "\n```\n", cx))
            .child(sep())
            .child(
                tool("md-image", "Insert image placeholder")
                    .text_color(rgb(t::WARN))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_post_dialog(Dialog::Image, window, cx))),
            );

        let save = match &o.save {
            Save::Saved => ("● Saved locally".to_string(), t::TEXT_DIM),
            Save::Dirty => ("● Edited".to_string(), t::TEXT_DIM),
            Save::Saving => ("● Saving…".to_string(), t::TEXT_DIM),
            Save::Error(e) => (format!("Couldn't save: {e}"), t::DANGER),
        };
        let busy = v.busy;
        let mut footer = div()
            .min_h(px(52.))
            .flex_none()
            .px(px(24.))
            .py(px(10.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(14.))
            .gap_y(px(8.))
            .border_t_1()
            .border_color(rgb(t::HAIRLINE))
            .text_size(px(13.))
            .child(div().text_color(rgb(save.1)).child(save.0))
            .when(!published, |d| {
                let todo = match images {
                    0 => "Cover to add on Dev.to".to_string(),
                    1 => "1 image + cover to add on Dev.to".to_string(),
                    n => format!("{n} images + cover to add on Dev.to"),
                };
                d.child(div().text_color(rgb(0xfbbf24)).child(todo))
            });
        let promoted = o.post["promotions"].as_array().map_or(0, Vec::len);
        if promoted > 0 && !gone {
            footer = footer.child(
                div()
                    .id("post-promotions")
                    .cursor_pointer()
                    .text_color(rgb(t::TEXT_MUTED))
                    .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                    .child(crate::promotions_view::promoted_label(promoted))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_promotions(window, cx))),
            );
        }
        let mut actions = div().ml_auto().flex().items_center().gap(px(10.));
        if !gone {
            if sent {
                actions = actions
                    .when(published, |d| {
                        d.child(button("unpublish-post", "Unpublish…", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_post_dialog(Dialog::Unpublish, window, cx)
                        })))
                    })
                    .child(button("devto-delete", "Delete from Dev.to…", false).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_post_dialog(Dialog::DevtoDelete { published }, window, cx)
                    })))
                    .child(
                        button("send-post", if busy { "Sending…" } else if published { "Update article" } else { "Update draft" }, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.send_post(false, window, cx))),
                    )
                    .when(published, |d| {
                        d.child(button("post-insights", "Insights", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_insights(window, cx)
                        })))
                    })
                    .when(published && !url.is_empty(), |d| {
                        let url = url.clone();
                        d.child(button("promote-post", "Promote on LinkedIn", true).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.open_promote(url.clone(), window, cx)
                        })))
                    })
                    .when(!published, |d| {
                        d.child(button("publish-post", "Publish", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_post_dialog(Dialog::Publish, window, cx)
                        })))
                    });
            } else {
                actions = actions
                    .child(
                        button("delete-post", "Delete draft", false)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_post_dialog(Dialog::Delete, window, cx))),
                    )
                    .child(div().text_color(rgb(t::TEXT_DIM)).child("Creates an unpublished draft"))
                    .child(
                        button("send-post", if busy { "Sending…" } else { "Send to Dev.to" }, true)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.send_post(false, window, cx))),
                    );
            }
        }
        footer = footer.child(actions);

        let column = div()
            .w_full()
            .max_w(px(860.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(18.))
            .child(steps_row)
            .child(
                div()
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .self_start()
                    .rounded(px(t::R_BUTTON))
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(t::BORDER_STRONG))
                    .text_size(px(13.))
                    .text_color(rgb(t::TEXT_MUTED))
                    .child("Cover image: add on Dev.to"),
            )
            .child(o.title.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_color(rgb(t::TEXT_DIM)).text_size(px(13.)).child("Tags"))
                    .child(div().flex_1().child(o.tags.clone())),
            )
            .child(self.meta_row(&o.post, cx))
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(o.body.clone()));
        let column = if v.preview {
            let tags = parse_tags(o.tags.read(cx).text());
            div().w_full().max_w(px(860.)).h_full().pt(px(18.)).child(self.preview_view(&title, &tags, &body_text, cx))
        } else {
            column
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .children(banner)
            .child(div().flex_1().min_h_0().px(px(24.)).flex().justify_center().child(column))
            .child(footer)
            .into_any_element()
    }

    fn post_dialog(&self, v: &PostsView, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let d = v.dialog.as_ref()?;
        if matches!(d, Dialog::Series | Dialog::AiUse | Dialog::PlaneLinks | Dialog::Details | Dialog::Unpublish | Dialog::DevtoDelete { .. }) {
            return self.meta_dialog(d, cx);
        }
        let (title, text, actions): (&str, String, gpui::Div) = match d {
            Dialog::Promote => return self.promote_dialog(cx),
            Dialog::Insights => return self.insights_dialog(cx),
            Dialog::Promotions => return self.promotions_dialog(cx),
            Dialog::Ship => return self.ship_dialog(cx),
            Dialog::Leaks => return self.leak_dialog(cx),
            Dialog::DevtoKey => {
                let ready = !v.devto_key.read(cx).text().trim().is_empty() && !v.busy;
                return Some(self.dialog_frame(
                    "Add your Dev.to key",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .text_color(rgb(t::TEXT_MUTED))
                                .child(
                                    div()
                                        .id("devto-key-link")
                                        .cursor_pointer()
                                        .text_color(rgb(0x93c5fd))
                                        .child("1. Open Dev.to → Settings → Extensions.")
                                        .on_click(|_, _, cx| cx.open_url(crate::guide_view::DEVTO_KEYS)),
                                )
                                .child("2. Under DEV Community API Keys, give it a name (e.g. Relay) and click Generate API Key.")
                                .child("3. Paste it here. Relay checks it with Dev.to, then keeps it in your keychain."),
                        )
                        .child(div().px(px(10.)).py(px(7.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).child(v.devto_key.clone()))
                        .when_some(v.key_error.clone(), |d, e| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e)))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button("devto-key-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
                                .child(
                                    button("devto-key-save", if v.busy { "Checking…" } else { "Save key" }, ready)
                                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.save_devto_key(window, cx))),
                                ),
                        ),
                ));
            }
            Dialog::Series | Dialog::AiUse | Dialog::PlaneLinks | Dialog::Details | Dialog::Unpublish | Dialog::DevtoDelete { .. } => return None,
            Dialog::Publish => (
                "Publish on Dev.to?",
                "This makes the article public right away, exactly as it stands on Dev.to. Use Update draft first if you have changes in Relay you want included.".into(),
                div()
                    .child(button("publish-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
                    .child(
                        button("publish-confirm", if v.busy { "Publishing…" } else { "Publish" }, true)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.publish_post(window, cx))),
                    ),
            ),
            Dialog::Delete => (
                "Delete this post?",
                "Relay deletes its local copy. This can't be undone.".into(),
                div()
                    .child(button("delete-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
                    .child(button("delete-confirm", "Delete", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.delete_post(window, cx)))),
            ),
            Dialog::Drift(d) => {
                let what = [("Title", "the title"), ("Body", "the text")]
                    .iter()
                    .filter(|(k, _)| str_of(d, &format!("remote{k}")) != str_of(d, &format!("local{k}")))
                    .map(|(_, w)| *w)
                    .collect::<Vec<_>>();
                let what = if what.is_empty() { "the article".to_string() } else { what.join(" and ") };
                (
                    "Edited on Dev.to",
                    format!("Someone changed {what} on Dev.to since Relay last sent it. Take Dev.to's version into Relay, or replace it with Relay's."),
                    div()
                        .child(button("drift-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
                        .child(button("drift-pull", "Take Dev.to's version", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.pull_post(window, cx))))
                        .child(button("drift-overwrite", "Replace with Relay's", true).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.send_post(true, window, cx)))),
                )
            }
            Dialog::Image => {
                let token = placeholder_for(v.image.read(cx).text());
                let ready = token.is_some();
                let token = token.unwrap_or_else(|| format!("{PLACEHOLDER_OPEN} …>"));
                return Some(self.dialog_frame(
                    "Insert image placeholder",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(div().text_color(rgb(t::TEXT_MUTED)).child("Describe the image. You'll swap it for the real one when you finish the draft on Dev.to."))
                        .child(div().px(px(10.)).py(px(7.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).child(v.image.clone()))
                        .child(div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("Inserts at cursor"))
                        .child(div().font_family(crate::ui::editor::FONT_FAMILY).text_size(px(12.)).text_color(rgb(t::WARN)).child(token))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button("image-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
                                .child(button("image-insert", "Insert", ready).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.insert_image(window, cx)))),
                        ),
                ));
            }
        };
        Some(self.dialog_frame(
            title,
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(div().text_color(rgb(t::TEXT_MUTED)).child(text))
                .child(actions.flex().justify_end().gap(px(8.))),
        ))
    }

    fn dialog_frame(&self, title: &str, body: gpui::Div) -> gpui::AnyElement {
        self.dialog_frame_w(title, 460., body)
    }

    pub(crate) fn dialog_frame_w(&self, title: &str, width: f32, body: gpui::Div) -> gpui::AnyElement {
        div()
            .absolute()
            .inset_0()
            .bg(rgba(0x00000099))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("post-dialog")
                    .w(px(width))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .rounded(px(t::R_DIALOG))
                    .border_1()
                    .border_color(rgb(t::BORDER))
                    .bg(rgb(t::POPOVER))
                    .occlude()
                    .child(div().text_size(px(16.)).text_color(rgb(t::TEXT_STRONG)).child(title.to_string()))
                    .child(body),
            )
            // The backdrop fades in and the dialog rises into place.
            .with_animation(
                SharedString::from(format!("dialog-{title}")),
                gpui::Animation::new(std::time::Duration::from_millis(180)).with_easing(gpui::ease_out_quint()),
                |d, v| d.opacity(v).pt(px(16. * (1. - v))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    async fn a_failed_save_stops_what_would_replace_the_post() {
        let ran = std::cell::Cell::new(0);
        let next = || {
            ran.set(ran.get() + 1);
            std::future::ready("next")
        };
        let failed = Some(std::future::ready(None));
        assert_eq!(after_save(failed, next).await, None);
        assert_eq!(ran.get(), 0, "Get or Create mustn't be sent");

        let saved = Some(std::future::ready(Some(json!({}))));
        assert_eq!(after_save(saved, next).await, Some("next"));
        let clean: Option<std::future::Ready<Option<Value>>> = None;
        assert_eq!(after_save(clean, next).await, Some("next"));
        assert_eq!(ran.get(), 2);
    }

    #[test]
    fn tags_from_typing() {
        assert_eq!(parse_tags("Rust, gpui #WebDev go-lang"), ["rust", "gpui", "webdev", "golang"]);
        assert_eq!(parse_tags("a, b, c, d, e"), ["a", "b", "c", "d"]);
        assert_eq!(parse_tags("rust, rust,, "), ["rust"]);
        assert!(parse_tags("").is_empty());
    }

    #[test]
    fn placeholders_count_and_insert() {
        assert_eq!(placeholder_for(" a diagram ").unwrap(), "<INSERT IMAGE HERE: a diagram>");
        assert_eq!(placeholder_for("x > y\nz <b>").unwrap(), "<INSERT IMAGE HERE: x  yz b>");
        assert_eq!(placeholder_for(" <> \n"), None, "nothing to insert");
        assert_eq!(placeholders(&placeholder_for("a <nested> one").unwrap()), 1);
        assert_eq!(placeholders("a <INSERT IMAGE HERE: x> b <INSERT IMAGE HERE: y>"), 2);
    }

    #[test]
    fn steps_and_rows() {
        assert_eq!(step(false, false, 0), 0);
        assert_eq!(step(true, false, 2), 1);
        assert_eq!(step(true, true, 0), 2);
        assert_eq!(step(true, true, 1), 3);
        let now: jiff::Timestamp = "2026-12-13T12:00:00Z".parse().unwrap();
        let local = json!({"local": true, "devtoId": 0, "updatedAt": "2026-12-13T11:58:00Z"});
        assert_eq!(row_status(&local, now), ("Draft", t::TEXT_DIM, "Local only · edited 2m ago".into()));
        let live = json!({"local": true, "devtoId": 7, "published": true, "publishedAt": "2026-10-09T08:00:00Z", "views": 1200});
        assert_eq!(row_status(&live, now).2, "2026-10-09 · 1200 views");
        assert_eq!(row_status(&json!({"gone": true}), now).0, "Gone");
        let list = json!({"posts": [
            {"id": "a", "title": "Rust plugins", "published": true},
            {"id": "b", "title": "Go notes", "published": false},
        ]});
        assert_eq!(shown_rows(&list, Filter::Drafts, "").len(), 1);
        assert_eq!(shown_rows(&list, Filter::All, "RUST")[0]["id"], "a");
    }
}
