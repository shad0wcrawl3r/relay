//! Locked projects and modules, as internal/plane/locks.go. Relay keeps the
//! locks (`Locked.State`): which keys are lockable (`[privacy] LOCKED`) and
//! which are unlocked until when. Locked data stays in memory and in the
//! encrypted cache but never reaches the UI until unlocked. Without a lock
//! state from Relay, everything counts as locked.

use std::collections::HashSet;

use relay_plugin::process::LockState;

use crate::model::{Item, Project, Snapshot};

pub const ERR_LOCKED: &str = "this is locked; unlock it first";

pub fn project_key(identifier: &str) -> String {
    format!("project:{}", identifier.to_uppercase())
}

pub fn module_key(id: &str) -> String {
    format!("module:{id}")
}

/// The lock state at a moment.
#[derive(Clone, Debug)]
pub struct Locks {
    /// None when Relay couldn't say: everything is locked then.
    pub state: Option<LockState>,
    /// Unix milliseconds.
    pub now_ms: i64,
}

impl Locks {
    pub fn new(state: Option<LockState>, now_ms: i64) -> Locks {
        Locks { state, now_ms }
    }

    /// Whether key is configured as lockable (fails closed).
    pub fn lockable(&self, key: &str) -> bool {
        self.state.as_ref().is_none_or(|s| s.lockable.iter().any(|k| k == key))
    }

    /// Lockable and not unlocked right now.
    pub fn locked(&self, key: &str) -> bool {
        match &self.state {
            None => true,
            Some(s) => {
                s.lockable.iter().any(|k| k == key) && s.unlocked.get(key).is_none_or(|until| *until <= self.now_ms)
            }
        }
    }

    /// The snapshot without locked projects' items and locked modules'
    /// items, with what's lockable and locked marked. `snap` isn't changed.
    pub fn redact(&self, snap: &Snapshot) -> Snapshot {
        let mut out = snap.clone();
        out.projects = snap.projects.iter().map(|p| self.redact_project(p)).collect();
        out
    }

    fn redact_project(&self, p: &Project) -> Project {
        let pk = project_key(&p.identifier);
        let mut p = p.clone();
        p.private = self.lockable(&pk);
        p.locked = self.locked(&pk);
        p.hidden_items = 0;
        if p.locked {
            p.items.clear();
            p.modules.clear();
            p.cycles.clear();
            p.labels.clear();
            return p;
        }
        let mut hidden = HashSet::new();
        for m in &mut p.modules {
            let mk = module_key(&m.id);
            m.private = self.lockable(&mk);
            m.locked = self.locked(&mk);
            if m.locked {
                hidden.insert(m.id.clone());
            }
        }
        if !hidden.is_empty() {
            let before = p.items.len();
            p.items.retain(|it| !it.module_ids.iter().any(|m| hidden.contains(m)));
            p.hidden_items = before - p.items.len();
        }
        p
    }

    /// Whether any of an item's modules is locked, for an item read after
    /// the snapshot `allowed` judged.
    pub fn in_locked_module(&self, it: &Item) -> bool {
        it.module_ids.iter().any(|m| self.locked(&module_key(m)))
    }

    /// Whether an item (or, with `item_id` empty, a project) may be used,
    /// judged against the full snapshot.
    pub fn allowed(&self, snap: &Snapshot, project_id: &str, item_id: &str) -> bool {
        let Some(p) = snap.projects.iter().find(|p| p.id == project_id) else {
            // Not synced: nothing to leak, and Plane says if it exists.
            return self.state.is_some();
        };
        if self.locked(&project_key(&p.identifier)) {
            return false;
        }
        if item_id.is_empty() {
            return true;
        }
        match p.items.iter().find(|it| it.id == item_id) {
            Some(it) => !it.module_ids.iter().any(|m| self.locked(&module_key(m))),
            None => true,
        }
    }
}

impl Locks {
    /// The keys unlocked right now, sorted.
    pub fn unlocked_now(&self) -> Vec<String> {
        let Some(s) = &self.state else { return Vec::new() };
        let mut keys: Vec<String> =
            s.unlocked.iter().filter(|(k, until)| **until > self.now_ms && s.lockable.contains(k)).map(|(k, _)| k.clone()).collect();
        keys.sort();
        keys
    }
}

