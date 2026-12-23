//! Ship (frontend/src/views/editor/ShipLogDialog.tsx): a post about what you
//! finished in a date range, from completed Plane items and, if you pick a
//! repository, its commit subjects. You choose what goes in; the model
//! drafts an article (a new local post) or a short post for the Buffer
//! composer. ShipLogService (the Plane plugin, or relay-core) leaves out
//! lockable projects and modules, re-reads the kept items by ID, and sends
//! the model titles and subjects only. The folder is picked here, since the
//! plugin has no window; it only remembers it. Never log notes or drafts.

use std::collections::HashSet;

use gpui::{ClickEvent, Context, SharedString, Window, div, prelude::*, px, rgb};
use jiff::{Timestamp, Zoned, civil::Date, tz::TimeZone};
use serde_json::{Value, json};

use crate::Relay;
use crate::posts_view::{Dialog, button, str_of};
use crate::theme as t;

/// The quick ranges, in days back from today.
pub const RANGES: [i64; 3] = [7, 14, 30];

/// Buffer's per-network limits (PostPreview.tsx LIMITS).
pub fn service_limit(service: &str) -> Option<usize> {
    Some(match service {
        "twitter" => 280,
        "bluesky" => 300,
        "threads" | "mastodon" => 500,
        "linkedin" => 3000,
        "facebook" => 63206,
        "googlebusiness" => 1500,
        _ => return None,
    })
}

/// Channels a text-only post can go to (ComposeDialog.tsx `unusable`).
pub fn usable(c: &Value) -> bool {
    c["isDisconnected"] != true && c["isLocked"] != true && !matches!(str_of(c, "service"), "instagram" | "tiktok" | "youtube" | "pinterest")
}

/// The strictest limit among usable channels, so one post fits them all.
pub fn strictest_limit(channels: &[Value]) -> usize {
    channels.iter().filter(|c| usable(c)).filter_map(|c| service_limit(str_of(c, "service"))).min().unwrap_or(3000)
}

/// The date `days` before `today`, as the Since field shows it.
pub fn days_ago(today: Date, days: i64) -> String {
    today.checked_sub(jiff::Span::new().days(days)).unwrap_or(today).to_string()
}

/// A typed YYYY-MM-DD as the start of that local day, in RFC 3339 (UTC).
pub fn since_rfc3339(day: &str, tz: &TimeZone) -> Result<String, String> {
    let date: Date = day.trim().parse().map_err(|_| "Type the date as YYYY-MM-DD".to_string())?;
    let at = date.to_zoned(tz.clone()).map_err(|_| "That date doesn't exist here".to_string())?;
    Ok(at.timestamp().to_string())
}

/// What goes in: the IDs and hashes still ticked.
pub fn kept(material: &Value, drop_items: &HashSet<String>, drop_commits: &HashSet<String>) -> (Vec<String>, Vec<String>) {
    let ids = material["items"].as_array().into_iter().flatten().map(|i| str_of(i, "id").to_string()).filter(|id| !drop_items.contains(id)).collect();
    let hashes =
        material["commits"].as_array().into_iter().flatten().map(|c| str_of(c, "hash").to_string()).filter(|h| !drop_commits.contains(h)).collect();
    (ids, hashes)
}

/// Items to untick at first: with `only` (Attention's list), all others.
pub fn initial_drops(material: &Value, only: &[String]) -> HashSet<String> {
    if only.is_empty() {
        return HashSet::new();
    }
    material["items"].as_array().into_iter().flatten().map(|i| str_of(i, "id").to_string()).filter(|id| !only.contains(id)).collect()
}

/// "Dec 14" from an RFC 3339 time or a YYYY-MM-DD date.
pub fn short_day(s: &str) -> String {
    let date = s.parse::<Timestamp>().map(|t| t.to_zoned(TimeZone::system()).date()).ok().or_else(|| s.get(..10).and_then(|d| d.parse::<Date>().ok()));
    date.map(|d| d.strftime("%b %-d").to_string()).unwrap_or_default()
}

