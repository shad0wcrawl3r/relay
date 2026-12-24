//! Installing plugins from Relay's signed index (design/plugins.md §6),
//! in Settings → Plugins. The checks are `relay_plugin::index`'s; this is
//! the fetching and the screen.
//!
//! - The index is fetched only when the Plugins tab opens (or on Check
//!   again), never in the background. It's public: nothing about the user
//!   is sent.
//! - Install shows what the plugin may use first, then downloads it, checks
//!   its sha256 against the index and puts it in the app dir's plugins
//!   folder. Its hash is recorded with the plugin state (in the vault) and
//!   checked before each launch.
//! - An install, update or removal reloads the plugins folder at once: the
//!   plugin starts (turned on, since the user just agreed to what it may
//!   use) with no restart. Only one that adds views, sidebar entries or
//!   shortcuts needs a restart for those (`plugins::needs_restart`), and
//!   the install card says so first.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{Animation, AnimationExt, ClickEvent, Context, SharedString, div, ease_out_quint, prelude::*, px, rgb};
use relay_plugin::index::{self, Entry, Index};
use relay_plugin::manifest::{Manifest, Permission};

use crate::Relay;
use crate::plugins;
use crate::posts_view::button;
use crate::theme as t;

/// Where the signed index is published: Relay's site, which takes it from
/// relay-extensions' `index` branch (and checks its signature) at each deploy.
pub const INDEX_URL: &str = "https://relay.shadowcrawler.dev/extensions/index.json";
/// The minisign public key the index is signed with: SLH-DSA, a
/// post-quantum signature (minisign 2). Its secret half is the
/// relay-extensions repo's INDEX_SECRET_KEY.
pub const INDEX_KEY: Option<&str> = Some("U0x+f1CO5fK2RyHF4xs9RZYzXdE77adKFwH4Wwr5ELZ9QfUtgCStYCrJ");

/// The index's address and key. Debug builds take
/// RELAY_PLUGIN_INDEX_URL and RELAY_PLUGIN_INDEX_KEY, for testing against
/// a throwaway index; release builds only use the built-in ones.
pub fn index_source() -> Option<(String, String)> {
    if cfg!(debug_assertions)
        && let (Ok(url), Ok(key)) = (std::env::var("RELAY_PLUGIN_INDEX_URL"), std::env::var("RELAY_PLUGIN_INDEX_KEY"))
    {
        return Some((url, key));
    }
    INDEX_KEY.map(|k| (INDEX_URL.to_string(), k.to_string()))
}

/// What a permission lets a plugin do, in words.
pub fn permission_text(p: Permission) -> &'static str {
    match p {
        Permission::Vault => "Keep its own data, encrypted on this computer",
        Permission::Secrets => "Keep its own keys in the system keychain",
        Permission::Ai => "Ask your AI model (Relay's privacy rules still apply)",
        Permission::Network => "Reach the internet",
        Permission::LockedData => "See locked Plane projects while you've unlocked them",
        Permission::Logs => "Write to Relay's logs",
        Permission::Notify => "Show notices",
        Permission::Calendar => "Read and change your Mac's calendars (macOS asks you first)",
    }
}

/// What a plugin gets through the events it listens for and the other
/// plugins it uses, which no permission covers, in the user's words.
pub fn reach_text(m: &Manifest) -> Vec<String> {
    let locked = m.permissions.contains(&Permission::LockedData);
    let events = m.listens.iter().map(|e| match e.as_str() {
        "devto:draft" => "Hear when a draft is sent to Dev.to (title, tags, links)".to_string(),
        "devto:published" => "Hear when an article is published (title, tags, links)".to_string(),
        "devto:milestone" => "Hear when an article passes a views milestone".to_string(),
        "buffer:failed" => "Hear when a Buffer post fails (channel and error)".to_string(),
        e if e.starts_with("plane:") && locked => "Receive your Plane board on every sync, private projects included while unlocked".to_string(),
        e if e.starts_with("plane:") => format!("Asks for “{e}”, which Relay won't send it without the locked projects permission"),
        e => format!("Receive “{e}” events"),
    });
    let uses = m.requires.iter().map(|r| match r.capability.as_str() {
        "articles" => "Read all your posts, their text included, and note promotions on them".to_string(),
        "plane-items" => "List your Plane items' keys and titles (never private projects)".to_string(),
        "buffer-planning" => "Read and edit the Buffer planning board".to_string(),
        c => format!("Use another plugin's “{c}”"),
    });
    events.chain(uses).collect()
}

