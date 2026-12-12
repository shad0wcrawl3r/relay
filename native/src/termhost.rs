//! The UI's connection to relay-term-host, which owns the shells so they
//! outlive the UI. Starts the host when none is running.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use term_proto::{Frame, Info, Options, ToHost, ToUi, VERSION};

pub enum HostEvent {
    /// The layout the last UI left (ToUi::Layout); comes before Sessions.
    Layout(serde_json::Value),
    Sessions(Vec<Info>),
    Created { req: u64, info: Info },
    Error(String),
    Output { id: String, data: Vec<u8> },
    Snapshot { id: String, data: Vec<u8> },
    /// The host went away.
    Closed,
}

pub struct TermHost {
    w: Mutex<UnixStream>,
    next: AtomicU64,
}

/// Where relay-term-host is: $RELAY_TERM_HOST, else next to this executable.
fn host_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RELAY_TERM_HOST") {
        return p.into();
    }
    std::env::current_exe().unwrap_or_default().with_file_name("relay-term-host")
}

fn connect_or_start() -> Result<UnixStream> {
    let sock = term_proto::socket_path();
    if let Ok(s) = UnixStream::connect(&sock) {
        return Ok(s);
    }
    let path = host_path();
    // Its own process group, so the host and its shells don't get the UI's
    // signals (a Ctrl-C in the launching terminal, a crash).
    Command::new(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {}", path.display()))?;
    let t = Instant::now();
    loop {
        match UnixStream::connect(&sock) {
            Ok(s) => return Ok(s),
            Err(_) if t.elapsed() < Duration::from_secs(3) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(e).with_context(|| format!("connecting to {}", sock.display())),
        }
    }
}

impl TermHost {
    /// Connects (starting the host if needed) and says hello. Events arrive
    /// on the returned channel, beginning with the sessions list.
    pub fn connect() -> Result<(TermHost, async_channel::Receiver<HostEvent>)> {
        let stream = connect_or_start()?;
        let mut w = stream.try_clone()?;
        Frame::control(&ToHost::Hello { version: VERSION }).write_to(&mut w)?;
        let mut r = BufReader::new(stream);
        match Frame::read_from(&mut r)? {
            Some(Frame::Control(b)) => match serde_json::from_slice::<ToUi>(&b)? {
                ToUi::Hello { .. } => {}
                // An older host from an earlier build is still running with
                // its shells; it ends with them.
                ToUi::Error { .. } => bail!(
                    "an older relay-term-host is still running. Quit it (pkill relay-term-host, which ends its shells) and start Relay again."
                ),
                _ => bail!("relay-term-host didn't say hello"),
            },
            _ => bail!("relay-term-host closed the connection"),
        }
        let (tx, rx) = async_channel::unbounded();
        std::thread::Builder::new().name("term-host".into()).spawn(move || {
            while let Ok(Some(f)) = Frame::read_from(&mut r) {
                let ev = match f {
                    Frame::Output { id, data } => HostEvent::Output { id, data },
                    Frame::Snapshot { id, data } => HostEvent::Snapshot { id, data },
                    Frame::Control(b) => match serde_json::from_slice::<ToUi>(&b) {
                        Ok(ToUi::Sessions { sessions }) => HostEvent::Sessions(sessions),
                        Ok(ToUi::Layout { layout }) => HostEvent::Layout(layout),
                        Ok(ToUi::Created { req, info }) => HostEvent::Created { req, info },
                        Ok(ToUi::Error { message, .. }) => HostEvent::Error(message),
                        Ok(ToUi::Hello { .. }) | Err(_) => continue,
                    },
                    Frame::Input { .. } => continue,
                };
                if tx.send_blocking(ev).is_err() {
                    return;
                }
            }
            let _ = tx.send_blocking(HostEvent::Closed);
        })?;
        Ok((TermHost { w: Mutex::new(w), next: AtomicU64::new(1) }, rx))
    }

    fn send(&self, f: Frame) -> Result<()> {
        f.write_to(&mut *self.w.lock().unwrap()).map_err(|e| anyhow!("relay-term-host: {e}"))
    }

    /// Asks for a new session; the reply is a Created event with this req.
    pub fn create(&self, options: Options) -> Result<u64> {
        let req = self.next.fetch_add(1, Ordering::Relaxed);
        self.send(Frame::control(&ToHost::Create { req, options }))?;
        Ok(req)
    }

    pub fn attach(&self, id: &str) -> Result<()> {
        self.send(Frame::control(&ToHost::Attach { id: id.into() }))
    }

    pub fn input(&self, id: &str, data: Vec<u8>) -> Result<()> {
        self.send(Frame::Input { id: id.into(), data })
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<()> {
        self.send(Frame::control(&ToHost::Resize { id: id.into(), cols, rows }))
    }

    pub fn detach(&self, id: &str) -> Result<()> {
        self.send(Frame::control(&ToHost::Detach { id: id.into() }))
    }

    /// Hangs up a live session; removes an exited one.
    pub fn kill(&self, id: &str) -> Result<()> {
        self.send(Frame::control(&ToHost::Kill { id: id.into() }))
    }

    pub fn set_layout(&self, layout: serde_json::Value) -> Result<()> {
        self.send(Frame::control(&ToHost::SetLayout { layout }))
    }

    /// The user quit Relay: every shell ends, and the host with them.
    pub fn shutdown(&self) {
        let _ = self.send(Frame::control(&ToHost::Shutdown));
    }
}
