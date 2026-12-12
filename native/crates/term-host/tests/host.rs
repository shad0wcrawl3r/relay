//! Runs the real relay-term-host in a private directory and talks to it like
//! the UI does.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use term_proto::{Frame, Options, Status, ToHost, ToUi, VERSION};

struct Host {
    dir: PathBuf,
    child: Child,
}

impl Host {
    fn start(name: &str) -> Host {
        // Short: socket paths are limited to ~104 bytes.
        let dir = std::env::temp_dir().join(format!("rth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let child = Command::new(env!("CARGO_BIN_EXE_relay-term-host")).env("RELAY_TERM_DIR", &dir).spawn().unwrap();
        let sock = dir.join("host.sock");
        let t = Instant::now();
        while !sock.exists() {
            assert!(t.elapsed() < Duration::from_secs(5), "host didn't start");
            std::thread::sleep(Duration::from_millis(20));
        }
        Host { dir, child }
    }

    fn connect(&self) -> Ui {
        Ui::connect(&self.dir.join("host.sock"), VERSION)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Ui {
    w: UnixStream,
    r: BufReader<UnixStream>,
}

impl Ui {
    fn connect(path: &Path, version: u32) -> Ui {
        let s = UnixStream::connect(path).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut ui = Ui { w: s.try_clone().unwrap(), r: BufReader::new(s) };
        ui.send(&ToHost::Hello { version });
        ui
    }

    fn send(&mut self, m: &ToHost) {
        Frame::control(m).write_to(&mut self.w).unwrap();
    }

    fn input(&mut self, id: &str, data: &[u8]) {
        Frame::Input { id: id.into(), data: data.to_vec() }.write_to(&mut self.w).unwrap();
    }

    fn next(&mut self) -> Option<Frame> {
        Frame::read_from(&mut self.r).ok().flatten()
    }

    fn control(&mut self) -> ToUi {
        loop {
            if let Frame::Control(b) = self.next().expect("connection closed") {
                return serde_json::from_slice(&b).unwrap();
            }
        }
    }

    /// Reads frames until one carries `needle` in a session's bytes.
    fn wait_for(&mut self, needle: &str) -> Vec<u8> {
        let mut seen = vec![];
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            match self.next() {
                Some(Frame::Output { data, .. } | Frame::Snapshot { data, .. }) => {
                    seen.extend(data);
                    if String::from_utf8_lossy(&seen).contains(needle) {
                        return seen;
                    }
                }
                Some(_) => {}
                None => break,
            }
        }
        panic!("never saw {needle:?} in {:?}", String::from_utf8_lossy(&seen));
    }

    fn sessions_until(&mut self, ok: impl Fn(&[term_proto::Info]) -> bool) -> Vec<term_proto::Info> {
        loop {
            if let ToUi::Sessions { sessions } = self.control() {
                if ok(&sessions) {
                    return sessions;
                }
            }
        }
    }
}

#[test]
fn sessions_outlive_the_ui_and_reattach_with_their_screen() {
    let host = Host::start("life");
    let mut ui = host.connect();
    assert!(matches!(ui.control(), ToUi::Hello { version: VERSION, .. }));
    assert!(matches!(ui.control(), ToUi::Sessions { sessions } if sessions.is_empty()));

    ui.send(&ToHost::Create { req: 7, options: Options { shell: "/bin/sh".into(), name: "test".into(), cols: 80, rows: 24, ..Default::default() } });
    let id = loop {
        if let ToUi::Created { req: 7, info } = ui.control() {
            assert_eq!(info.name, "test");
            break info.id;
        }
    };
    ui.send(&ToHost::Attach { id: id.clone() });
    ui.input(&id, b"echo marker-$((40+2))\n");
    ui.wait_for("marker-42");

    // The UI goes away (a crash); the shell stays.
    drop(ui);
    let mut ui = host.connect();
    ui.control(); // Hello
    let list = ui.sessions_until(|_| true);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, Status::Idle);

    // Reattaching redraws the screen, then follows live output.
    ui.send(&ToHost::Attach { id: id.clone() });
    ui.wait_for("marker-42");
    ui.input(&id, b"echo again-$((1+1))\n");
    ui.wait_for("again-2");

    // Kill hangs up the shell; it shows as exited, then a second Kill removes it.
    ui.send(&ToHost::Kill { id: id.clone() });
    ui.sessions_until(|s| s.first().is_some_and(|i| i.status == Status::Exited));
    ui.send(&ToHost::Kill { id: id.clone() });
    ui.sessions_until(|s| s.is_empty());
}

#[test]
fn shutdown_ends_shells_and_the_host() {
    let mut host = Host::start("quit");
    let mut ui = host.connect();
    ui.send(&ToHost::Create { req: 1, options: Options { shell: "/bin/sh".into(), ..Default::default() } });
    ui.sessions_until(|s| s.len() == 1);
    ui.send(&ToHost::Shutdown);
    let t = Instant::now();
    loop {
        if let Some(st) = host.child.try_wait().unwrap() {
            assert!(st.success());
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "host still running");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!host.dir.join("host.sock").exists());
}

#[test]
fn another_version_is_refused() {
    let host = Host::start("ver");
    let mut ui = Ui::connect(&host.dir.join("host.sock"), VERSION + 1);
    assert!(matches!(ui.control(), ToUi::Error { .. }));
    assert!(matches!(ui.control(), ToUi::Hello { version: VERSION, .. }));
    assert!(ui.next().is_none(), "the host closes the connection");
}

#[test]
fn the_socket_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let host = Host::start("perm");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&host.dir), 0o700);
    assert_eq!(mode(&host.dir.join("host.sock")), 0o600);
}