#[derive(Default)]
pub struct Store {
    pub fetching: bool,
    /// The last index that verified, kept when a later fetch fails.
    pub index: Option<Index>,
    pub error: Option<String>,
    /// The plugin whose permissions are shown before installing.
    pub confirm: Option<String>,
    pub installing: HashSet<String>,
    /// Installed this launch with parts that only show after a restart.
    pub restart: bool,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().https_only(true).timeout_global(Some(Duration::from_secs(60))).build().into()
}

fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    // A local file, for testing a throwaway index (debug builds only).
    if cfg!(debug_assertions) && url.starts_with('/') {
        return std::fs::read(url).map_err(|e| e.to_string());
    }
    let mut resp = agent().get(url).call().map_err(|e| e.to_string())?;
    resp.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| e.to_string())
}

fn fetch(url: &str, key: &str, newest_seen: u64) -> Result<Index, String> {
    let bytes = get(url, index::MAX_INDEX as u64).map_err(|e| format!("Couldn't fetch the plugin index: {e}"))?;
    let sig = get(&format!("{url}.minisig"), 16 << 10).map_err(|e| format!("Couldn't fetch the plugin index's signature: {e}"))?;
    let i = index::verify(&bytes, &String::from_utf8_lossy(&sig), key)?;
    index::accept(&i, newest_seen)?;
    Ok(i)
}

