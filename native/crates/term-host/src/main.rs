//! relay-term-host: owns Relay's terminal sessions so a UI crash or restart
//! doesn't end them (design/gpui-migration.md, step 3). The UI starts it when
//! it isn't running, talks to it over a Unix socket (term-proto), and sends
//! Shutdown when the user quits Relay.
//!
//! Only the user who runs it can connect: the socket lives in a 0700
//! directory, is 0600 itself, and every connection's peer UID is checked.
//! It exits on its own after a while with no UI and no live shell. It never
//! logs terminal input or output.

mod hub;
mod proc;
mod session;
mod snapshot;

use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use term_proto::{Frame, ToHost, ToUi, VERSION};

use hub::{Client, Hub};
use session::Session;

/// How long the host stays with no UI and no live shell.
const IDLE_EXIT: Duration = Duration::from_secs(30);

fn main() {
    if let Err(e) = run() {
        eprintln!("relay-term-host: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let dir = term_proto::socket_dir();
    private_dir(&dir)?;
    // One host per user: a second one started by a racing UI just leaves.
    let lock = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(dir.join("host.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(());
    }
    let path = term_proto::socket_path();
    let _ = fs::remove_file(&path); // stale, from a host that crashed
    let listener = UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;

    let hub = Hub::new();
    spawn_watchers(hub.clone(), path.clone(), lock);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if !same_user(&stream) {
            continue; // dropped: the OS already refuses other users at 0700
        }
        let hub = hub.clone();
        std::thread::spawn(move || serve(stream, hub));
    }
    Ok(())
}

/// Creates the socket directory 0700 and refuses one another user owns or
/// others can open.
fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let meta = fs::metadata(dir)?;
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        bail!("{} isn't private to this user", dir.display());
    }
    Ok(())
}

fn peer_uid(s: &UnixStream) -> Option<libc::uid_t> {
    let fd = s.as_raw_fd();
    #[cfg(target_os = "linux")]
    {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let ok = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
        (ok == 0).then_some(cred.uid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (mut uid, mut gid) = (0, 0);
        (unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } == 0).then_some(uid)
    }
}

fn same_user(s: &UnixStream) -> bool {
    peer_uid(s) == Some(unsafe { libc::geteuid() })
}

/// Polls foreground processes every second, and exits once idle long enough.
fn spawn_watchers(hub: Arc<Hub>, path: std::path::PathBuf, lock: File) {
    std::thread::spawn(move || {
        let _lock = lock; // held for the host's life
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let sessions: Vec<_> = hub.sessions.lock().unwrap().values().cloned().collect();
            if sessions.iter().fold(false, |changed, s| s.refresh() || changed) {
                hub.changed();
            }
            let idle = hub.idle_since.lock().unwrap().is_some_and(|t| t.elapsed() >= IDLE_EXIT);
            if idle {
                let _ = fs::remove_file(&path);
                std::process::exit(0);
            }
        }
    });
}