pub struct Ship {
    /// Item IDs to keep at first; the rest start unticked.
    pub only: Vec<String>,
    /// ShipLogService.Projects: id, name, source.
    pub projects: Vec<Value>,
    /// Project IDs to read; None until Projects answers.
    pub picked: Option<Vec<String>>,
    /// YYYY-MM-DD, the local day the range starts.
    pub since: String,
    pub repo: String,
    pub material: Option<Value>,
    pub finding: bool,
    /// Bumped per change, so only the last one asks and a slow reply for
    /// an older range is dropped.
    pub generation: u64,
    pub drop_items: HashSet<String>,
    pub drop_commits: HashSet<String>,
    /// AIService.Status.
    pub ai: Option<Value>,
    /// Buffer's channels when it's connected; None otherwise.
    pub channels: Option<Vec<Value>>,
    /// "", "post" or "social".
    pub drafting: &'static str,
    /// Which draft request is current; Cancel moves on, so a late reply
    /// is dropped.
    pub draft_run: u64,
    pub error: Option<String>,
}

static DRAFT_RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Relay {
    /// Opens Ship from the Posts page, or from Attention with its items.
    pub(crate) fn open_ship(&mut self, only: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        if self.route != crate::Route::Posts {
            self.go(crate::Route::Posts, window, cx);
        }
        let Some(v) = self.posts.as_mut() else { return };
        let since = days_ago(Zoned::now().date(), RANGES[0]);
        v.ship_since.update(cx, |i, cx| i.set_text(since.clone(), cx));
        v.ship_notes.update(cx, |e, cx| e.set_text("", cx));
        v.ship = Some(Ship {
            only,
            projects: vec![],
            picked: None,
            since,
            repo: String::new(),
            material: None,
            finding: true,
            generation: 0,
            drop_items: HashSet::new(),
            drop_commits: HashSet::new(),
            ai: None,
            channels: None,
            drafting: "",
            draft_run: 0,
            error: None,
        });
        self.open_post_dialog(Dialog::Ship, window, cx);
        // Opening Ship means a draft is coming: warm a local model now. No
        // content is sent.
        let preload = core.call("AIService.Preload", vec![]);
        cx.spawn(async move |_, _| {
            let _ = preload.await;
        })
        .detach();
        let projects = core.call("ShipLogService.Projects", vec![]);
        let repo = core.call("ShipLogService.RecentRepo", vec![]);
        let ai = core.call("AIService.Status", vec![]);
        let channels = core.call("BufferService.Channels", vec![]);
        cx.spawn(async move |this, cx| {
            let (projects, repo, ai, channels) = (projects.await, repo.await, ai.await, channels.await);
            this.update(cx, |this, cx| {
                let Some(s) = this.posts.as_mut().and_then(|v| v.ship.as_mut()) else { return };
                let list = projects.ok().and_then(|p| p.as_array().cloned()).unwrap_or_default();
                s.picked = Some(list.iter().filter(|p| str_of(p, "source") != "buffer").map(|p| str_of(p, "id").to_string()).collect());
                s.projects = list;
                s.repo = repo.ok().and_then(|r| r.as_str().map(str::to_string)).unwrap_or_default();
                s.ai = ai.ok();
                s.channels = channels.ok().and_then(|c| c.as_array().cloned());
                this.ship_find(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// ShipLogService's query: the range up to now, the picked projects
    /// and the repository.
    fn ship_query(&self) -> Result<Value, String> {
        let s = self.posts.as_ref().and_then(|v| v.ship.as_ref()).ok_or("Ship isn't open")?;
        Ok(json!({
            "since": since_rfc3339(&s.since, &TimeZone::system())?,
            "until": Timestamp::now().to_string(),
            "projectIds": s.picked.clone().unwrap_or_default(),
            "repo": s.repo,
        }))
    }

    /// Looks again for what was finished, a moment after the last change.
    fn ship_find(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let query = self.ship_query();
        let Some(s) = self.posts.as_mut().and_then(|v| v.ship.as_mut()) else { return };
        if s.picked.is_none() {
            return;
        }
        s.generation += 1;
        let generation = s.generation;
        let query = match query {
            Ok(q) => q,
            Err(e) => {
                s.error = Some(e);
                s.finding = false;
                cx.notify();
                return;
            }
        };
        s.finding = true;
        s.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            let still = this.update(cx, |this, _| this.posts.as_ref().and_then(|v| v.ship.as_ref()).is_some_and(|s| s.generation == generation)).unwrap_or(false);
            if !still {
                return;
            }
            let res = core.call("ShipLogService.Material", vec![query]).await;
            this.update(cx, |this, cx| {
                let Some(s) = this.posts.as_mut().and_then(|v| v.ship.as_mut()).filter(|s| s.generation == generation) else { return };
                s.finding = false;
                match res {
                    Ok(m) => {
                        s.drop_items = initial_drops(&m, &s.only);
                        s.drop_commits.clear();
                        s.material = Some(m);
                    }
                    Err(e) => s.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ship_set_since(&mut self, since: String, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_mut() else { return };
        v.ship_since.update(cx, |i, cx| i.set_text(since.clone(), cx));
        if let Some(s) = v.ship.as_mut() {
            s.since = since;
        }
        self.ship_find(cx);
    }

    /// Enter in the Since field.
    pub(crate) fn ship_typed_since(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.posts.as_ref() else { return };
        let typed = v.ship_since.read(cx).text().trim().to_string();
        self.ship_set_since(typed, cx);
    }

    fn ship_toggle_project(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(s) = self.posts.as_mut().and_then(|v| v.ship.as_mut()) else { return };
        let picked = s.picked.get_or_insert_with(Vec::new);
        if let Some(i) = picked.iter().position(|p| *p == id) {
            picked.remove(i);
        } else {
            picked.push(id);
        }
        self.ship_find(cx);
    }

    fn ship_set_repo(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(s) = self.posts.as_mut().and_then(|v| v.ship.as_mut()) else { return };
        s.repo = dir.clone();
        let save = core.call("ShipLogService.SetRecentRepo", vec![json!(dir)]);
        cx.spawn(async move |_, _| {
            let _ = save.await;
        })
        .detach();
        self.ship_find(cx);
    }

    fn ship_choose_repo(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Read commits from here".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(dir) = paths.first()
            {
                let dir = dir.to_string_lossy().into_owned();
                this.update(cx, |this, cx| this.ship_set_repo(dir, cx)).ok();
            }
        })
        .detach();
    }

    /// What the draft is made from: the query, the ticked items and
    /// commits, and the notes.
    fn ship_draft_input(&self, cx: &Context<Self>) -> Option<Value> {
        let v = self.posts.as_ref()?;
        let s = v.ship.as_ref()?;
        let m = s.material.as_ref()?;
        let (items, commits) = kept(m, &s.drop_items, &s.drop_commits);
        Some(json!({"query": self.ship_query().ok()?, "itemIds": items, "commits": commits, "notes": v.ship_notes.read(cx).text().trim()}))
    }

    /// Asks the model for an article (a new post) or, with `social`, a
    /// short post for the Buffer composer.
    fn ship_draft(&mut self, social: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = self.plane.core.clone() else { return };
        let Some(input) = self.ship_draft_input(cx) else { return };
        let Some(s) = self.posts.as_mut().and_then(|v| v.ship.as_mut()) else { return };
        if !s.drafting.is_empty() {
            return;
        }
        let channels: Vec<Value> = s.channels.clone().unwrap_or_default().into_iter().filter(usable).collect();
        if social && channels.is_empty() {
            return;
        }
        s.drafting = if social { "social" } else { "post" };
        let run = DRAFT_RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        s.draft_run = run;
        s.error = None;
        cx.notify();
        let call = if social {
            core.call("ShipLogService.DraftSocial", vec![input, json!(strictest_limit(&channels))])
        } else {
            core.call("ShipLogService.Draft", vec![input])
        };
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let res = call.await;
            cx.update_window(handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    // Cancelled (or Ship closed) while the model was writing:
                    // drop the reply, and the article if one was made.
                    if this.posts.as_ref().and_then(|v| v.ship.as_ref()).is_none_or(|s| s.draft_run != run) {
                        if let (false, Ok(out), Some(core)) = (social, &res, this.plane.core.clone()) {
                            let id = str_of(out, "id").to_string();
                            if !id.is_empty() {
                                let del = core.call("PostService.Delete", vec![json!(id)]);
                                cx.spawn(async move |this, cx| {
                                    let _ = del.await;
                                    this.update(cx, |this, cx| this.refresh_post_list(cx)).ok();
                                })
                                .detach();
                            }
                        }
                        return;
                    }
                    match res {
                        Ok(out) => {
                            if let Some(v) = this.posts.as_mut() {
                                v.ship = None;
                            }
                            this.close_post_dialog(window, cx);
                            if social {
                                this.ship_to_composer(out.as_str().unwrap_or_default().to_string(), channels, window, cx);
                            } else {
                                this.refresh_post_list(cx);
                                let id = str_of(&out, "id").to_string();
                                if !id.is_empty() {
                                    this.open_post(id, window, cx);
                                }
                                this.toast("Drafted. Edit it like any post; it's marked AI-assisted.", false, false, cx);
                            }
                        }
                        Err(e) => {
                            if let Some(s) = this.posts.as_mut().and_then(|v| v.ship.as_mut()) {
                                s.drafting = "";
                                s.error = Some(format!("{e:#}"));
                            }
                        }
                    }
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
    }

    /// Opens Buffer with the short post in the composer, to the channels it
    /// was sized for. Nothing is sent until the user sends it.
    fn ship_to_composer(&mut self, text: String, channels: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) {
        self.go(crate::Route::Buffer, window, cx);
        if let Some(b) = self.buffer.as_mut() {
            b.compose.update(cx, |e, cx| e.set_text(text, cx));
            b.picked = channels.iter().map(|c| str_of(c, "id").to_string()).collect();
        }
        self.toast("A short post is in the composer. Review it, then send it.", false, false, cx);
    }

    pub(crate) fn ship_dialog(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let v = self.posts.as_ref()?;
        let s = v.ship.as_ref()?;
        let today = Zoned::now().date();
        let empty = Value::Null;
        let m = s.material.as_ref().unwrap_or(&empty);
        let items = m["items"].as_array().cloned().unwrap_or_default();
        let commits = m["commits"].as_array().cloned().unwrap_or_default();
        let (kept_items, kept_commits) = kept(m, &s.drop_items, &s.drop_commits);
        let notes_empty = v.ship_notes.read(cx).text().trim().is_empty();
        let ai_ready = s.ai.as_ref().is_some_and(|a| a["ready"] == true);
        let ready = ai_ready && s.drafting.is_empty() && !s.finding && (!kept_items.is_empty() || !kept_commits.is_empty() || !notes_empty);
        let channels: Vec<&Value> = s.channels.iter().flatten().filter(|c| usable(c)).collect();

        let ranges = RANGES.iter().map(|&days| {
            let day = days_ago(today, days);
            let on = s.since == day;
            chip(SharedString::from(format!("ship-range-{days}")), format!("Last {days} days"), on)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ship_set_since(day.clone(), cx)))
        });
        let since = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(rgb(t::TEXT_DIM))
            .child("Since")
            .child(div().w(px(110.)).px(px(8.)).py(px(5.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).child(v.ship_since.clone()));
        let range_row = div().flex().flex_wrap().items_center().gap(px(8.)).children(ranges).child(since);

        let projects = (!s.projects.is_empty()).then(|| {
            let picked = s.picked.clone().unwrap_or_default();
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label("Projects"))
                .child(div().flex().flex_wrap().gap(px(8.)).children(s.projects.iter().map(|p| {
                    let id = str_of(p, "id").to_string();
                    let name = str_of(p, "name").to_string();
                    if str_of(p, "source") == "buffer" {
                        // Writing from Buffer-board items isn't implemented.
                        return chip(SharedString::from(format!("ship-p-{id}")), format!("{name} · Buffer · not implemented"), false).opacity(0.5);
                    }
                    let on = picked.contains(&id);
                    chip(SharedString::from(format!("ship-p-{id}")), name, on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.ship_toggle_project(id.clone(), cx)))
                })))
                .when(m["skipped"].as_u64().unwrap_or(0) > 0, |d| d.child(hint("Private projects are always left out.")))
        });

        let repo_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label("Commits (optional)"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        button("ship-repo", if s.repo.is_empty() { "Choose a repository" } else { "Change repository" }, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.ship_choose_repo(cx))),
                    )
                    .when(!s.repo.is_empty(), |d| {
                        d.child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(s.repo.clone()))
                            .child(
                                div()
                                    .id("ship-repo-clear")
                                    .cursor_pointer()
                                    .text_color(rgb(t::TEXT_DIM))
                                    .hover(|d| d.text_color(rgb(t::TEXT_STRONG)))
                                    .child("×")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.ship_set_repo(String::new(), cx))),
                            )
                    }),
            )
            .when(!str_of(m, "repoError").is_empty(), |d| d.child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(str_of(m, "repoError").to_string())))
            .child(hint("Only commit subjects are read, never code or diffs."));

        let count = if s.finding {
            "Looking…".to_string()
        } else {
            format!("{} of {} items · {} of {} commits", kept_items.len(), items.len(), kept_commits.len(), commits.len())
        };
        let mut what = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(t::BORDER))
            .bg(rgb(t::SURFACE))
            .child(div().flex().gap(px(8.)).text_size(px(12.)).child(div().text_color(rgb(t::TEXT_MUTED)).child("What goes in")).child(div().text_color(rgb(t::TEXT_DIM)).child(count)));
        if !s.finding && items.is_empty() && commits.is_empty() {
            what = what.child(hint("Nothing finished in this range. Try a longer range, another project or a repository, or write notes below."));
        }
        for i in &items {
            let id = str_of(i, "id").to_string();
            let on = !s.drop_items.contains(&id);
            let meta = format!("{} · {}", str_of(i, "key"), short_day(str_of(i, "doneAt")));
            what = what.child(tick_row(SharedString::from(format!("ship-i-{id}")), str_of(i, "name").to_string(), meta, on, false).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let Some(s) = this.posts.as_mut().and_then(|v| v.ship.as_mut()) {
                        if !s.drop_items.remove(&id) {
                            s.drop_items.insert(id.clone());
                        }
                        cx.notify();
                    }
                },
            )));
        }
        for c in &commits {
            let hash = str_of(c, "hash").to_string();
            let on = !s.drop_commits.contains(&hash);
            let meta = format!("{hash} · {}", short_day(str_of(c, "date")));
            what = what.child(tick_row(SharedString::from(format!("ship-c-{hash}")), str_of(c, "subject").to_string(), meta, on, true).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let Some(s) = this.posts.as_mut().and_then(|v| v.ship.as_mut()) {
                        if !s.drop_commits.remove(&hash) {
                            s.drop_commits.insert(hash.clone());
                        }
                        cx.notify();
                    }
                },
            )));
        }

        let notes = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label("Your notes (optional)"))
            .child(div().h(px(76.)).px(px(10.)).py(px(7.)).rounded(px(t::R_BUTTON)).border_1().border_color(rgb(t::BORDER)).child(v.ship_notes.clone()));

        let footer_note = match &s.ai {
            None => String::new(),
            Some(a) if a["ready"] == true => {
                let who = str_of(a, "label");
                if a["local"] == true {
                    format!("Runs on this machine with {who}. An article is marked AI-assisted.")
                } else {
                    format!("Sends the titles and notes to {who}. An article is marked AI-assisted.")
                }
            }
            Some(_) => "Connect a model provider in Settings → AI first.".to_string(),
        };
        let social_on = ready && !channels.is_empty();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(footer_note))
            // Works while drafting too: the reply is dropped when it comes.
            .child(button("ship-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_post_dialog(window, cx))))
            .when(s.channels.is_some(), |d| {
                d.child(
                    button("ship-social", if s.drafting == "social" { "Drafting…" } else { "Buffer post" }, false)
                        .when(!social_on, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            if social_on {
                                this.ship_draft(true, window, cx);
                            }
                        })),
                )
            })
            .child(
                button("ship-draft", if s.drafting == "post" { "Drafting…" } else { "Draft article" }, ready)
                    .when(!ready, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if ready {
                            this.ship_draft(false, window, cx);
                        }
                    })),
            );

        let intro = if s.channels.is_some() {
            "Draft a post about what you finished. Pick what goes in; AI writes an article you edit like any post, or a short post you finish in the Buffer composer."
        } else {
            "Draft a post about what you finished. Pick what goes in; AI writes an article you edit like any post."
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().text_color(rgb(t::TEXT_MUTED)).child(intro))
            .child(
                div()
                    .id("ship-body")
                    .max_h(px(460.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(range_row)
                    .children(projects)
                    .child(repo_row)
                    .child(what)
                    .child(notes),
            )
            .children(s.error.clone().map(|e| div().text_size(px(13.)).text_color(rgb(t::DANGER)).child(e)))
            .child(footer);
        Some(self.dialog_frame_w("Ship", 640., body))
    }
}

