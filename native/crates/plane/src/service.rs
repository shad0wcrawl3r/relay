//! PlaneService, as planeservice.go: the same method names and JSON, so the
//! UI calls it the way it called relay-core. It polls on the configured
//! interval and pushes each snapshot as `plane:snapshot`. Logs carry counts
//! and errors only; project content and lock names never reach them.

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use jiff::Timestamp;
use relay_plugin::process::LockState;
use serde_json::{Value, json};

use crate::client::Client;
use crate::config;
use crate::host::Host;
use crate::locks::{ERR_LOCKED, Locks, module_key, project_key};
use crate::model::{ItemPatch, NewItem, Project, Snapshot};
use crate::plan::{BufferPlan, PROJECT_ID};

/// The palette names a project can be given in Settings.
pub const COLORS: [&str; 8] = ["blue", "purple", "teal", "green", "amber", "orange", "rose", "zinc"];
/// How often lock expiry is checked.
const LOCK_WATCH: Duration = Duration::from_secs(10);

pub(crate) fn arg(args: &[Value], i: usize) -> &Value {
    args.get(i).unwrap_or(&Value::Null)
}

pub(crate) fn arg_str(args: &[Value], i: usize) -> String {
    arg(args, i).as_str().unwrap_or("").to_string()
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Orders projects, gives them their colours and picks the quick capture
/// project, from `[projects]`: projects in the saved order first, in that
/// order, then the rest by name.
pub fn arrange(mut snap: Snapshot, c: &config::ProjectsConfig) -> Snapshot {
    let rank = |p: &Project| c.order.iter().position(|id| id.eq_ignore_ascii_case(&p.identifier));
    for p in &mut snap.projects {
        p.color = c
            .colors
            .iter()
            .find(|(id, color)| id.eq_ignore_ascii_case(&p.identifier) && COLORS.contains(&color.as_str()))
            .map(|(_, color)| color.clone())
            .unwrap_or_default();
    }
    snap.projects.sort_by(|a, b| match (rank(a), rank(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    snap.capture_project = snap
        .projects
        .iter()
        .rfind(|p| p.identifier.eq_ignore_ascii_case(&c.capture))
        .map(|p| p.id.clone())
        .unwrap_or_default();
    snap
}

pub struct PlaneService {
    pub client: Arc<Client>,
    host: Arc<dyn Host>,
    pub plan: BufferPlan,
    sync_lock: Mutex<()>,
    kick: SyncSender<()>,
    kicked: Mutex<Option<Receiver<()>>>,
    /// The unlocked keys last shown, to notice an unlock expiring.
    shown_unlocks: Mutex<Vec<String>>,
}

impl PlaneService {
    pub fn new(client: Arc<Client>, host: Arc<dyn Host>) -> Arc<PlaneService> {
        let (kick, kicked) = sync_channel(1);
        let plan = BufferPlan::new(host.clone());
        Arc::new(PlaneService {
            client,
            host,
            plan,
            sync_lock: Mutex::new(()),
            kick,
            kicked: Mutex::new(Some(kicked)),
            shown_unlocks: Mutex::new(Vec::new()),
        })
    }

    /// Starts showing the cache, polling and watching for expired unlocks.
    pub fn start(self: &Arc<Self>) {
        self.client.load_cached();
        let w = Arc::downgrade(self);
        let kicked = self.kicked.lock().unwrap().take();
        if let Some(kicked) = kicked {
            std::thread::spawn(move || poll(w, kicked));
        }
        let w = Arc::downgrade(self);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(LOCK_WATCH);
                match w.upgrade() {
                    Some(s) => s.watch_locks(),
                    None => return,
                }
            }
        });
    }

    /// Reloads the Buffer board and sends the snapshot: Buffer signing in or
    /// out brings the board or takes it away without waiting for a sync.
    pub fn reload_plan(&self) {
        self.plan.refresh();
        self.emit();
    }

    /// Re-sends the snapshot when an unlock has expired (or the locks
    /// changed elsewhere), so locked content leaves the screen.
    pub fn watch_locks(&self) {
        let now = self.locks().unlocked_now();
        let mut shown = self.shown_unlocks.lock().unwrap();
        if *shown != now {
            *shown = now;
            drop(shown);
            self.host.log("info", "locks changed");
            self.emit();
        }
    }

    fn lock_state(&self) -> Option<LockState> {
        match self.host.lock_state() {
            Ok(s) => Some(s),
            Err(e) => {
                self.host.log("warn", &format!("no lock state from Relay: {e}"));
                None
            }
        }
    }

    pub fn locks(&self) -> Locks {
        Locks::new(self.lock_state(), Timestamp::now().as_millisecond())
    }

    fn emit(&self) {
        self.host.emit("plane:snapshot", json!(self.snapshot()));
    }

    /// Asks the poller for an early sync after a write.
    fn resync(&self) {
        let _ = self.kick.try_send(());
    }

    pub fn sync(&self, force: bool) -> Snapshot {
        let _g = self.sync_lock.lock().unwrap();
        let (snap, err) = self.client.sync(force);
        match err {
            None => self.host.log("debug", &format!("synced {} projects", snap.projects.len())),
            Some(e) => self.host.log("warn", &format!("sync failed: {e}")),
        }
        self.plan.refresh();
        let snap = self.present(snap);
        self.host.emit("plane:snapshot", json!(snap));
        snap
    }

    /// The last synced state, as the UI may see it.
    pub fn snapshot(&self) -> Snapshot {
        let mut snap = self.client.last();
        snap.connected = self.client.connected();
        snap.workspace = self.client.workspace();
        snap.app_url = self.client.app_url();
        self.present(snap)
    }

    /// Locked data removed, the Buffer board added, projects in the user's
    /// order.
    fn present(&self, mut snap: Snapshot) -> Snapshot {
        let state = self.host.lock_state();
        // Say why everything is locked, when Relay's settings are why.
        if let Err(e) = &state
            && e.contains("config.toml")
        {
            snap.error = e.clone();
        }
        let locks = Locks::new(state.ok(), Timestamp::now().as_millisecond());
        *self.shown_unlocks.lock().unwrap() = locks.unlocked_now();
        arrange(self.plan.apply(locks.redact(&snap)), &config::projects(&*self.host))
    }

    fn allowed(&self, project_id: &str, item_id: &str) -> bool {
        self.locks().allowed(&self.client.last(), project_id, item_id)
    }

    fn update_projects(&self, fields: Value) -> Result<(), String> {
        if let Err(e) = self.host.set_config("projects", fields) {
            self.host.log("error", &format!("could not save project settings: {e}"));
            return Err(e);
        }
        self.emit();
        Ok(())
    }

    fn plan_write<T>(&self, f: impl FnOnce(&BufferPlan) -> Result<T, String>) -> Result<T, String> {
        if !self.plan.on() {
            return Err("planning in Buffer is off; turn it on in Settings → Publishing".into());
        }
        let r = f(&self.plan);
        self.plan.refresh();
        self.emit();
        r
    }

    /// The display name of a lock key, for the OS prompt.
    fn lock_name(&self, key: &str) -> String {
        for p in self.client.last().projects {
            if key == project_key(&p.identifier) {
                return p.name;
            }
            if let Some(m) = p.modules.iter().find(|m| key == module_key(&m.id)) {
                return m.name.clone();
            }
        }
        String::new()
    }

    pub fn handle(self: &Arc<Self>, method: &str, args: &[Value]) -> Result<Value, String> {
        let s = |i| arg_str(args, i);
        match method {
            "Snapshot" => to_json(self.snapshot()),
            "SyncNow" => to_json(self.sync(false)),
            "BufferPlanning" => Ok(self.plan.setting()),
            "SetBufferPlanning" => {
                let enabled = arg(args, 0).as_bool().unwrap_or(false);
                if let Err(e) = self.host.set_config("planning", json!({"buffer": enabled, "bufferOrg": s(1)})) {
                    self.host.log("error", &format!("could not save the planning setting: {e}"));
                    return Err(e);
                }
                self.plan.refresh();
                self.emit();
                Ok(self.plan.setting())
            }
            "SetProjectOrder" => {
                let ids: Vec<String> = serde_json::from_value(arg(args, 0).clone()).unwrap_or_default();
                self.update_projects(json!({"order": ids})).map(|_| Value::Null)
            }
            "SetProjectColor" => {
                let (identifier, color) = (s(0), s(1));
                if !color.is_empty() && !COLORS.contains(&color.as_str()) {
                    return Err(format!("not a project colour: {color:?}"));
                }
                let mut colors = config::projects(&*self.host).colors;
                colors.retain(|id, _| !id.eq_ignore_ascii_case(&identifier));
                if !color.is_empty() {
                    colors.insert(identifier.to_lowercase(), color);
                }
                self.update_projects(json!({"colors": colors})).map(|_| Value::Null)
            }
            "SetCaptureProject" => self.update_projects(json!({"capture": s(0)})).map(|_| Value::Null),
            "Connect" => {
                let host = self.host.clone();
                if let Err(e) = self.client.connect(&|u| host.open_url(u)) {
                    self.host.log("warn", &format!("connect failed: {e}"));
                    return Err(e);
                }
                self.host.log("info", "connected");
                // Tell every view now: the first full sync can take a while.
                let mut snap = self.snapshot();
                snap.syncing = true;
                self.host.emit("plane:snapshot", json!(snap));
                let me = self.clone();
                std::thread::spawn(move || {
                    me.sync(true);
                });
                Ok(Value::Null)
            }
            "Disconnect" => {
                let r = self.client.disconnect();
                self.emit();
                r.map(|_| Value::Null)
            }
            "Detail" => {
                let (pid, id) = (s(0), s(1));
                if pid == PROJECT_ID {
                    return to_json(self.plan.detail(&id)?);
                }
                if !self.allowed(&pid, &id) {
                    return Err(ERR_LOCKED.into());
                }
                let detail = self.client.detail(&pid, &id)?;
                if self.locks().in_locked_module(&detail.item) {
                    return Err(ERR_LOCKED.into());
                }
                to_json(detail)
            }
            "Update" => {
                let (pid, id) = (s(0), s(1));
                let patch: ItemPatch = serde_json::from_value(arg(args, 2).clone()).map_err(|e| format!("bad patch: {e}"))?;
                if pid == PROJECT_ID {
                    return self.plan_write(|p| p.update(&id, &patch)).map(|_| Value::Null);
                }
                if !self.allowed(&pid, &id) {
                    return Err(ERR_LOCKED.into());
                }
                self.client.update(&pid, &id, &patch)?;
                self.resync();
                Ok(Value::Null)
            }
            "SetTask" => {
                let (pid, id) = (s(0), s(1));
                if pid == PROJECT_ID {
                    return Err("Buffer cards have no checklists".into());
                }
                if !self.allowed(&pid, &id) {
                    return Err(ERR_LOCKED.into());
                }
                let index = arg(args, 2).as_i64().ok_or("bad checklist index")?;
                self.client.set_task(&pid, &id, index, arg(args, 3).as_bool().unwrap_or(false)).map(|_| Value::Null)
            }
            "Create" => {
                let item: NewItem = serde_json::from_value(arg(args, 0).clone()).map_err(|e| format!("bad item: {e}"))?;
                if item.project_id == PROJECT_ID {
                    return to_json(self.plan_write(|p| p.create(&item))?);
                }
                if !self.allowed(&item.project_id, "") {
                    return Err(ERR_LOCKED.into());
                }
                let it = self.client.create(&item)?;
                self.resync();
                to_json(it)
            }
            "Comment" => {
                let (pid, id) = (s(0), s(1));
                if pid == PROJECT_ID {
                    return Err("Buffer cards don't have comments".into());
                }
                if !self.allowed(&pid, &id) {
                    return Err(ERR_LOCKED.into());
                }
                self.client.comment(&pid, &id, &s(2))?;
                self.resync();
                Ok(Value::Null)
            }
            "UnlockMethod" => Ok(self.lock_state().map(|st| json!(st.method)).unwrap_or(json!({"available": false, "biometry": "", "label": ""}))),
            "Unlock" => {
                let key = s(0);
                let st = self.lock_state().ok_or("Relay couldn't check the locks")?;
                if !Locks::new(Some(st), 0).lockable(&key) {
                    // Nothing to unlock, as Go's Unlock.
                    return Ok(Value::Null);
                }
                if let Err(e) = self.host.unlock(&key, &self.lock_name(&key)) {
                    self.host.log("info", "unlock refused");
                    return Err(e);
                }
                self.host.log("info", "unlocked");
                self.emit();
                Ok(Value::Null)
            }
            "Lock" => {
                self.host.log("info", "locked");
                self.host.lock(&s(0))?;
                self.emit();
                Ok(Value::Null)
            }
            "SetLockable" => {
                let key = s(0);
                if !key.starts_with("project:") && !key.starts_with("module:") {
                    return Err(format!("not a lockable key: {key:?}"));
                }
                self.host.set_lockable(&key, arg(args, 1).as_bool().unwrap_or(false))?;
                self.emit();
                Ok(Value::Null)
            }
            _ => Err(format!("unknown method PlaneService.{method}")),
        }
    }
}

fn poll(w: Weak<PlaneService>, kicked: Receiver<()>) {
    loop {
        let interval = match w.upgrade() {
            Some(s) => {
                s.sync(false);
                Duration::from_secs(config::sync(&*s.host).interval_seconds.max(30))
            }
            None => return,
        };
        match kicked.recv_timeout(interval) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arranges_by_order_then_name() {
        let p = |id: &str, ident: &str, name: &str| Project { id: id.into(), identifier: ident.into(), name: name.into(), ..Default::default() };
        let snap = Snapshot { projects: vec![p("1", "ZED", "zed"), p("2", "ab", "Alpha"), p("3", "WEB", "Web"), p("4", "OPS", "beta")], ..Default::default() };
        let c = config::ProjectsConfig {
            order: vec!["web".into(), "ZED".into()],
            colors: [("web".to_string(), "rose".to_string()), ("OPS".to_string(), "nope".to_string())].into(),
            capture: "ops".into(),
        };
        let out = arrange(snap, &c);
        assert_eq!(out.projects.iter().map(|p| p.identifier.as_str()).collect::<Vec<_>>(), ["WEB", "ZED", "ab", "OPS"]);
        assert_eq!(out.projects[0].color, "rose");
        assert_eq!(out.projects[3].color, "", "not a palette name");
        assert_eq!(out.capture_project, "4");
    }
}
