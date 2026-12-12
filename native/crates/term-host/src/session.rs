//! One shell on one PTY, with a headless terminal that tracks its screen so a
//! UI that (re)attaches gets it back. Port of internal/term/session.go.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use anyhow::{Context as _, Result};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use term_proto::{Frame, Info, Options, Status};

use crate::hub::{Client, Hub};

/// Lines of scrollback each session keeps for reattaching.
const SCROLLBACK: usize = 10_000;

/// Catches the title; the UI's own terminal answers queries, so the
/// headless one's replies (PtyWrite) are dropped.
#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Option<String>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Title(t) => *self.0.lock().unwrap() = Some(t),
            Event::ResetTitle => *self.0.lock().unwrap() = None,
            _ => {}
        }
    }
}

struct Size {
    cols: u16,
    rows: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

struct Inner {
    name: String,
    term: Term<Listener>,
    parser: Processor<StdSyncHandler>,
    size: Size,
    process: String,
    cwd: String,
    exited: bool,
    exit_code: Option<i32>,
    signal: Option<String>,
    /// Clients attached to this session.
    subs: Vec<Arc<Client>>,
}

pub struct Session {
    pub id: String,
    /// Order of creation, for listing.
    pub seq: u64,
    shell: String,
    created: u64,
    pid: Option<u32>,
    title: Arc<Mutex<Option<String>>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    inner: Mutex<Inner>,
}

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn new_id() -> String {
    let mut b = [0u8; 6];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The shell to run: the one asked for when it exists, else $SHELL, else a
/// system one.
pub fn pick_shell(asked: &str) -> String {
    let usable = |p: &str| !p.is_empty() && Path::new(p).is_file();
    if usable(asked) {
        return asked.to_string();
    }
    if let Ok(s) = std::env::var("SHELL") {
        if usable(&s) {
            return s;
        }
    }
    ["/bin/zsh", "/bin/bash", "/bin/sh"].into_iter().find(|s| usable(s)).unwrap_or("/bin/sh").to_string()
}

/// POSIX shells start as login shells (-l), loading the user's profile the
/// way a terminal app does.
fn shell_args(shell: &str) -> Vec<&'static str> {
    const POSIX: [&str; 10] = ["sh", "bash", "zsh", "fish", "ksh", "mksh", "dash", "tcsh", "csh", "yash"];
    let name = Path::new(shell).file_name().and_then(|n| n.to_str()).unwrap_or("");
    if POSIX.contains(&name) { vec!["-l"] } else { vec![] }
}

/// Names are shown in the UI: one line, printable, not too long.
pub fn sanitize_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(64).collect::<String>().trim().to_string()
}

impl Session {
    pub fn start(o: Options, hub: Arc<Hub>) -> Result<Arc<Session>> {
        let shell = pick_shell(&o.shell);
        let cwd = if o.cwd.is_empty() || !Path::new(&o.cwd).is_dir() {
            std::env::var("HOME").unwrap_or_else(|_| "/".into())
        } else {
            o.cwd.clone()
        };
        let (cols, rows) = if o.cols == 0 || o.rows == 0 { (100, 30) } else { (o.cols, o.rows) };
        let base = Path::new(&shell).file_name().and_then(|n| n.to_str()).unwrap_or("shell").to_string();
        let name = match sanitize_name(&o.name) {
            n if n.is_empty() => base.clone(),
            n => n,
        };

        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .context("opening a PTY")?;
        let mut cmd = CommandBuilder::new(&shell);
        cmd.args(shell_args(&shell));
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "Relay");
        // The host's own settings aren't the shell's business.
        cmd.env_remove("RELAY_TERM_DIR");
        let mut child = pair.slave.spawn_command(cmd).with_context(|| format!("starting {shell}"))?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let pid = child.process_id();

        let title = Arc::new(Mutex::new(None));
        let size = Size { cols, rows };
        let term = Term::new(
            Config { scrolling_history: SCROLLBACK, ..Default::default() },
            &size,
            Listener(title.clone()),
        );
        let s = Arc::new(Session {
            id: new_id(),
            seq: SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            shell: base,
            created: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            pid,
            title,
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            inner: Mutex::new(Inner {
                name,
                term,
                parser: Processor::new(),
                size,
                process: String::new(),
                cwd: cwd.clone(),
                exited: false,
                exit_code: None,
                signal: None,
                subs: vec![],
            }),
        });