fn label(text: &'static str) -> gpui::Div {
    div().text_size(px(12.)).text_color(rgb(t::TEXT_MUTED)).child(text)
}

fn hint(text: &'static str) -> gpui::Div {
    div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(text)
}

fn chip(id: SharedString, text: String, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(12.))
        .py(px(5.))
        .rounded(px(t::R_BUTTON))
        .border_1()
        .cursor_pointer()
        .text_size(px(13.))
        .when(on, |d| d.border_color(rgb(t::BORDER_STRONG)).bg(rgb(t::NAV_ACTIVE)).text_color(rgb(t::TEXT_STRONG)))
        .when(!on, |d| d.border_color(rgb(t::BORDER)).text_color(rgb(t::TEXT_MUTED)).hover(|d| d.text_color(rgb(t::TEXT_STRONG))))
        .child(text)
}

fn tick_row(id: SharedString, text: String, meta: String, on: bool, mono: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_start()
        .gap(px(10.))
        .px(px(6.))
        .py(px(4.))
        .rounded(px(t::R_BUTTON))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(t::NAV_HOVER)))
        .child(
            div()
                .mt(px(2.))
                .size(px(14.))
                .flex_none()
                .rounded(px(3.))
                .border_1()
                .border_color(rgb(if on { 0x60a5fa } else { t::BORDER_STRONG }))
                .when(on, |d| d.bg(rgb(0x60a5fa)))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .text_color(rgb(t::BG))
                .when(on, |d| d.child("✓")),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .when(on, |d| d.text_color(rgb(t::TEXT)))
                .when(!on, |d| d.text_color(rgb(t::TEXT_DIM)).line_through())
                .child(text),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(rgb(t::TEXT_DIM))
                .when(mono, |d| d.font_family(crate::ui::editor::FONT_FAMILY))
                .child(meta),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strictest_usable_channel_sets_the_limit() {
        let chans = vec![
            json!({"service": "linkedin"}),
            json!({"service": "twitter", "isDisconnected": true}),
            json!({"service": "bluesky"}),
            json!({"service": "instagram"}),
        ];
        assert_eq!(strictest_limit(&chans), 300);
        assert_eq!(strictest_limit(&[]), 3000);
        assert!(!usable(&json!({"service": "instagram"})));
        assert!(!usable(&json!({"service": "linkedin", "isLocked": true})));
    }

    #[test]
    fn ranges_and_the_since_field() {
        let today: Date = "2026-12-22".parse().unwrap();
        assert_eq!(days_ago(today, 7), "2026-12-15");
        assert_eq!(days_ago(today, 30), "2026-11-22");
        let utc = TimeZone::UTC;
        assert_eq!(since_rfc3339("2026-12-15", &utc).unwrap(), "2026-12-15T00:00:00Z");
        let kathmandu = TimeZone::get("Asia/Kathmandu").unwrap();
        assert_eq!(since_rfc3339(" 2026-12-15 ", &kathmandu).unwrap(), "2026-12-14T18:15:00Z");
        assert_eq!(since_rfc3339("15/12/2026", &utc).unwrap_err(), "Type the date as YYYY-MM-DD");
    }

    #[test]
    fn only_the_ticked_material_goes_in() {
        let m = json!({
            "items": [{"id": "a"}, {"id": "b"}, {"id": "c"}],
            "commits": [{"hash": "111"}, {"hash": "222"}],
        });
        let drops: HashSet<String> = ["b".to_string()].into();
        let commits: HashSet<String> = ["222".to_string()].into();
        assert_eq!(kept(&m, &drops, &commits), (vec!["a".to_string(), "c".to_string()], vec!["111".to_string()]));
        assert!(initial_drops(&m, &[]).is_empty());
        let only = initial_drops(&m, &["c".to_string()]);
        assert_eq!(only, ["a".to_string(), "b".to_string()].into());
    }

    #[test]
    fn days_read_short() {
        assert_eq!(short_day("2026-12-14"), "Dec 14");
        assert_eq!(short_day(""), "");
    }
}
