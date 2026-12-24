//! Reading and writing a Plane workspace, as internal/plane/plane.go and
//! cache.go. Everything is held in memory; the only copy on disk is the
//! display cache in the plugin's vault store, shown at launch and
//! read-only until the first live sync of the run replaces it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::locks::{module_key, project_key};
use crate::api::{Api, public_error};
use crate::auth::{Auth, ERR_NOT_CONNECTED};
use crate::checklist;
use crate::config;
use crate::host::Host;
use crate::model::*;

/// States whose items get their comments fetched during sync, so Attention
/// can say who spoke last.
const THREAD_STATES: [&str; 2] = ["needs review", "in debate"];
const META_TTL: Duration = Duration::from_secs(10 * 60);
const THREAD_TTL: Duration = Duration::from_secs(5 * 60);
/// Plugin values are at most 1 MiB each, so the cache is kept in parts.
const CACHE_PART: usize = 900 << 10;
const CACHE_META: &str = "cache/meta";

/// Refuses writes while the UI shows the display cache: it may be out of
/// date, so a change made from it could undo someone else's.
pub const ERR_STALE: &str = "Plane is still syncing; try again once it finishes";

/// A field Plane sends as an ID, an expanded object with an ID, or null.
fn reference<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Object(o) => o.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
        _ => String::new(),
    })
}

