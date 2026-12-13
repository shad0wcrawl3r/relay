//! The host side of a running plugin (design/plugins-native.md §1).
//!
//! The host starts the plugin with one end of a socketpair as fd 3, checks
//! its `Plugin.Hello` answer, then reads its lines on a thread: answers to
//! our calls, its events, and its calls into the core, which pass the gate.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::gate;
use crate::manifest::Manifest;
use crate::wire::{self, Hello, HelloReply, Message};

/// Restart delays for a crashing plugin: 0.5 s, doubling, at most 30 s; reset after 60 s up.
#[derive(Debug, Default)]
pub struct Backoff {
    failures: u32,
    up_since: Option<Instant>,
}

impl Backoff {
    const FIRST: Duration = Duration::from_millis(500);
    const MAX: Duration = Duration::from_secs(30);
    const RESET_AFTER: Duration = Duration::from_secs(60);

    pub fn new() -> Self {
        Self::default()
    }

    /// The plugin started (or restarted) at `now`.
    pub fn started(&mut self, now: Instant) {
        self.up_since = Some(now);
    }

    /// The plugin died at `now`: how long to wait before restarting it.
    pub fn crashed(&mut self, now: Instant) -> Duration {
        if let Some(t) = self.up_since
            && now.saturating_duration_since(t) >= Self::RESET_AFTER
        {
            self.failures = 0;
        }
        let delay = Self::FIRST.saturating_mul(1 << self.failures.min(16)).min(Self::MAX);
        self.failures += 1;
        self.up_since = None;
        delay
    }
}

/// Answers a plugin's calls into the core, after the gate let them through.
pub type Handler = Arc<dyn Fn(&str, Vec<Value>) -> Result<Value, String> + Send + Sync>;

/// A plugin's events: (name, data).
pub type Events = async_channel::Receiver<(String, Value)>;

type Pending = Arc<Mutex<HashMap<u64, async_channel::Sender<Result<Value, String>>>>>;

/// How long a plugin has to answer the handshake.
const HANDSHAKE: Duration = Duration::from_secs(5);

/// Variables a plugin's environment keeps; everything else is cleared.
const KEEP_ENV: [&str; 4] = ["PATH", "HOME", "LANG", "TMPDIR"];

/// A running plugin. Dropping the last reference kills it.
pub struct Plugin {
    id: String,
    child: Mutex<Child>,
    out: Arc<Mutex<UnixStream>>,
    next: AtomicU64,
    pending: Pending,
}

impl Plugin {
    /// Starts a plugin and checks its handshake.
    /// Returns it with the receiver of its events.
    pub fn start(
        exec: &Path,
        manifest: &Manifest,
        relay_version: &str,
        handler: Handler,
    ) -> Result<(Arc<Plugin>, Events), String> {
        let fail = |e: std::io::Error| format!("starting {}: {e}", exec.display());
        let (ours, theirs) = UnixStream::pair().map_err(fail)?;

        let mut cmd = Command::new(exec);
        cmd.env_clear();
        for name in KEEP_ENV {
            if let Some(v) = std::env::var_os(name) {
                cmd.env(name, v);
            }
        }
        cmd.env("RELAY_PLUGIN_ID", &manifest.id)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let fd = theirs.as_raw_fd();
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
        let mut child = cmd.spawn().map_err(fail)?;
        drop(theirs);

        let mut reader = match handshake(&ours, manifest, relay_version) {
            Ok(reader) => reader,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };

        let writer = match ours.try_clone() {
            Ok(w) => Arc::new(Mutex::new(w)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail(e));
            }
        };
        let (events_tx, events) = async_channel::unbounded();
        let pending: Pending = Arc::default();
        let plugin = Arc::new(Plugin {
            id: manifest.id.clone(),
            child: Mutex::new(child),
            out: writer.clone(),
            next: AtomicU64::new(1),
            pending: pending.clone(),
        });

