//! The plugin side (design/plugins-native.md §1).
//!
//! A plugin executable calls `serve` with its handler. The host connected
//! fd 3 before starting it; `serve` answers the handshake there and then
//! runs each request on its own thread, so a handler can call the core.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::wire::{self, HelloReply, Message};

type Pending = Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>>;

/// What a handler can do besides answering: emit events, call the core.
pub struct Ctx {
    out: Arc<Mutex<UnixStream>>,
    next: AtomicU64,
    pending: Pending,
}

impl Ctx {
    fn new(out: UnixStream) -> Self {
        Self { out: Arc::new(Mutex::new(out)), next: AtomicU64::new(1), pending: Pending::default() }
    }

    fn write(&self, m: &Message) -> std::io::Result<()> {
        self.out.lock().unwrap().write_all(wire::encode(m).as_bytes())
    }

    /// Sends an event to the host.
    pub fn emit(&self, event: &str, data: Value) {
        let _ = self.write(&Message::Event { event: event.into(), data });
    }

    /// Calls a core method (Vault.Get, Log.Write, …) and waits for the answer.
    pub fn call_core(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        let gone = || "Relay isn't running".to_string();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if self.write(&Message::Request { id, method: method.into(), args }).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(gone());
        }
        rx.recv().map_err(|_| gone())?
    }
}

/// Serves requests on fd 3 until the host closes it, then exits the process.
pub fn serve<F>(plugin_id: &str, version: &str, handler: F) -> !
where
    F: Fn(&Ctx, &str, Vec<Value>) -> Result<Value, String> + Send + Sync + 'static,
{
    serve_with_protocol(wire::PROTOCOL, plugin_id, version, handler)
}

/// Like serve, answering the handshake with `protocol`.
/// Tests use it to pretend to be another version.
pub fn serve_with_protocol<F>(protocol: u32, plugin_id: &str, version: &str, handler: F) -> !
where
    F: Fn(&Ctx, &str, Vec<Value>) -> Result<Value, String> + Send + Sync + 'static,
{
    // SAFETY: F_GETFD only reads the descriptor's flags.
    if unsafe { libc::fcntl(3, libc::F_GETFD) } == -1 {
        eprintln!("{plugin_id}: start me from Relay (no connection on fd 3)");
        std::process::exit(2);
    }
    // SAFETY: fd 3 is open and nothing else in this process owns it.
    let stream = unsafe { UnixStream::from_raw_fd(3) };
    let Ok(out) = stream.try_clone() else {
        std::process::exit(2);
    };
    let ctx = Arc::new(Ctx::new(out));
    let handler = Arc::new(handler);
    let hello = HelloReply { protocol, plugin_id: plugin_id.into(), version: version.into() };

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => std::process::exit(0),
            Ok(_) => {}
        }
        match wire::decode(&line) {
            Ok(Message::Request { id, method, .. }) if method == wire::HELLO => {
                let result = serde_json::to_value(&hello).map_err(|e| e.to_string());
                let _ = ctx.write(&Message::Response { id, result });
            }
            Ok(Message::Request { id, method, args }) => {
                let (ctx, handler) = (ctx.clone(), handler.clone());
                std::thread::spawn(move || {
                    let result = handler(&ctx, &method, args);
                    let _ = ctx.write(&Message::Response { id, result });
                });
            }
            Ok(Message::Response { id, result }) => {
                if let Some(tx) = ctx.pending.lock().unwrap().remove(&id) {
                    let _ = tx.send(result);
                }
            }
            Ok(Message::Event { .. }) | Err(_) => {}
        }
    }
}

#[cfg(test)]
fn ctx_for(stream: UnixStream) -> Ctx {
    Ctx::new(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn emit_writes_an_event_line() {
        let (a, b) = UnixStream::pair().unwrap();
        let ctx = ctx_for(a);
        ctx.emit("echo:said", json!({"x": "say \"hi\""}));
        let mut line = String::new();
        BufReader::new(b).read_line(&mut line).unwrap();
        assert_eq!(
            wire::decode(&line).unwrap(),
            Message::Event { event: "echo:said".into(), data: json!({"x": "say \"hi\""}) }
        );
    }

    #[test]
    fn call_core_fails_when_the_host_is_gone() {
        let (a, b) = UnixStream::pair().unwrap();
        drop(b);
        let ctx = ctx_for(a);
        assert_eq!(ctx.call_core("Vault.Get", vec![]).unwrap_err(), "Relay isn't running");
    }
}