fn serve(stream: UnixStream, hub: Arc<Hub>) {
    let (tx, rx) = sync_channel::<Frame>(hub::QUEUE);
    let Ok(write_half) = stream.try_clone() else { return };
    let Ok(shutdown_half) = stream.try_clone() else { return };
    let client = Arc::new(Client::new(tx, shutdown_half));
    std::thread::spawn(move || {
        let mut w = BufWriter::new(write_half);
        while let Ok(first) = rx.recv() {
            // Write everything already queued, then flush once, so a burst
            // shares a write and nothing waits in the buffer.
            let mut next = Some(first);
            while let Some(f) = next {
                if let Err(e) = f.write_to(&mut w) {
                    // Closed, so the UI doesn't wait on a connection nothing
                    // is written to; it's told why first when it can be.
                    eprintln!("relay-term-host: can't write to the UI: {e}");
                    let why = ToUi::Error { req: None, message: format!("the terminal connection was closed: {e}") };
                    let _ = Frame::control(&why).write_to(&mut w).and_then(|_| w.flush());
                    let _ = w.get_ref().shutdown(std::net::Shutdown::Both);
                    return;
                }
                next = rx.try_recv().ok();
            }
            if w.flush().is_err() {
                return;
            }
        }
    });

    let mut r = BufReader::new(stream);
    // The first frame must be a Hello with our version.
    match Frame::read_from(&mut r) {
        Ok(Some(Frame::Control(b))) => match serde_json::from_slice::<ToHost>(&b) {
            Ok(ToHost::Hello { version }) if version == VERSION => {}
            _ => {
                client.send(Frame::control(&ToUi::Error { req: None, message: format!("relay-term-host speaks version {VERSION}") }));
                client.send(Frame::control(&ToUi::Hello { version: VERSION, pid: std::process::id() }));
                return;
            }
        },
        _ => return,
    }
    client.send(Frame::control(&ToUi::Hello { version: VERSION, pid: std::process::id() }));
    let layout = hub.layout.lock().unwrap().clone();
    if !layout.is_null() {
        client.send(Frame::control(&ToUi::Layout { layout }));
    }
    client.send(Frame::control(&ToUi::Sessions { sessions: hub.list() }));
    hub.add_client(client.clone());

    while let Ok(Some(frame)) = Frame::read_from(&mut r) {
        match frame {
            Frame::Input { id, data } => {
                if let Some(s) = hub.get(&id) {
                    s.write(&data);
                }
            }
            Frame::Control(b) => match serde_json::from_slice::<ToHost>(&b) {
                Ok(msg) => handle(msg, &client, &hub),
                Err(_) => break, // a confused peer gets disconnected
            },
            Frame::Output { .. } | Frame::Snapshot { .. } => break,
        }
    }
    hub.remove_client(&client);
}

fn handle(msg: ToHost, client: &Arc<Client>, hub: &Arc<Hub>) {
    match msg {
        ToHost::Hello { .. } => {}
        ToHost::SetLayout { layout } => *hub.layout.lock().unwrap() = layout,
        ToHost::Create { req, options } => match Session::start(options, hub.clone()) {
            Ok(s) => {
                let info = s.info();
                hub.sessions.lock().unwrap().insert(s.id.clone(), s);
                client.send(Frame::control(&ToUi::Created { req, info }));
                hub.changed();
            }
            Err(e) => {
                client.send(Frame::control(&ToUi::Error { req: Some(req), message: format!("{e:#}") }));
            }
        },
        ToHost::Attach { id } => match hub.get(&id) {
            Some(s) => s.attach(client),
            None => {
                client.send(Frame::control(&ToUi::Error { req: None, message: "no such session".into() }));
            }
        },
        ToHost::Detach { id } => {
            if let Some(s) = hub.get(&id) {
                s.detach(client);
            }
        }
        ToHost::Resize { id, cols, rows } => {
            if let Some(s) = hub.get(&id) {
                s.resize(cols, rows);
                hub.changed();
            }
        }
        ToHost::Rename { id, name } => {
            if let Some(s) = hub.get(&id) {
                s.rename(&name);
                hub.changed();
            }
        }
        ToHost::Kill { id } => {
            // An exited session is removed; a live one is hung up and stays
            // listed as exited until then.
            let s = hub.get(&id);
            match s {
                Some(s) if s.is_exited() => {
                    hub.sessions.lock().unwrap().remove(&id);
                    hub.changed();
                }
                Some(s) => s.kill(),
                None => {}
            }
        }
        ToHost::Shutdown => {
            let all: Vec<_> = hub.sessions.lock().unwrap().values().cloned().collect();
            for s in &all {
                s.kill();
            }
            // Give shells a moment to hang up, then go.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while all.iter().any(|s| !s.is_exited()) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = fs::remove_file(term_proto::socket_path());
            std::process::exit(0);
        }
    }
}
