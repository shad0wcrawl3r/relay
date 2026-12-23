//! The connection to relay-core, Relay's Go backend (`go build -tags core`).
//!
//! The UI starts the core with one end of a socketpair as fd 3: no socket
//! path, port or token, and nothing else can connect. Messages are JSON, one
//! per line (see internal/rpc). When this side closes, the core shuts down.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

type Pending = Arc<Mutex<HashMap<u64, async_channel::Sender<Result<Value>>>>>;

pub struct Core {
    out: Mutex<UnixStream>,
    next: AtomicU64,
    pending: Pending,
    child: Mutex<Child>,
}

/// An event from the core, e.g. "plane:snapshot".
pub struct Event {
    pub name: String,
    pub data: Value,
}

#[derive(Deserialize)]
struct Incoming {
    id: Option<u64>,
    result: Option<Value>,
    error: Option<String>,
    event: Option<String>,
    data: Option<Value>,
}

/// Where relay-core is: $RELAY_CORE, else next to this executable.
pub fn core_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RELAY_CORE") {
        return p.into();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.with_file_name("relay-core")
}

impl Core {
    /// Starts relay-core. Events arrive on the returned channel.
    pub fn start() -> Result<(Arc<Core>, async_channel::Receiver<Event>)> {
        let path = core_path();
        let (ours, theirs) = UnixStream::pair()?;
        let fd = theirs.as_raw_fd();
        let mut cmd = Command::new(&path);
        cmd.stdin(Stdio::null());
        // The Plane plugin serves Plane: relay-core's own copy stays quiet.
        if crate::plugins::exec_serves(crate::plugins::catalog(), "PlaneService") {
            cmd.env("RELAY_PLANE_BY_PLUGIN", "1");
        }
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                // dup2 clears close-on-exec on the copy, so fd 3 survives
                // exec; when the socket already is fd 3, clear it directly.
                let ok = if fd == 3 {
                    libc::fcntl(3, libc::F_SETFD, 0) == 0
                } else {
                    libc::dup2(fd, 3) == 3
                };
                if !ok {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().with_context(|| format!("starting {}", path.display()))?;
        drop(theirs);

        let (events_tx, events) = async_channel::unbounded();
        let pending: Pending = Arc::default();
        let reader = ours.try_clone()?;
        let core = Arc::new(Core {
            out: Mutex::new(ours),
            next: AtomicU64::new(1),
            pending: pending.clone(),
            child: Mutex::new(child),
        });

        std::thread::Builder::new().name("relay-core".into()).spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                let Ok(msg) = serde_json::from_str::<Incoming>(&line) else { continue };
                if let Some(name) = msg.event {
                    let _ = events_tx.send_blocking(Event { name, data: msg.data.unwrap_or(Value::Null) });
                } else if let Some(id) = msg.id {
                    if let Some(tx) = pending.lock().unwrap().remove(&id) {
                        let r = match msg.error {
                            Some(e) => Err(anyhow!(e)),
                            None => Ok(msg.result.unwrap_or(Value::Null)),
                        };
                        let _ = tx.try_send(r);
                    }
                }
            }
            // The core is gone: fail every call still waiting.
            for (_, tx) in pending.lock().unwrap().drain() {
                let _ = tx.try_send(Err(anyhow!("relay-core stopped")));
            }
        })?;
        Ok((core, events))
    }

    /// Calls `Service.Method` with JSON arguments.
    pub fn call(&self, method: &str, args: Vec<Value>) -> impl Future<Output = Result<Value>> + use<> {
        // A method a plugin serves goes to it, not relay-core; one still
        // starting is waited for (Posts opening at launch).
        let to_plugin = crate::plugins::serving_plugin(method).map(|id| {
            let (method, args) = (method.to_string(), args.clone());
            async move {
                let p = match crate::plugin_host::running(&id) {
                    Some(p) => p,
                    None => wait_for_plugin(id.clone()).await.ok_or_else(|| format!("the {id} plugin isn't running"))?,
                };
                p.call(&method, args).await
            }
        });
        // A method whose plugin is off never reaches relay-core.
        let allowed = if to_plugin.is_some() { Ok(()) } else { crate::plugins::check_core_call(method) };
        let direct = (allowed.is_ok() && to_plugin.is_none()).then(|| self.call_core(method, args));
        let method = method.to_string();
        async move {
            if let Some(call) = to_plugin {
                return call.await.map_err(|e| anyhow!("{method}: {e}"));
            }
            allowed.map_err(|e| anyhow!(e))?;
            match direct {
                Some(call) => call.await,
                None => Err(anyhow!("{method}: not sent")),
            }
        }
    }

    /// Calls relay-core itself, whatever any plugin claims to serve. The
    /// plugin bridge and the secret fields use this: what they send must
    /// never be routed to a plugin.
    pub fn call_core(&self, method: &str, args: Vec<Value>) -> impl Future<Output = Result<Value>> + use<> {
        let (tx, rx) = async_channel::bounded(1);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().unwrap().insert(id, tx);
        let line = serde_json::json!({ "id": id, "method": method, "args": args }).to_string() + "\n";
        let sent = self.out.lock().unwrap().write_all(line.as_bytes());
        if sent.is_err() {
            self.pending.lock().unwrap().remove(&id);
        }
        let method = method.to_string();
        async move {
            sent.with_context(|| format!("{method}: relay-core isn't running"))?;
            rx.recv().await.map_err(|_| anyhow!("relay-core stopped"))?
        }
    }

    /// Like `call`, decoding the result.
    pub fn get<T: DeserializeOwned>(
        &self,
        method: &str,
        args: Vec<Value>,
    ) -> impl Future<Output = Result<T>> + use<T> {
        let call = self.call(method, args);
        let method = method.to_string();
        async move {
            let v = call.await?;
            serde_json::from_value(v).with_context(|| format!("{method}: unexpected reply"))
        }
    }
}

/// How long a call waits for its plugin to start.
const PLUGIN_START_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// The plugin once it's running, or None if it doesn't start in time.
fn wait_for_plugin(id: String) -> impl Future<Output = Option<std::sync::Arc<relay_plugin::process::Plugin>>> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let until = std::time::Instant::now() + PLUGIN_START_WAIT;
        let found = loop {
            if let Some(p) = crate::plugin_host::running(&id) {
                break Some(p);
            }
            if std::time::Instant::now() > until {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let _ = tx.try_send(found);
    });
    async move { rx.recv().await.ok().flatten() }
}

impl Drop for Core {
    fn drop(&mut self) {
        // Closing our end makes the core shut its services down and exit.
        let _ = self.out.lock().unwrap().shutdown(std::net::Shutdown::Both);
        // Give it a moment to stop its services (terminal sessions, sync),
        // then make sure it's gone.
        let mut child = self.child.lock().unwrap();
        for _ in 0..40 {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