        let manifest = manifest.clone();
        std::thread::Builder::new()
            .name(format!("plugin {}", manifest.id))
            .spawn(move || {
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    match wire::decode(&line) {
                        Ok(Message::Response { id, result }) => {
                            if let Some(tx) = pending.lock().unwrap().remove(&id) {
                                let _ = tx.try_send(result);
                            }
                        }
                        Ok(Message::Event { event, data }) => {
                            let _ = events_tx.send_blocking((event, data));
                        }
                        Ok(Message::Request { id, method, args }) => {
                            let result = gate::check(&manifest, &method).and_then(|_| handler(&method, args));
                            let reply = wire::encode(&Message::Response { id, result });
                            let _ = writer.lock().unwrap().write_all(reply.as_bytes());
                        }
                        Err(_) => {}
                    }
                }
                for (_, tx) in pending.lock().unwrap().drain() {
                    let _ = tx.try_send(Err("plugin stopped".into()));
                }
            })
            .map_err(fail)?;

        Ok((plugin, events))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().unwrap().id()
    }

    /// Whether the process is still running.
    pub fn alive(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }

    /// Calls a method the plugin serves.
    pub fn call(&self, method: &str, args: Vec<Value>) -> impl std::future::Future<Output = Result<Value, String>> + use<> {
        let rx = self.send(method, args);
        async move { rx?.recv().await.map_err(|_| "plugin stopped".to_string())? }
    }

    /// Calls a method the plugin serves and blocks until it answers.
    pub fn call_blocking(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.send(method, args)?.recv_blocking().map_err(|_| "plugin stopped".to_string())?
    }

    fn send(&self, method: &str, args: Vec<Value>) -> Result<async_channel::Receiver<Result<Value, String>>, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = async_channel::bounded(1);
        self.pending.lock().unwrap().insert(id, tx);
        let line = wire::encode(&Message::Request { id, method: method.into(), args });
        if self.out.lock().unwrap().write_all(line.as_bytes()).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(format!("{method}: the plugin isn't running"));
        }
        Ok(rx)
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Sends `Plugin.Hello` and checks the answer.
/// Returns the reader, which may already hold the plugin's next lines.
fn handshake(ours: &UnixStream, manifest: &Manifest, relay_version: &str) -> Result<BufReader<UnixStream>, String> {
    let hello = Hello { protocol: wire::PROTOCOL, relay_version: relay_version.into(), plugin_id: manifest.id.clone() };
    let bad = |_| "bad handshake".to_string();
    (&*ours)
        .write_all(wire::encode(&wire::hello_request(0, &hello)).as_bytes())
        .map_err(|_| "no handshake from the plugin".to_string())?;
    ours.set_read_timeout(Some(HANDSHAKE)).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(ours.try_clone().map_err(|e| e.to_string())?);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(n) if n > 0 => {}
        _ => return Err("no handshake from the plugin".into()),
    }
    let reply = match wire::decode(&line) {
        Ok(Message::Response { id: 0, result: Ok(v) }) => v,
        Ok(Message::Response { id: 0, result: Err(e) }) => return Err(format!("handshake refused: {e}")),
        _ => return Err("bad handshake".into()),
    };
    let reply: HelloReply = serde_json::from_value(reply).map_err(bad)?;
    wire::check_reply(&hello, &reply)?;
    ours.set_read_timeout(None).map_err(|e| e.to_string())?;
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn delays_double_up_to_the_cap() {
        let mut b = Backoff::new();
        let now = Instant::now();
        let delays: Vec<Duration> = (0..8).map(|_| b.crashed(now)).collect();
        assert_eq!(delays, [ms(500), ms(1000), ms(2000), ms(4000), ms(8000), ms(16000), ms(30000), ms(30000)]);
        for _ in 0..100 {
            assert_eq!(b.crashed(now), ms(30000));
        }
    }

    #[test]
    fn a_long_run_resets_the_delay() {
        let mut b = Backoff::new();
        let t = Instant::now();
        b.crashed(t);
        b.crashed(t);
        b.started(t);
        assert_eq!(b.crashed(t + Duration::from_secs(61)), ms(500));
    }

    #[test]
    fn a_short_run_does_not() {
        let mut b = Backoff::new();
        let t = Instant::now();
        b.crashed(t);
        b.crashed(t);
        b.started(t);
        assert_eq!(b.crashed(t + Duration::from_secs(10)), ms(2000));
    }
}