impl Relay {
    /// Fetches the index, once per launch unless asked again.
    pub(crate) fn fetch_index(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some((url, key)) = index_source() else { return };
        let Some(state) = &self.plugin_state else { return };
        if self.store.fetching || (self.store.index.is_some() && !again) || (self.store.error.is_some() && !again) {
            return;
        }
        let seen = state.index_seq;
        self.store.fetching = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move { fetch(&url, &key, seen) });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.store.fetching = false;
                match res {
                    Ok(i) => {
                        this.store.error = None;
                        if let Some(state) = this.plugin_state.as_mut()
                            && i.seq > state.index_seq
                        {
                            state.index_seq = i.seq;
                            this.save_plugin_state(cx);
                        }
                        this.store.index = Some(i);
                    }
                    // The index already shown stays.
                    Err(e) => this.store.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install_plugin(&mut self, id: &str, cx: &mut Context<Self>) {
        self.store.confirm = None;
        let Some(dir) = self.plugin_host.app_dir.clone() else { return };
        let Some(entry) = self.store.index.as_ref().and_then(|i| index::latest(i).into_iter().find(|e| e.manifest.id == id).cloned()) else { return };
        if !self.store.installing.insert(id.to_string()) {
            return;
        }
        cx.notify();
        let platform = index::platform();
        let needs_restart = plugins::needs_restart(&entry.manifest);
        let entry_name = entry.manifest.name.clone();
        let changes = plugins::views_changed_by(&entry.manifest);
        let task = cx.background_executor().spawn(async move {
            let d = index::check(&entry, plugins::RELAY_VERSION, &platform)?;
            let bytes = get(&d.url, index::MAX_DOWNLOAD).map_err(|e| format!("Couldn't download {}: {e}", entry.manifest.name))?;
            index::install(&entry, &bytes, plugins::RELAY_VERSION, &platform, &dir.join("plugins"))
        });
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.store.installing.remove(&id);
                match res {
                    Ok(record) => {
                        let update = this.plugin_state.as_ref().is_some_and(|s| s.installed.contains_key(&id));
                        if let Some(state) = this.plugin_state.as_mut() {
                            state.installed.insert(id.clone(), record);
                            // The user just agreed to what it may use.
                            state.on.insert(id.clone());
                        }
                        this.save_plugin_state(cx);
                        if needs_restart {
                            this.store.restart = true;
                        }
                        let name = entry_name.clone();
                        this.changed_views.extend(changes.iter().copied());
                        this.toast(if update { format!("{name} updated.") } else { format!("{name} installed and on.") }, false, false, cx);
                        this.reload_plugins(update.then(|| id.clone()), cx);
                    }
                    Err(e) => this.toast(e, true, true, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Turns a plugin from the index off, removes its folder and forgets it.
    fn remove_plugin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(dir) = self.plugin_host.app_dir.clone() else { return };
        if let Some(p) = plugins::catalog().get(id) {
            self.changed_views.extend(plugins::views_changed_by(&p.manifest));
        }
        if let Some(state) = self.plugin_state.as_mut() {
            state.on.remove(id);
            state.installed.remove(id);
            plugins::apply(state);
        }
        self.save_plugin_state(cx);
        self.sync_plugins(cx);
        if let Err(e) = index::uninstall(id, &dir.join("plugins")) {
            self.toast(format!("Couldn't remove the plugin: {e}"), true, true, cx);
        }
        self.reload_plugins(None, cx);
        cx.notify();
    }

    /// Settings → Plugins → Available.
    pub(crate) fn store_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let head = div().pt(px(18.)).text_color(rgb(t::TEXT_STRONG)).child("Available");
        let dim = |s: String| div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(s);
        let mut out = div().flex().flex_col().gap(px(6.)).child(head);
        if index_source().is_none() {
            return out.child(dim("Installing plugins from Relay's index isn't available in this build yet.".into()));
        }
        out = out.child(dim(
            "Plugins reviewed for Relay's index. Each version is checked against the index's signature and its file's hash before it's installed, and again before it runs.".into(),
        ));
        if self.store.restart {
            out = out.child(div().text_size(px(12.)).text_color(rgb(t::WARN)).child("Restart Relay to show everything a plugin you installed adds (its views, sidebar entries or shortcuts)."));
        }
        if let Some(e) = &self.store.error {
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().text_size(px(12.)).text_color(rgb(t::DANGER)).child(e.clone()))
                    .child(button("index-retry", "Check again", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.fetch_index(true, cx)))),
            );
        }
        let Some(i) = &self.store.index else {
            if self.store.fetching {
                out = out.child(dim("Checking the plugin index…".into()));
            }
            return out;
        };
        let installed = self.plugin_state.as_ref().map(|s| s.installed.clone()).unwrap_or_default();
        let platform = index::platform();
        let entries: Vec<&Entry> = index::latest(i).into_iter().filter(|e| plugins::catalog().get(&e.manifest.id).is_none_or(|p| !p.builtin)).collect();
        if entries.is_empty() {
            out = out.child(dim("Nothing to install yet.".into()));
        }
        for e in entries {
            let m = &e.manifest;
            let id = m.id.clone();
            let have = installed.get(&id);
            let ok = index::check(e, plugins::RELAY_VERSION, &platform);
            let mut what = format!("{} · {}", m.publisher, m.version);
            if e.closed_source {
                what.push_str(" · closed source");
            }
            let action: gpui::AnyElement = if self.store.installing.contains(&id) {
                div().text_color(rgb(t::TEXT_DIM)).child("Installing…").into_any_element()
            } else if let Err(why) = &ok {
                div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(why.clone()).into_any_element()
            } else {
                let label = match have {
                    Some(h) if h.version == m.version => None,
                    Some(_) => Some(format!("Update to {}", m.version)),
                    None => Some("Install…".to_string()),
                };
                let open = id.clone();
                let gone = id.clone();
                div()
                    .flex()
                    .gap(px(8.))
                    .when_some(label, |d, label| {
                        d.child(button(SharedString::from(format!("index-install-{id}")), &label, true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.store.confirm = Some(open.clone());
                            cx.notify();
                        })))
                    })
                    .when(have.is_some(), |d| {
                        d.child(button(SharedString::from(format!("index-remove-{id}")), "Remove", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.remove_plugin(&gone, cx))))
                    })
                    .into_any_element()
            };
            let mut row = div().flex().flex_col().gap(px(8.)).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_color(rgb(t::TEXT_STRONG)).child(m.name.clone()))
                            .child(dim(what))
                            .when(!e.source.is_empty(), |d| d.child(source_link(&format!("index-src-{id}"), &e.source))),
                    )
                    .child(div().flex_none().child(action)),
            );
            if self.store.confirm.as_deref() == Some(id.as_str()) {
                let mut perms: Vec<Permission> = m.permissions.clone();
                perms.sort_by_key(|p| p.as_str());
                let lines: Vec<String> = perms.into_iter().map(|p| permission_text(p).to_string()).chain(reach_text(m)).collect();
                let list = if lines.is_empty() {
                    div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child("It asks for no permissions.")
                } else {
                    div().flex().flex_col().gap(px(4.)).children(lines.into_iter().map(|l| div().text_size(px(13.)).text_color(rgb(t::TEXT_MUTED)).child(format!("• {l}"))))
                };
                let go = id.clone();
                row = row.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .p(px(12.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(t::BORDER))
                        .bg(rgb(t::SURFACE))
                        .child(div().text_color(rgb(t::TEXT_STRONG)).child(format!("{} by {} may:", m.name, m.publisher)))
                        .child(list)
                        .child(if plugins::needs_restart(m) {
                            div().text_size(px(12.)).text_color(rgb(t::WARN)).child("Needs a restart: it adds views, sidebar entries or shortcuts, which Relay reads at launch. The rest starts right away.")
                        } else {
                            dim("Starts right away, no restart needed.".into())
                        })
                        .when(e.closed_source, |d| d.child(dim("Its source isn't published; only its reviewed build is.".into())))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button("index-cancel", "Cancel", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.store.confirm = None;
                                    cx.notify();
                                })))
                                .child(button("index-confirm", "Install", true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.install_plugin(&go, cx)))),
                        )
                        // Slides down from under its row.
                        .with_animation(
                            SharedString::from(format!("index-confirm-{id}")),
                            Animation::new(Duration::from_millis(200)).with_easing(ease_out_quint()),
                            |d, v| d.mt(px(-10. * (1. - v))).opacity(v),
                        ),
                );
            }
            out = out.child(div().py(px(10.)).border_b_1().border_color(rgb(t::BORDER)).child(row));
        }
        out
    }
}