#[test]
fn a_crash_is_told_apart_from_an_exit_and_keeps_its_output() {
    let host = Host::start("crash");
    let mut ui = host.connect();
    let mut make = |ui: &mut Ui, req| {
        ui.send(&ToHost::Create { req, options: Options { shell: "/bin/sh".into(), ..Default::default() } });
        loop {
            if let ToUi::Created { req: r, info } = ui.control() {
                if r == req {
                    return info.id;
                }
            }
        }
    };
    let crash = make(&mut ui, 1);
    let quits = make(&mut ui, 2);
    ui.send(&ToHost::Attach { id: crash.clone() });
    ui.input(&crash, b"echo before-$((2+3)); kill -SEGV $$\n");
    ui.wait_for("before-5");
    ui.input(&quits, b"exit 3\n");

    let list = ui.sessions_until(|s| s.iter().all(|i| i.status == Status::Exited));
    let get = |id: &str| list.iter().find(|i| i.id == id).unwrap().clone();
    let (c, q) = (get(&crash), get(&quits));
    assert!(c.signal.as_deref().is_some_and(|s| s.starts_with("Segmentation fault")), "{c:?}");
    assert_eq!(c.exit_code, None);
    assert_eq!((q.exit_code, q.signal), (Some(3), None));

    // A UI that comes back later still gets what the crashed shell printed.
    drop(ui);
    let mut ui = host.connect();
    ui.send(&ToHost::Attach { id: crash });
    ui.wait_for("before-5");
}

#[test]
fn shells_report_their_directory_and_the_layout_outlives_the_ui() {
    let host = Host::start("cwd");
    let mut ui = host.connect();
    let start = std::env::temp_dir().canonicalize().unwrap();
    ui.send(&ToHost::Create { req: 1, options: Options { shell: "/bin/sh".into(), cwd: start.to_string_lossy().into(), ..Default::default() } });
    let id = loop {
        if let ToUi::Created { info, .. } = ui.control() {
            break info.id;
        }
    };
    let canon = |p: &str| Path::new(p).canonicalize().ok();
    ui.sessions_until(|s| s.first().is_some_and(|i| canon(&i.cwd) == Some(start.clone())));
    ui.input(&id, b"cd /\n");
    ui.sessions_until(|s| s.first().is_some_and(|i| i.cwd == "/"));

    let layout = serde_json::json!({"groups": [{"cwd": "/", "tabs": [id]}]});
    ui.send(&ToHost::SetLayout { layout: layout.clone() });
    ui.send(&ToHost::Rename { id: id.clone(), name: "sync".into() }); // a round trip, so SetLayout has landed
    ui.sessions_until(|s| s.first().is_some_and(|i| i.name == "sync"));
    drop(ui);
    let mut ui = host.connect();
    assert!(matches!(ui.control(), ToUi::Hello { .. }));
    assert_eq!(ui.control(), ToUi::Layout { layout });
}