        let pump = s.clone();
        let pump_hub = hub.clone();
        std::thread::spawn(move || pump.pump(reader, pump_hub));
        let waiter = s.clone();
        std::thread::spawn(move || {
            match child.wait() {
                Ok(st) => match st.signal() {
                    Some(sig) => waiter.exited(None, Some(sig.to_string()), &hub),
                    None => waiter.exited(Some(st.exit_code() as i32), None, &hub),
                },
                Err(_) => waiter.exited(None, None, &hub),
            }
        });
        Ok(s)
    }

    fn pump(&self, mut reader: Box<dyn Read + Send>, hub: Arc<Hub>) {
        let mut buf = vec![0u8; 32 * 1024];
        let mut title = None;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) | Err(_) => {
                    // Everything the shell wrote has been sent; attached UIs
                    // keep the screen, and reattaching gets a snapshot.
                    self.inner.lock().unwrap().subs.clear();
                    return;
                }
                Ok(n) => n,
            };
            let chunk = &buf[..n];
            let mut inner = self.inner.lock().unwrap();
            let Inner { parser, term, .. } = &mut *inner;
            parser.advance(term, chunk);
            // A client that can't keep up is cut off; it reconnects and gets
            // a fresh snapshot, so nothing is lost or repeated.
            inner.subs.retain(|c| c.send(Frame::Output { id: self.id.clone(), data: chunk.to_vec() }));
            drop(inner);
            let now = self.title.lock().unwrap().clone();
            if now != title {
                title = now;
                hub.changed();
            }
        }
    }

    fn exited(&self, code: Option<i32>, signal: Option<String>, hub: &Hub) {
        let mut inner = self.inner.lock().unwrap();
        inner.exited = true;
        inner.exit_code = code;
        inner.signal = signal;
        inner.process.clear();
        drop(inner);
        hub.changed();
    }

    pub fn is_exited(&self) -> bool {
        self.inner.lock().unwrap().exited
    }

    /// The screen so far, then live output to `client`, with nothing lost or
    /// repeated between them.
    pub fn attach(&self, client: &Arc<Client>) {
        let mut inner = self.inner.lock().unwrap();
        let title = self.title.lock().unwrap().clone();
        let data = crate::snapshot::snapshot(&inner.term, title.as_deref());
        client.send(Frame::Snapshot { id: self.id.clone(), data });
        if !inner.exited && !inner.subs.iter().any(|c| Arc::ptr_eq(c, client)) {
            inner.subs.push(client.clone());
        }
    }

    pub fn detach(&self, client: &Arc<Client>) {
        self.inner.lock().unwrap().subs.retain(|c| !Arc::ptr_eq(c, client));
    }

    pub fn write(&self, data: &[u8]) {
        if self.is_exited() {
            return;
        }
        let mut w = self.writer.lock().unwrap();
        let _ = w.write_all(data).and_then(|_| w.flush());
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.exited || (inner.size.cols == cols && inner.size.rows == rows) {
            return;
        }
        inner.size = Size { cols, rows };
        let Inner { term, size, .. } = &mut *inner;
        term.resize(Size { cols: size.cols, rows: size.rows });
        let _ = self.master.lock().unwrap().resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    }

    pub fn rename(&self, name: &str) {
        self.inner.lock().unwrap().name = sanitize_name(name);
    }

    /// Hangs up the shell, then kills it if it's still there two seconds
    /// later. The waiter records the exit.
    pub fn kill(self: &Arc<Self>) {
        let Some(pid) = self.pid else { return };
        unsafe { libc::kill(pid as i32, libc::SIGHUP) };
        let s = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            if !s.is_exited() {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        });
    }

    /// Updates the foreground process and the shell's directory; true when
    /// either changed.
    pub fn refresh(&self) -> bool {
        if self.is_exited() {
            return false;
        }
        let leader = self.master.lock().unwrap().process_group_leader();
        let proc = leader.map(crate::proc::name).unwrap_or_default();
        let cwd = self.pid.and_then(|p| crate::proc::cwd(p as libc::pid_t));
        let mut inner = self.inner.lock().unwrap();
        let mut changed = false;
        if inner.process != proc {
            inner.process = proc;
            changed = true;
        }
        if let Some(cwd) = cwd.filter(|c| *c != inner.cwd) {
            inner.cwd = cwd;
            changed = true;
        }
        changed
    }

    pub fn info(&self) -> Info {
        let inner = self.inner.lock().unwrap();
        let status = if inner.exited {
            Status::Exited
        } else if !inner.process.is_empty() && inner.process != self.shell {
            Status::Running
        } else {
            Status::Idle
        };
        Info {
            id: self.id.clone(),
            name: inner.name.clone(),
            shell: self.shell.clone(),
            title: self.title.lock().unwrap().clone().unwrap_or_default(),
            process: inner.process.clone(),
            cwd: inner.cwd.clone(),
            status,
            exit_code: inner.exit_code,
            signal: inner.signal.clone(),
            cols: inner.size.cols,
            rows: inner.size.rows,
            created: self.created,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_shells() {
        assert_eq!(sanitize_name("  build\x1b]0;x\x07 "), "build]0;x");
        assert_eq!(shell_args("/bin/zsh"), ["-l"]);
        assert!(shell_args("/usr/local/bin/nu").is_empty());
        assert_eq!(pick_shell("/bin/sh"), "/bin/sh");
        assert!(Path::new(&pick_shell("/no/such/shell")).is_file());
    }
}
