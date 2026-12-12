//! The sessions and the UIs connected to them.

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use term_proto::{Frame, ToUi};

use crate::session::Session;

/// Frames a client may have queued before it counts as stuck.
pub const QUEUE: usize = 4096;

/// A connected UI. Its frames go through a queue to a writer thread, so a
/// slow UI never blocks a shell.
pub struct Client {
    tx: SyncSender<Frame>,
    stream: UnixStream,
}

impl Client {
    pub fn new(tx: SyncSender<Frame>, stream: UnixStream) -> Self {
        Self { tx, stream }
    }

    /// Queues a frame; false (and the connection is closed) when the client
    /// is gone or too far behind.
    pub fn send(&self, f: Frame) -> bool {
        match self.tx.try_send(f) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                let _ = self.stream.shutdown(std::net::Shutdown::Both);
                false
            }
        }
    }
}

pub struct Hub {
    pub sessions: Mutex<BTreeMap<String, Arc<Session>>>,
    pub clients: Mutex<Vec<Arc<Client>>>,
    /// The UI's layout (ToHost::SetLayout), in memory only.
    pub layout: Mutex<serde_json::Value>,
    /// When the last client left or the last session ended.
    pub idle_since: Mutex<Option<Instant>>,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub {
            sessions: Mutex::new(BTreeMap::new()),
            clients: Mutex::new(vec![]),
            layout: Mutex::new(serde_json::Value::Null),
            idle_since: Mutex::new(Some(Instant::now())),
        })
    }

    pub fn list(&self) -> Vec<term_proto::Info> {
        let mut v: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|s| s.seq);
        v.iter().map(|s| s.info()).collect()
    }

    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// Tells every client the sessions changed.
    pub fn changed(&self) {
        let msg = Frame::control(&ToUi::Sessions { sessions: self.list() });
        self.clients.lock().unwrap().retain(|c| c.send(msg.clone()));
        self.check_idle();
    }

    pub fn add_client(&self, c: Arc<Client>) {
        self.clients.lock().unwrap().push(c);
        *self.idle_since.lock().unwrap() = None;
    }

    pub fn remove_client(&self, c: &Arc<Client>) {
        self.clients.lock().unwrap().retain(|x| !Arc::ptr_eq(x, c));
        for s in self.sessions.lock().unwrap().values() {
            s.detach(c);
        }
        self.check_idle();
    }

    /// Idle means no UI and no live shell: then the host may exit.
    fn check_idle(&self) {
        let idle = self.clients.lock().unwrap().is_empty()
            && self.sessions.lock().unwrap().values().all(|s| s.is_exited());
        let mut since = self.idle_since.lock().unwrap();
        match (idle, since.is_some()) {
            (true, false) => *since = Some(Instant::now()),
            (false, true) => *since = None,
            _ => {}
        }
    }
}