/// A plugin's source address: a link when it's https, plain text otherwise.
fn source_link(id: &str, url: &str) -> gpui::AnyElement {
    let shown = url.trim_start_matches("https://").to_string();
    if !url.starts_with("https://") {
        return div().text_size(px(12.)).text_color(rgb(t::TEXT_DIM)).child(format!("Source: {url}")).into_any_element();
    }
    let url = url.to_string();
    div()
        .flex()
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .gap(px(4.))
        .text_size(px(12.))
        .child(div().flex_none().text_color(rgb(t::TEXT_DIM)).child("Source:"))
        .child(
            div()
                .id(SharedString::from(id.to_string()))
                .min_w_0()
                .truncate()
                .cursor_pointer()
                .text_color(rgb(0x93c5fd))
                .hover(|d| d.underline())
                .child(format!("{shown} ↗"))
                .on_click(move |_, _, cx| cx.open_url(&url)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_permission_is_described() {
        for p in [Permission::Vault, Permission::Secrets, Permission::Ai, Permission::Network, Permission::LockedData, Permission::Logs, Permission::Notify, Permission::Calendar] {
            assert!(!permission_text(p).is_empty());
        }
    }

    #[test]
    fn events_and_capabilities_are_said_at_install() {
        let m = Manifest::parse(
            r#"{"id":"acme.x","name":"X","publisher":"Acme","version":"1.0.0","min_relay":"0.0.0","exec":"x",
                "listens":["plane:snapshot","odd:one"],"requires":[{"capability":"articles"}]}"#,
        )
        .unwrap();
        let text = reach_text(&m).join("\n");
        assert!(text.contains("won't send it") && text.contains("“odd:one”") && text.contains("their text included"), "{text}");
    }

    // The fetch path end to end, against a throwaway index on disk (debug
    // builds read a local path): verified, then refused when it's been
    // tampered with or is older than one seen.
    #[test]
    fn fetching_checks_the_signature_and_the_sequence() {
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let key = kp.pk.to_base64();
        let dir = std::env::temp_dir().join(format!("relay-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.json");
        let url = path.to_string_lossy().into_owned();
        let write = |body: &str, signed: &str| {
            std::fs::write(&path, body).unwrap();
            let sig = minisign::sign(Some(&kp.pk), &kp.sk, std::io::Cursor::new(signed.as_bytes()), None, None).unwrap().into_string();
            std::fs::write(format!("{url}.minisig"), sig).unwrap();
        };
        let body = r#"{"seq":7,"plugins":[]}"#;
        write(body, body);
        assert_eq!(fetch(&url, &key, 3).unwrap().seq, 7);
        assert!(fetch(&url, &key, 8).unwrap_err().contains("older"));
        write(r#"{"seq":9,"plugins":[]}"#, body);
        assert!(fetch(&url, &key, 0).unwrap_err().contains("signature"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_builds_have_no_index_until_its_key_exists() {
        if !cfg!(debug_assertions) {
            assert_eq!(index_source().is_some(), INDEX_KEY.is_some());
        }
        assert!(INDEX_URL.starts_with("https://"));
    }
}