fn references<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => a
            .into_iter()
            .map(|v| match v {
                Value::String(s) => s,
                Value::Object(o) => o.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                _ => String::new(),
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        _ => String::new(),
    })
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct RawProject {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    name: String,
    #[serde(deserialize_with = "text")]
    identifier: String,
    #[serde(deserialize_with = "text")]
    archived_at: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawState {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    name: String,
    #[serde(deserialize_with = "text")]
    color: String,
    #[serde(deserialize_with = "text")]
    group: String,
    sequence: f64,
    default: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawLabel {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    name: String,
    #[serde(deserialize_with = "text")]
    color: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawModule {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    name: String,
    #[serde(deserialize_with = "text")]
    status: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawCycle {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    name: String,
    #[serde(deserialize_with = "text")]
    start_date: String,
    #[serde(deserialize_with = "text")]
    end_date: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub(crate) struct RawMember {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    display_name: String,
    #[serde(deserialize_with = "text")]
    first_name: String,
    is_bot: bool,
}

impl RawMember {
    fn name(&self) -> String {
        if !self.display_name.is_empty() {
            self.display_name.clone()
        } else if !self.first_name.is_empty() {
            self.first_name.clone()
        } else {
            "Someone".into()
        }
    }
}

/// Plane's answer for a project with modules turned off, the one module
/// error that means there are none.
fn modules_off(e: &str) -> bool {
    e.starts_with("plane: 4") && e.contains("Modules are not enabled for this project")
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct RawItem {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    name: String,
    sequence_id: i64,
    #[serde(deserialize_with = "reference")]
    state: String,
    #[serde(deserialize_with = "text")]
    priority: String,
    #[serde(deserialize_with = "references")]
    labels: Vec<String>,
    #[serde(deserialize_with = "text")]
    target_date: String,
    #[serde(deserialize_with = "text")]
    created_at: String,
    #[serde(deserialize_with = "text")]
    updated_at: String,
    #[serde(deserialize_with = "text")]
    completed_at: String,
    #[serde(deserialize_with = "reference")]
    created_by: String,
    #[serde(deserialize_with = "text")]
    description_html: String,
    #[serde(deserialize_with = "text")]
    archived_at: String,
    #[serde(deserialize_with = "reference")]
    module: String,
    #[serde(deserialize_with = "reference")]
    cycle: String,
    #[serde(deserialize_with = "references")]
    module_ids: Vec<String>,
    created_by_detail: Option<RawMember>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawMembership {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "reference")]
    issue: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawComment {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    comment_html: String,
    #[serde(deserialize_with = "text")]
    created_at: String,
    #[serde(deserialize_with = "reference")]
    created_by: String,
    #[serde(deserialize_with = "reference")]
    actor: String,
    actor_detail: Option<RawMember>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawActivity {
    #[serde(deserialize_with = "text")]
    id: String,
    #[serde(deserialize_with = "text")]
    verb: String,
    #[serde(deserialize_with = "text")]
    field: String,
    #[serde(deserialize_with = "text")]
    old_value: String,
    #[serde(deserialize_with = "text")]
    new_value: String,
    #[serde(deserialize_with = "text")]
    created_at: String,
    #[serde(deserialize_with = "reference")]
    actor: String,
    actor_detail: Option<RawMember>,
}

#[derive(Clone)]
struct Meta {
    states: Vec<State>,
    labels: Vec<Label>,
    modules: Vec<Module>,
    cycles: Vec<Cycle>,
    module_of: HashMap<String, Vec<String>>,
    cycle_of: HashMap<String, Vec<String>>,
    label_names: HashMap<String, String>,
    fetched: Instant,
}

#[derive(Clone)]
struct Thread {
    updated_at: String,
    count: i64,
    last_at: String,
    last_agent: bool,
    any_agent: bool,
    fetched: Instant,
}

#[derive(Default)]
struct Inner {
    members: HashMap<String, Member>,
    meta: HashMap<String, Arc<Meta>>,
    threads: HashMap<String, Thread>,
    me: Member,
    last: Snapshot,
    /// Counts sign-outs; a sync that started before one is stale.
    epoch: u64,
}

pub struct Client {
    pub auth: Arc<Auth>,
    pub api: Api,
    host: Arc<dyn Host>,
    inner: Mutex<Inner>,
}

fn today() -> String {
    Timestamp::now().strftime("%Y-%m-%d").to_string()
}

impl Client {
    pub fn new(host: Arc<dyn Host>) -> Client {
        let auth = Arc::new(Auth::new(host.clone()));
        let api = Api::new(auth.clone(), host.clone());
        Client { auth, api, host, inner: Mutex::new(Inner::default()) }
    }

    pub fn connected(&self) -> bool {
        self.auth.connected()
    }

    pub fn workspace(&self) -> String {
        self.auth.workspace()
    }

    pub fn app_url(&self) -> String {
        config::plane(&*self.host).app_url()
    }

    /// The last snapshot, without a network round trip.
    pub fn last(&self) -> Snapshot {
        self.inner.lock().unwrap().last.clone()
    }

    pub fn set_last(&self, snap: Snapshot) {
        self.inner.lock().unwrap().last = snap;
    }

    pub fn connect(&self, open_url: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
        self.auth.authorize(open_url)?;
        let mut i = self.inner.lock().unwrap();
        i.meta.clear();
        i.threads.clear();
        Ok(())
    }

    pub fn disconnect(&self) -> Result<(), String> {
        {
            let mut i = self.inner.lock().unwrap();
            i.epoch += 1;
            i.meta.clear();
            i.threads.clear();
            i.members.clear();
            i.me = Member::default();
            i.last = Snapshot::default();
        }
        self.clear_cache();
        self.auth.clear()
    }

    fn stale(&self) -> bool {
        self.inner.lock().unwrap().last.cached
    }

    /// Fetches every project. Metadata is refreshed when older than
    /// META_TTL, with `force`, or every time for a project with a lockable
    /// module. A failure still gives a snapshot: the
    /// last good one with the error.
    pub fn sync(&self, force: bool) -> (Snapshot, Option<String>) {
        let epoch = self.inner.lock().unwrap().epoch;
        let mut snap = Snapshot { connected: self.connected(), workspace: self.workspace(), app_url: self.app_url(), ..Default::default() };
        if !snap.connected {
            return (snap, None);
        }
        if let Err(e) = self.load_members(force) {
            return self.fail(snap, e);
        }
        let projects: Vec<RawProject> = match self.api.list("/projects/") {
            Ok(p) => p,
            Err(e) => return self.fail(snap, e),
        };
        let live: Vec<RawProject> = projects.into_iter().filter(|p| p.archived_at.is_empty()).collect();
        let results: Mutex<Vec<Result<Project, String>>> = Mutex::new(Vec::new());
        let next = Mutex::new(0usize);
        std::thread::scope(|s| {
            for _ in 0..3.min(live.len()) {
                s.spawn(|| {
                    loop {
                        let i = {
                            let mut n = next.lock().unwrap();
                            let i = *n;
                            *n += 1;
                            i
                        };
                        let Some(rp) = live.get(i) else { return };
                        let r = self.sync_project(rp, force).map_err(|e| self.sync_error(&rp.identifier, &e));
                        let failed = r.is_err();
                        results.lock().unwrap().push(r);
                        if failed {
                            // Stop the others: one failure fails the sync.
                            *next.lock().unwrap() = live.len();
                            return;
                        }
                    }
                });
            }
        });
        let mut out = Vec::new();
        for r in results.into_inner().unwrap() {
            match r {
                Ok(p) => out.push(p),
                Err(e) => return self.fail(snap, e),
            }
        }
        // arrange puts them in the user's order when shown.
        out.sort_by(|a, b| a.name.cmp(&b.name));
        snap.projects = out;
        snap.synced_at = Timestamp::now().to_string();
        {
            let mut i = self.inner.lock().unwrap();
            snap.me = i.me.clone();
            if i.epoch != epoch {
                // Signed out mid-sync: don't bring the old workspace back.
                return (Snapshot { app_url: self.app_url(), ..Default::default() }, None);
            }
            i.last = snap.clone();
        }
        if let Err(e) = self.save_cache(&snap) {
            self.host.log("error", &format!("could not write the display cache: {e}"));
        }
        (snap, None)
    }

    /// A project's sync failure, naming it only if it can't be locked.
    fn sync_error(&self, identifier: &str, e: &str) -> String {
        let e = public_error(e);
        let key = project_key(identifier);
        let lockable = self.host.lock_state().map_or(true, |s| s.lockable.contains(&key));
        if lockable { e } else { format!("{identifier}: {e}") }
    }

    fn fail(&self, mut snap: Snapshot, err: String) -> (Snapshot, Option<String>) {
        let err = public_error(&err);
        if err.starts_with(ERR_NOT_CONNECTED) {
            snap.connected = false;
        }
        let i = self.inner.lock().unwrap();
        // Keep showing the last good data with the error.
        if i.last.connected && snap.connected {
            snap = i.last.clone();
        }
        snap.error = err.clone();
        (snap, Some(err))
    }

    fn load_members(&self, force: bool) -> Result<(), String> {
        {
            let i = self.inner.lock().unwrap();
            if !force && !i.members.is_empty() && !i.me.id.is_empty() {
                return Ok(());
            }
        }
        // Not fatal: "me" only drives "your turn".
        let me: RawMember = self.api.get("/api/v1/users/me/").unwrap_or_default();
        let members: Vec<RawMember> = match self.api.list("/members/") {
            Ok(m) => m,
            Err(e) if e.starts_with("plane: ") && !e.starts_with(ERR_NOT_CONNECTED) => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut i = self.inner.lock().unwrap();
        for m in members {
            i.members.insert(m.id.clone(), Member { id: m.id.clone(), name: m.name(), is_bot: m.is_bot });
        }
        if !me.id.is_empty() {
            i.me = Member { id: me.id.clone(), name: me.name(), is_bot: false };
        }
        Ok(())
    }

    fn member(&self, id: &str, detail: Option<&RawMember>) -> Member {
        if let Some(d) = detail.filter(|d| !d.id.is_empty()) {
            return Member { id: d.id.clone(), name: d.name(), is_bot: d.is_bot };
        }
        let i = self.inner.lock().unwrap();
        i.members.get(id).cloned().unwrap_or(Member { id: id.to_string(), name: "Someone".into(), is_bot: false })
    }

    fn is_agent(&self, m: &Member) -> bool {
        let name = config::agent(&*self.host).name;
        m.is_bot || (!name.is_empty() && m.name.to_lowercase() == name.to_lowercase())
    }

    fn memberships(&self, path: &str) -> Result<Vec<String>, String> {
        let rows = self.api.list::<RawMembership>(path)?;
        Ok(rows.into_iter().map(|r| if r.issue.is_empty() { r.id } else { r.issue }).collect())
    }

    /// Whether a module is locked (or Relay can't say), so module
    /// membership has to be right for anything to be shown.
    fn module_locks(&self) -> bool {
        self.host.lock_state().map_or(true, |s| s.lockable.iter().any(|k| k.starts_with("module:")))
    }

    /// Whether the project's kept metadata lists a lockable module (or
    /// Relay can't say). Its membership is then never reused: an item added
    /// since would be in no module, and so shown. A module can only be locked
    /// once it has been listed, so the kept list is enough to tell.
    fn holds_lockable_module(&self, pid: &str) -> bool {
        let Some(m) = self.inner.lock().unwrap().meta.get(pid).cloned() else { return false };
        self.host.lock_state().map_or(true, |s| m.modules.iter().any(|md| s.lockable.contains(&module_key(&md.id))))
    }

    /// A module request's rows. With a module lock, a failure fails the
    /// sync: an empty answer would unlock the module's items. Without one,
    /// it reads as None.
    fn module_rows<T>(&self, result: Result<Vec<T>, String>) -> Result<Option<Vec<T>>, String> {
        match result {
            Ok(rows) => Ok(Some(rows)),
            Err(e) if modules_off(&e) => Ok(Some(Vec::new())),
            Err(e) if self.module_locks() => Err(e),
            Err(_) => Ok(None),
        }
    }

    fn project_meta(&self, pid: &str, force: bool) -> Result<Arc<Meta>, String> {
        if let Some(m) = self.inner.lock().unwrap().meta.get(pid)
            && !force
            && m.fetched.elapsed() < META_TTL
        {
            return Ok(m.clone());
        }
        let base = format!("/projects/{pid}");
        let mut states: Vec<RawState> = self.api.list(&format!("{base}/states/"))?;
        let labels: Vec<RawLabel> = self.api.list(&format!("{base}/labels/"))?;
        let modules: Option<Vec<RawModule>> = self.module_rows(self.api.list(&format!("{base}/modules/")))?;
        // Metadata missing a module's answer is used once, never kept.
        let mut partial = modules.is_none();
        // Cycles can be off for a project: errors read as none.
        let cycles: Vec<RawCycle> = self.api.list(&format!("{base}/cycles/")).unwrap_or_default();
        states.sort_by(|a, b| a.sequence.partial_cmp(&b.sequence).unwrap_or(std::cmp::Ordering::Equal));
        let mut m = Meta {
            states: states
                .into_iter()
                .map(|s| State { id: s.id, name: s.name, color: s.color, group: s.group, default: s.default })
                .collect(),
            labels: Vec::new(),
            modules: Vec::new(),
            cycles: Vec::new(),
            module_of: HashMap::new(),
            cycle_of: HashMap::new(),
            label_names: HashMap::new(),
            fetched: Instant::now(),
        };
        for l in labels {
            m.label_names.insert(l.id.clone(), l.name.clone());
            m.labels.push(Label { id: l.id, name: l.name, color: l.color });
        }
        for md in modules.unwrap_or_default() {
            let Some(items) = self.module_rows(self.memberships(&format!("{base}/modules/{}/module-issues/", md.id)))? else {
                // Not listed either: a module whose items are unknown can't
                // be offered for locking.
                partial = true;
                continue;
            };
            for item in items {
                m.module_of.entry(item).or_default().push(md.id.clone());
            }
            m.modules.push(Module { id: md.id, name: md.name, status: md.status, private: false, locked: false });
        }
        let today = today();
        for cy in cycles {
            // Only current and upcoming cycles are useful as a filter.
            let end: String = cy.end_date.chars().take(10).collect();
            if !end.is_empty() && end < today {
                continue;
            }
            for item in self.memberships(&format!("{base}/cycles/{}/cycle-issues/", cy.id)).unwrap_or_default() {
                m.cycle_of.entry(item).or_default().push(cy.id.clone());
            }
            m.cycles.push(Cycle { id: cy.id, name: cy.name, start_date: cy.start_date, end_date: cy.end_date });
        }
        let m = Arc::new(m);
        if !partial {
            self.inner.lock().unwrap().meta.insert(pid.to_string(), m.clone());
        }
        Ok(m)
    }

    fn sync_project(&self, rp: &RawProject, force: bool) -> Result<Project, String> {
        // Items before membership: one created between the two requests is
        // then left for the next sync, not listed without its module.
        let raw: Vec<RawItem> = self.api.list(&format!("/projects/{}/work-items/", rp.id))?;
        let m = self.project_meta(&rp.id, force || self.holds_lockable_module(&rp.id))?;
        let state_name: HashMap<&str, String> = m.states.iter().map(|s| (s.id.as_str(), s.name.to_lowercase())).collect();
        let agent_label = config::agent(&*self.host).label.to_lowercase();
        let mut p = Project {
            id: rp.id.clone(),
            name: rp.name.clone(),
            identifier: rp.identifier.clone(),
            states: m.states.clone(),
            labels: m.labels.clone(),
            modules: m.modules.clone(),
            cycles: m.cycles.clone(),
            items: Vec::with_capacity(raw.len()),
            ..Default::default()
        };
        for ri in raw.iter().filter(|ri| ri.archived_at.is_empty()) {
            let mut it = self.to_item(rp, &m, ri);
            if !agent_label.is_empty()
                && it.label_ids.iter().any(|l| m.label_names.get(l).is_some_and(|n| n.to_lowercase() == agent_label))
            {
                it.agent = true;
            }
            if state_name.get(it.state_id.as_str()).is_some_and(|n| THREAD_STATES.contains(&n.as_str()))
                && let Ok(th) = self.thread(&rp.id, ri)
            {
                it.comment_count = th.count;
                it.last_comment_at = th.last_at;
                it.last_comment_by_agent = th.last_agent;
                it.agent = it.agent || th.any_agent;
            }
            p.items.push(it);
        }
        Ok(p)
    }

    fn to_item(&self, rp: &RawProject, m: &Meta, ri: &RawItem) -> Item {
        let mut it = Item {
            id: ri.id.clone(),
            project_id: rp.id.clone(),
            key: format!("{}-{}", rp.identifier, ri.sequence_id),
            name: ri.name.clone(),
            state_id: ri.state.clone(),
            priority: if ri.priority.is_empty() { "none".into() } else { ri.priority.clone() },
            label_ids: ri.labels.clone(),
            module_ids: m.module_of.get(&ri.id).cloned().unwrap_or_default(),
            cycle_ids: m.cycle_of.get(&ri.id).cloned().unwrap_or_default(),
            target_date: ri.target_date.clone(),
            created_at: ri.created_at.clone(),
            updated_at: ri.updated_at.clone(),
            completed_at: ri.completed_at.clone(),
            ..Default::default()
        };
        if it.module_ids.is_empty() {
            it.module_ids = ri.module_ids.clone();
            if !ri.module.is_empty() {
                it.module_ids.push(ri.module.clone());
            }
        }
        if it.cycle_ids.is_empty() && !ri.cycle.is_empty() {
            it.cycle_ids = vec![ri.cycle.clone()];
        }
        it.created_by = self.member(&ri.created_by, ri.created_by_detail.as_ref()).name;
        it
    }

    /// An item's comments in summary, kept until the item changes.
    fn thread(&self, pid: &str, ri: &RawItem) -> Result<Thread, String> {
        if let Some(th) = self.inner.lock().unwrap().threads.get(&ri.id)
            && th.updated_at == ri.updated_at
            && th.fetched.elapsed() < THREAD_TTL
        {
            return Ok(th.clone());
        }
        let comments = self.comments(pid, &ri.id)?;
        let last = comments.last();
        let th = Thread {
            updated_at: ri.updated_at.clone(),
            count: comments.len() as i64,
            last_at: last.map(|c| c.created_at.clone()).unwrap_or_default(),
            last_agent: last.is_some_and(|c| c.agent),
            any_agent: comments.iter().any(|c| c.agent),
            fetched: Instant::now(),
        };
        self.inner.lock().unwrap().threads.insert(ri.id.clone(), th.clone());
        Ok(th)
    }

    fn comments(&self, pid: &str, id: &str) -> Result<Vec<Comment>, String> {
        let raw: Vec<RawComment> = self.api.list(&format!("/projects/{pid}/work-items/{id}/comments/"))?;
        let mut out: Vec<Comment> = raw
            .into_iter()
            .map(|rc| {
                let author = if rc.actor.is_empty() { &rc.created_by } else { &rc.actor };
                let m = self.member(author, rc.actor_detail.as_ref());
                let agent = self.is_agent(&m);
                Comment { id: rc.id, html: rc.comment_html, created_at: rc.created_at, author: m, agent }
            })
            .collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(out)
    }

    fn project_for(&self, pid: &str, force: bool) -> Result<(RawProject, Arc<Meta>), String> {
        let m = self.project_meta(pid, force)?;
        let i = self.inner.lock().unwrap();
        let rp = i
            .last
            .projects
            .iter()
            .find(|p| p.id == pid)
            .map(|p| RawProject { id: p.id.clone(), name: p.name.clone(), identifier: p.identifier.clone(), archived_at: String::new() })
            .unwrap_or(RawProject { id: pid.to_string(), ..Default::default() });
        Ok((rp, m))
    }

    /// One item with its description, comments and activity.
    pub fn detail(&self, pid: &str, id: &str) -> Result<ItemDetail, String> {
        let ri: RawItem = self.api.get(&format!("/projects/{pid}/work-items/{id}/"))?;
        // The item may have joined a locked module since the last sync.
        let (rp, m) = self.project_for(pid, self.holds_lockable_module(pid))?;
        let mut d = ItemDetail { item: self.to_item(&rp, &m, &ri), description_html: ri.description_html.clone(), ..Default::default() };
        d.comments = self.comments(pid, id)?;
        d.item.agent = d.comments.iter().any(|c| c.agent);
        if let Ok(acts) = self.api.list::<RawActivity>(&format!("/projects/{pid}/work-items/{id}/activities/")) {
            for a in acts.into_iter().filter(|a| a.field != "comment" && !a.verb.is_empty()) {
                let actor = self.member(&a.actor, a.actor_detail.as_ref());
                d.activity.push(Activity {
                    id: a.id,
                    actor,
                    verb: a.verb,
                    field: a.field,
                    old_value: a.old_value,
                    new_value: a.new_value,
                    created_at: a.created_at,
                });
            }
            d.activity.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        }
        Ok(d)
    }

    pub fn update(&self, pid: &str, id: &str, p: &ItemPatch) -> Result<(), String> {
        if self.stale() {
            return Err(ERR_STALE.into());
        }
        let mut body = serde_json::Map::new();
        if let Some(v) = &p.name {
            body.insert("name".into(), json!(v));
        }
        if let Some(v) = &p.state_id {
            body.insert("state".into(), json!(v));
        }
        if let Some(v) = &p.priority {
            body.insert("priority".into(), json!(v));
        }
        if let Some(v) = &p.label_ids {
            body.insert("labels".into(), json!(v));
        }
        if let Some(v) = &p.target_date {
            body.insert("target_date".into(), if v.is_empty() { Value::Null } else { json!(v) });
        }
        self.api.send("PATCH", &format!("/projects/{pid}/work-items/{id}/"), Some(&Value::Object(body))).map(drop)
    }

    pub fn create(&self, n: &NewItem) -> Result<Item, String> {
        if self.stale() {
            return Err(ERR_STALE.into());
        }
        let mut body = json!({"name": n.name});
        if !n.state_id.is_empty() {
            body["state"] = json!(n.state_id);
        }
        if !n.priority.is_empty() {
            body["priority"] = json!(n.priority);
        }
        if !n.description_html.is_empty() {
            body["description_html"] = json!(n.description_html);
        }
        let v = self.api.send("POST", &format!("/projects/{}/work-items/", n.project_id), Some(&body))?;
        let ri: RawItem = serde_json::from_value(v).map_err(|e| format!("plane: bad reply: {e}"))?;
        // Kept metadata will do: a new item is in no module, and failing here,
        // with the item already created, would invite a duplicate.
        let (rp, m) = self.project_for(&n.project_id, false)?;
        Ok(self.to_item(&rp, &m, &ri))
    }

    pub fn comment(&self, pid: &str, id: &str, html: &str) -> Result<(), String> {
        if self.stale() {
            return Err(ERR_STALE.into());
        }
        self.inner.lock().unwrap().threads.remove(id);
        let body = json!({"comment_html": html});
        self.api.send("POST", &format!("/projects/{pid}/work-items/{id}/comments/"), Some(&body)).map(drop)
    }

    /// Ticks or unticks one checklist item: re-reads the description from
    /// Plane and changes only that item.
    pub fn set_task(&self, pid: &str, id: &str, index: i64, checked: bool) -> Result<(), String> {
        if self.stale() {
            return Err(ERR_STALE.into());
        }
        let ri: RawItem = self.api.get(&format!("/projects/{pid}/work-items/{id}/"))?;
        let next = checklist::set_task(&ri.description_html, index, checked)?;
        let body = json!({"description_html": next});
        self.api.send("PATCH", &format!("/projects/{pid}/work-items/{id}/"), Some(&body)).map(drop)
    }

    // The display cache.

    fn save_cache(&self, snap: &Snapshot) -> Result<(), String> {
        if !snap.connected || !snap.error.is_empty() || !snap.synced() {
            return Ok(());
        }
        let raw = serde_json::to_vec(snap).map_err(|e| e.to_string())?;
        let parts: Vec<&[u8]> = raw.chunks(CACHE_PART).collect();
        let old = self.cache_parts();
        for (n, part) in parts.iter().enumerate() {
            self.host.store(&format!("cache/{n}"), Some(part))?;
        }
        for n in parts.len()..old {
            self.host.store(&format!("cache/{n}"), None)?;
        }
        let meta = json!({"parts": parts.len(), "workspace": snap.workspace});
        self.host.store(CACHE_META, Some(meta.to_string().as_bytes()))
    }

    fn cache_parts(&self) -> usize {
        self.host
            .load(CACHE_META)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["parts"].as_u64())
            .unwrap_or(0) as usize
    }

    fn load_cache(&self, workspace: &str) -> Option<Snapshot> {
        let meta: Value = serde_json::from_slice(&self.host.load(CACHE_META)?).ok()?;
        if meta["workspace"].as_str() != Some(workspace) {
            return None;
        }
        let mut raw = Vec::new();
        for n in 0..meta["parts"].as_u64()? {
            raw.extend(self.host.load(&format!("cache/{n}"))?);
        }
        let mut snap: Snapshot = serde_json::from_slice(&raw).ok()?;
        if snap.workspace != workspace {
            return None;
        }
        snap.cached = true;
        snap.error.clear();
        Some(snap)
    }

    pub fn clear_cache(&self) {
        let parts = self.cache_parts();
        let _ = self.host.store(CACHE_META, None);
        for n in 0..parts {
            let _ = self.host.store(&format!("cache/{n}"), None);
        }
    }

    /// Shows the last synced board until the first sync of this run
    /// replaces it. True if it did.
    pub fn load_cached(&self) -> bool {
        if !self.connected() {
            return false;
        }
        let Some(mut snap) = self.load_cache(&self.workspace()) else {
            return false;
        };
        snap.app_url = self.app_url();
        let mut i = self.inner.lock().unwrap();
        if i.last.synced() && !i.last.cached {
            return false;
        }
        i.last = snap;
        true
    }
}