/// The lock keys of an item's project and modules, for the AI privacy
/// check. Pass the full snapshot. An unknown item gives its project's key
/// only; an unknown project gives none, which Relay treats as private.
pub fn privacy_keys(snap: &Snapshot, project_id: &str, item_id: &str) -> Vec<String> {
    let Some(p) = snap.projects.iter().find(|p| p.id == project_id) else {
        return Vec::new();
    };
    let mut keys = vec![project_key(&p.identifier)];
    if let Some(it) = p.items.iter().find(|it| it.id == item_id) {
        keys.extend(it.module_ids.iter().map(|m| module_key(m)));
    }
    keys
}

/// Whether an item is in a lockable project or module, unlocked or not.
pub fn lockable_item(locks: &Locks, p: &Project, it: &Item) -> bool {
    locks.lockable(&project_key(&p.identifier)) || it.module_ids.iter().any(|m| locks.lockable(&module_key(m)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Module;

    fn snap() -> Snapshot {
        Snapshot {
            projects: vec![
                Project {
                    id: "p1".into(),
                    identifier: "eng".into(),
                    items: vec![Item { id: "e1".into(), ..Default::default() }],
                    modules: vec![Module { id: "m0".into(), ..Default::default() }],
                    ..Default::default()
                },
                Project {
                    id: "p2".into(),
                    identifier: "WEB".into(),
                    modules: vec![Module { id: "m1".into(), ..Default::default() }, Module { id: "m2".into(), ..Default::default() }],
                    items: vec![
                        Item { id: "w1".into(), ..Default::default() },
                        Item { id: "w2".into(), module_ids: vec!["m1".into()], ..Default::default() },
                        Item { id: "w3".into(), module_ids: vec!["m2".into(), "m1".into()], ..Default::default() },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn state(unlocked: &[(&str, i64)]) -> Option<LockState> {
        Some(LockState {
            lockable: vec!["project:ENG".into(), "module:m1".into()],
            unlocked: unlocked.iter().map(|(k, t)| (k.to_string(), *t)).collect(),
            auto_lock_minutes: 15,
            ..Default::default()
        })
    }

    #[test]
    fn redacts_locked_projects_and_modules() {
        let s = snap();
        let r = Locks::new(state(&[]), 1000).redact(&s);
        let eng = &r.projects[0];
        assert!(eng.private && eng.locked && eng.items.is_empty() && eng.modules.is_empty());
        let web = &r.projects[1];
        assert!(!web.private && !web.locked);
        assert_eq!(web.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["w1"]);
        assert_eq!(web.hidden_items, 2);
        assert!(web.modules[0].private && web.modules[0].locked && !web.modules[1].private);
        assert_eq!(s.projects[0].items.len(), 1, "the input is left alone");
    }

    #[test]
    fn unlocks_expire() {
        let s = snap();
        let l = Locks::new(state(&[("project:ENG", 2000), ("module:m1", 2000)]), 1000);
        let r = l.redact(&s);
        assert!(r.projects[0].private && !r.projects[0].locked && r.projects[0].items.len() == 1);
        assert_eq!(r.projects[1].items.len(), 3);
        assert!(l.allowed(&s, "p1", "e1") && l.allowed(&s, "p2", "w2"));
        let later = Locks::new(l.state.clone(), 2000);
        assert!(later.locked("project:ENG"));
        assert!(!later.allowed(&s, "p1", ""));
        assert!(!later.allowed(&s, "p2", "w3"));
        assert!(later.allowed(&s, "p2", "w1"));
    }

    #[test]
    fn without_a_lock_state_everything_is_locked() {
        let l = Locks::new(None, 0);
        let r = l.redact(&snap());
        assert!(r.projects.iter().all(|p| p.locked && p.items.is_empty()));
        assert!(!l.allowed(&snap(), "p2", "w1"));
        assert!(!l.allowed(&snap(), "nope", ""));
    }

    #[test]
    fn keys_for_the_ai_check() {
        let s = snap();
        assert_eq!(privacy_keys(&s, "p2", "w3"), ["project:WEB", "module:m2", "module:m1"]);
        assert_eq!(privacy_keys(&s, "p2", "zz"), ["project:WEB"]);
        assert!(privacy_keys(&s, "nope", "w3").is_empty());
        let l = Locks::new(state(&[]), 0);
        assert!(lockable_item(&l, &s.projects[1], &s.projects[1].items[1]));
        assert!(!lockable_item(&l, &s.projects[1], &s.projects[1].items[0]));
    }
}
