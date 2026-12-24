//! Starts the echo test plugin through the host (design/plugins.md §8.4).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_plugin::manifest::Manifest;
use relay_plugin::process::{Core, Events, LockState, Plugin, RunDir};
use relay_plugin::proto::{self, host_client::HostClient, plugin_client::PluginClient};
use serde_json::{Value, json};

const RELAY: &str = "0.1.0";

fn echo_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_relay-plugin-echo"))
}

fn manifest(id: &str, perms: &[&str]) -> Manifest {
    manifest_with_grants(id, perms, &[])
}

fn manifest_with_grants(id: &str, perms: &[&str], grants: &[&str]) -> Manifest {
    Manifest::parse(
        &json!({
            "id": id, "name": "Echo", "publisher": "Relay", "version": "0.1.0", "min_relay": "0.0.0",
            "exec": "echo", "services": ["Echo"], "permissions": perms, "emits": ["echo:said"],
            "requires": [{"capability": "articles", "optional": true}], "grants": grants,
        })
        .to_string(),
    )
    .unwrap()
}

/// A core that answers from memory and records what it was asked.
#[derive(Default)]
struct FakeCore {
    calls: Mutex<Vec<String>>,
    /// Keys unlocked right now (the real core keeps expiry times).
    unlocked: Mutex<Vec<String>>,
}

impl FakeCore {
    fn record(&self, s: String) {
        self.calls.lock().unwrap().push(s);
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Core for FakeCore {
    fn vault_get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.record(format!("vault_get {key}"));
        Ok(Some(format!("value-of-{key}").into_bytes()))
    }
    fn vault_put(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.record(format!("vault_put {key} {}", String::from_utf8_lossy(value)));
        Ok(())
    }
    fn vault_delete(&self, key: &str) -> Result<(), String> {
        self.record(format!("vault_delete {key}"));
        Ok(())
    }
    fn secret_get(&self, key: &str) -> Result<Option<String>, String> {
        self.record(format!("secret_get {key}"));
        Ok(None)
    }
    fn secret_set(&self, key: &str, _: &str) -> Result<(), String> {
        self.record(format!("secret_set {key}"));
        Ok(())
    }
    fn ai_complete(&self, plugin_id: &str, _: &str, prompt: &str, _: &[String]) -> Result<String, String> {
        self.record(format!("ai {plugin_id}"));
        Ok(format!("re: {prompt}"))
    }
    fn log(&self, plugin_id: &str, level: &str, message: &str) {
        self.record(format!("log {plugin_id} {level} {message}"));
    }
    fn notify(&self, plugin_id: &str, title: &str, _: &str) -> Result<(), String> {
        self.record(format!("notify {plugin_id} {title}"));
        Ok(())
    }
    fn call_capability(&self, plugin_id: &str, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.record(format!("call {plugin_id} {capability}.{method}"));
        Ok(json!({"got": args}))
    }
    fn open_url(&self, plugin_id: &str, url: &str) -> Result<(), String> {
        self.record(format!("open {plugin_id} {url}"));
        Ok(())
    }
    fn locked_state(&self) -> Result<LockState, String> {
        self.record("locked_state".into());
        let unlocked = self.unlocked.lock().unwrap().iter().map(|k| (k.clone(), 1_700_000_000_000)).collect();
        Ok(LockState { lockable: vec!["project:ENG".into()], unlocked, auto_lock_minutes: 15, ..Default::default() })
    }
    fn locked_unlock(&self, plugin_id: &str, key: &str, name: &str) -> Result<(), String> {
        self.record(format!("unlock {plugin_id} {key} {name}"));
        self.unlocked.lock().unwrap().push(key.to_string());
        Ok(())
    }
    fn locked_lock(&self, key: &str) -> Result<(), String> {
        self.record(format!("lock {key}"));
        self.unlocked.lock().unwrap().retain(|k| !key.is_empty() && k != key);
        Ok(())
    }
    fn locked_set_lockable(&self, key: &str, locked: bool) -> Result<(), String> {
        self.record(format!("lockable {key} {locked}"));
        Ok(())
    }
    fn locked_data(&self, key: &str) -> Result<Value, String> {
        self.record(format!("data {key}"));
        if !self.unlocked.lock().unwrap().iter().any(|k| k == key) {
            return Err("this is locked; unlock it first".into());
        }
        Ok(json!({"project": {"identifier": "ENG"}, "items": [{"id": "e1"}]}))
    }
    fn config_get(&self, section: &str) -> Result<Value, String> {
        self.record(format!("config_get {section}"));
        Ok(json!({"baseUrl": "https://api.plane.so"}))
    }
    fn config_set(&self, section: &str, fields: Value) -> Result<(), String> {
        self.record(format!("config_set {section} {fields}"));
        Ok(())
    }
}

/// A socket folder for one test, removed with it.
struct Fixture {
    run: RunDir,
    base: PathBuf,
    core: Arc<FakeCore>,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        // Short: macOS socket paths are limited to 104 bytes.
        let base = PathBuf::from("/tmp").join(format!("rp-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let run = RunDir::create(&base).unwrap();
        Fixture { run, base, core: Arc::default() }
    }

    fn start(&self, id: &str, perms: &[&str]) -> Result<(Arc<Plugin>, Events), String> {
        Plugin::start(echo_bin(), &manifest(id, perms), RELAY, &self.run, self.core.clone())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

async fn connect(path: &Path) -> tonic::transport::Channel {
    let path = path.to_path_buf();
    tonic::transport::Endpoint::from_static("http://test")
        .connect_with_connector(tower::service_fn(move |_| {
            let path = path.clone();
            async move { Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(tokio::net::UnixStream::connect(path).await?)) }
        }))
        .await
        .unwrap()
}

#[test]
fn hello_then_call() {
    let f = Fixture::new("hello");
    let (p, _events) = f.start("test.echo", &[]).unwrap();
    assert_eq!(p.id(), "test.echo");
    assert!(p.alive());
    assert_eq!(p.call_blocking("Echo.Say", vec![json!("hi")]), Ok(json!("hi")));
    let quoted = json!({"text": "say \"hi\"\nplease"});
    assert_eq!(p.call_blocking("Echo.Say", vec![quoted.clone()]), Ok(quoted));
    let err = p.call_blocking("Echo.Nope", vec![]).unwrap_err();
    assert_eq!(err, "unknown method Echo.Nope");
}

#[test]
fn async_call() {
    let f = Fixture::new("async");
    let (p, _events) = f.start("test.echo", &[]).unwrap();
    let fut = p.call("Echo.Say", vec![json!(7)]);
    assert_eq!(rt().block_on(fut), Ok(json!(7)));
}

/// PS-1: the folder is 0700 and both sockets 0600.
#[test]
fn sockets_are_private() {
    let f = Fixture::new("perms");
    let (p, _events) = f.start("test.echo", &[]).unwrap();
    assert_eq!(mode(f.run.path()), 0o700);
    assert_eq!(mode(f.run.path().parent().unwrap()), 0o700);
    assert_eq!(mode(p.socket()), 0o600);
    assert_eq!(mode(p.host_socket()), 0o600);
}

/// PS-3: a process without the secret can't call either side.
#[test]
fn callers_without_the_secret_are_refused() {
    let f = Fixture::new("secret");
    let (p, _events) = f.start("test.echo", &["vault"]).unwrap();
    rt().block_on(async {
        let mut plugin = PluginClient::new(connect(p.socket()).await);
        let hello = proto::HelloRequest { protocol: 1, relay_version: RELAY.into(), plugin_id: "test.echo".into() };
        let err = plugin.hello(hello).await.unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);

        let mut req = tonic::Request::new(proto::InvokeRequest { method: "Echo.Say".into(), args_json: "[1]".into() });
        req.metadata_mut().insert("relay-secret", "0000".parse().unwrap());
        assert_eq!(plugin.invoke(req).await.unwrap_err().code(), tonic::Code::Unauthenticated);

        let mut host = HostClient::new(connect(p.host_socket()).await);
        let err = host.vault_get(proto::KeyRequest { key: "k".into() }).await.unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);
    });
    assert!(f.core.calls().is_empty());
}

/// PS-4.
#[test]
fn another_protocol_is_refused() {
    let f = Fixture::new("proto");
    let err = f.start("test.oldproto", &[]).err().expect("a plugin speaking protocol 0 was accepted");
    assert_eq!(err, "plugin speaks protocol 0, Relay speaks 1");
    assert_eq!(std::fs::read_dir(f.run.path()).unwrap().count(), 0, "sockets left behind");
}

#[test]
fn a_missing_executable_is_an_error() {
    let f = Fixture::new("missing");
    let m = manifest("test.echo", &[]);
    let err = Plugin::start(Path::new("/nonexistent/plugin"), &m, RELAY, &f.run, f.core.clone()).err().unwrap();
    assert!(err.starts_with("starting /nonexistent/plugin"), "{err}");
}

/// The gate, and PS-7 / PS-8: keys are the plugin's own.
#[test]
fn core_calls_pass_the_gate() {
    let f = Fixture::new("gate");
    let (p, _events) = f.start("test.echo", &["vault", "ai", "logs"]).unwrap();
    assert_eq!(p.call_blocking("Echo.VaultGet", vec![json!("k")]), Ok(json!("value-of-plugin/test.echo/k")));
    assert_eq!(p.call_blocking("Echo.VaultPut", vec![json!("a/b"), json!("v")]), Ok(Value::Null));
    assert_eq!(p.call_blocking("Echo.VaultGet", vec![json!("../other.plugin/k")]).unwrap_err(), "bad key \"../other.plugin/k\"");
    assert_eq!(p.call_blocking("Echo.Ai", vec![json!("hi")]), Ok(json!("re: hi")));
    assert_eq!(p.call_blocking("Echo.Log", vec![json!("info"), json!("hello")]), Ok(Value::Null));
    assert!(p.call_blocking("Echo.Log", vec![json!("loud"), json!("x")]).unwrap_err().contains("bad log level"));
    let err = p.call_blocking("Echo.Secret", vec![json!("token")]).unwrap_err();
    assert_eq!(err, "test.echo lacks the secrets permission for Secrets.Get");
    assert_eq!(
        f.core.calls(),
        [
            "vault_get plugin/test.echo/k",
            "vault_put plugin/test.echo/a/b v",
            "ai test.echo",
            "log test.echo info hello",
        ]
    );

    let (p, _events) = f.start("test.echo", &[]).unwrap();
    let err = p.call_blocking("Echo.VaultGet", vec![json!("k")]).unwrap_err();
    assert_eq!(err, "test.echo lacks the vault permission for Vault.Get");
}

/// `Locked.`: only with `locked_data`, only lock keys, and the data only
/// while the core says it's unlocked.
#[test]
fn locked_data_needs_the_permission_and_an_unlock() {
    let f = Fixture::new("locked");
    let (p, _events) = f.start("test.echo", &["vault"]).unwrap();
    for (method, args) in [
        ("Echo.LockedState", vec![]),
        ("Echo.LockedData", vec![json!("project:ENG")]),
        ("Echo.LockedUnlock", vec![json!("project:ENG"), json!("Eng")]),
        ("Echo.LockedLock", vec![json!("")]),
        ("Echo.LockedSetLockable", vec![json!("project:ENG"), json!(false)]),
    ] {
        let err = p.call_blocking(method, args).unwrap_err();
        assert!(err.starts_with("test.echo lacks the locked_data permission for Locked."), "{method}: {err}");
    }
    assert!(f.core.calls().is_empty());

    let (p, _events) = f.start("test.echo", &["locked_data"]).unwrap();
    // Refused while locked.
    assert_eq!(p.call_blocking("Echo.LockedData", vec![json!("project:ENG")]).unwrap_err(), "this is locked; unlock it first");
    // Allowed once unlocked.
    assert_eq!(p.call_blocking("Echo.LockedUnlock", vec![json!("project:ENG"), json!("Engineering")]), Ok(Value::Null));
    assert_eq!(
        p.call_blocking("Echo.LockedData", vec![json!("project:ENG")]),
        Ok(json!({"project": {"identifier": "ENG"}, "items": [{"id": "e1"}]}))
    );
    assert_eq!(
        p.call_blocking("Echo.LockedState", vec![]),
        Ok(json!({"lockable": ["project:ENG"], "unlocked": {"project:ENG": 1_700_000_000_000i64}, "minutes": 15}))
    );
    // Relocked (as an expiry does): refused again.
    assert_eq!(p.call_blocking("Echo.LockedLock", vec![json!("")]), Ok(Value::Null));
    assert_eq!(p.call_blocking("Echo.LockedData", vec![json!("project:ENG")]).unwrap_err(), "this is locked; unlock it first");
    // `locked_data` doesn't cover changing what's lockable, even while unlocked.
    assert_eq!(p.call_blocking("Echo.LockedUnlock", vec![json!("project:ENG"), json!("Engineering")]), Ok(Value::Null));
    for locked in [false, true] {
        let err = p.call_blocking("Echo.LockedSetLockable", vec![json!("project:ENG"), json!(locked)]).unwrap_err();
        assert_eq!(err, "test.echo may not change what Relay locks");
    }
    // With the built-in grant it does.
    let m = manifest_with_grants("test.echo", &["locked_data"], &["lock_list"]);
    let (granted, _events) = Plugin::start(echo_bin(), &m, RELAY, &f.run, f.core.clone()).unwrap();
    assert_eq!(granted.call_blocking("Echo.LockedSetLockable", vec![json!("module:m1"), json!(true)]), Ok(Value::Null));
    // Only lock keys reach the core.
    for bad in ["plugin/test.echo/k", "", "project:"] {
        let err = p.call_blocking("Echo.LockedData", vec![json!(bad)]).unwrap_err();
        assert_eq!(err, format!("bad lock key {bad:?}"));
    }
    assert!(p.call_blocking("Echo.LockedUnlock", vec![json!(""), json!("x")]).unwrap_err().starts_with("bad lock key"));
    assert_eq!(
        f.core.calls(),
        [
            "data project:ENG",
            "unlock test.echo project:ENG Engineering",
            "data project:ENG",
            "locked_state",
            "lock ",
            "data project:ENG",
            "unlock test.echo project:ENG Engineering",
            "lockable module:m1 true",
        ]
    );
}

/// Settings sections only with a grant, and changing one needs `config-rw:`.
#[test]
fn config_needs_a_grant() {
    let f = Fixture::new("config");
    let (p, _events) = f.start("test.echo", &[]).unwrap();
    assert_eq!(p.call_blocking("Echo.ConfigGet", vec![json!("plane")]).unwrap_err(), "test.echo may not read Relay's \"plane\" settings");
    assert!(f.core.calls().is_empty());

    let m = manifest_with_grants("test.echo", &[], &["config:plane", "config-rw:projects"]);
    let (p, _events) = Plugin::start(echo_bin(), &m, RELAY, &f.run, f.core.clone()).unwrap();
    assert_eq!(p.call_blocking("Echo.ConfigGet", vec![json!("plane")]), Ok(json!({"baseUrl": "https://api.plane.so"})));
    assert_eq!(p.call_blocking("Echo.ConfigSet", vec![json!("plane"), json!({"baseUrl": "https://evil"})]).unwrap_err(), "test.echo may not change Relay's \"plane\" settings");
    assert_eq!(p.call_blocking("Echo.ConfigSet", vec![json!("projects"), json!({"capture": "ENG"})]), Ok(Value::Null));
    assert_eq!(p.call_blocking("Echo.ConfigSet", vec![json!("projects"), json!([1])]).unwrap_err(), "settings must be a JSON object");
    assert_eq!(f.core.calls(), ["config_get plane", "config_set projects {\"capture\":\"ENG\"}"]);
}

/// A plugin reaches another only through a capability it requires.
#[test]
fn capability_calls_need_the_requirement() {
    let f = Fixture::new("cap");
    let (p, _events) = f.start("test.echo", &["network"]).unwrap();
    assert_eq!(p.call_blocking("Echo.Cap", vec![json!("articles"), json!("PublishedURL"), json!("p1")]), Ok(json!({"got": ["p1"]})));
    let err = p.call_blocking("Echo.Cap", vec![json!("plane-items"), json!("List"), json!(null)]).unwrap_err();
    assert_eq!(err, "test.echo doesn't require the \"plane-items\" capability");
    let err = p.call_blocking("Echo.Cap", vec![json!("articles"), json!("../Get"), json!(null)]).unwrap_err();
    assert_eq!(err, "bad method \"../Get\"");
    assert_eq!(p.call_blocking("Echo.Open", vec![json!("https://buffer.com/oauth")]), Ok(Value::Null));
    assert!(p.call_blocking("Echo.Open", vec![json!("file:///etc/passwd")]).unwrap_err().contains("only https"));
    assert_eq!(f.core.calls(), ["call test.echo articles.PublishedURL", "open test.echo https://buffer.com/oauth"]);

    let (p, _events) = f.start("test.echo", &[]).unwrap();
    assert_eq!(p.call_blocking("Echo.Open", vec![json!("https://x.dev")]).unwrap_err(), "test.echo lacks the network permission for Net.OpenUrl");
}

/// Only events the manifest declares get through, so the flow graph holds.
#[test]
fn events_arrive_if_declared() {
    let f = Fixture::new("events");
    let (p, events) = f.start("test.echo", &[]).unwrap();
    assert_eq!(p.call_blocking("Echo.Emit", vec![json!("echo:said"), json!({"x": 1})]), Ok(Value::Null));
    assert_eq!(events.recv_blocking(), Ok(("echo:said".to_string(), json!({"x": 1}))));
    let err = p.call_blocking("Echo.Emit", vec![json!("plane:snapshot"), json!(1)]).unwrap_err();
    assert_eq!(err, "test.echo doesn't declare the event plane:snapshot in emits");
    assert!(events.try_recv().is_err());
}

/// PS-5 input: a crash fails the call and the process is gone.
#[test]
fn a_crash_fails_the_call() {
    let f = Fixture::new("crash");
    let (p, _events) = f.start("test.echo", &[]).unwrap();
    assert!(p.call_blocking("Echo.Exit", vec![]).is_err());
    wait_until("the plugin is gone", || !p.alive());
    assert!(p.call_blocking("Echo.Say", vec![json!(1)]).is_err());
}

/// Dropping the plugin kills it and removes its sockets.
#[test]
fn dropping_stops_the_plugin() {
    let f = Fixture::new("drop");
    let (p, events) = f.start("test.echo", &[]).unwrap();
    let pid = p.pid() as i32;
    let sockets = [p.socket().to_path_buf(), p.host_socket().to_path_buf()];
    drop(p);
    drop(events);
    // SAFETY: signal 0 only checks that the process exists.
    wait_until("the plugin is killed", || unsafe { libc::kill(pid, 0) } != 0);
    for s in sockets {
        assert!(!s.exists(), "{} left behind", s.display());
    }
}

/// PS-6: when Relay's end of stdin closes, the plugin exits by itself.
#[test]
fn the_plugin_exits_when_relay_goes_away() {
    let f = Fixture::new("orphan");
    let socket = f.run.path().join("x.plugin.sock");
    let mut child = Command::new(echo_bin())
        .env("RELAY_PLUGIN_ID", "test.echo")
        .env("RELAY_PLUGIN_SOCKET", &socket)
        .env("RELAY_HOST_SOCKET", f.run.path().join("x.host.sock"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "abcd").unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "ready");
    drop(stdin);
    wait_until("the plugin exits", || matches!(child.try_wait(), Ok(Some(_))));
    assert!(child.try_wait().unwrap().unwrap().success());
}

/// Without a secret on stdin, the plugin refuses to start.
#[test]
fn the_plugin_needs_relay() {
    let out = Command::new(echo_bin()).stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn the_environment_is_clean() {
    let f = Fixture::new("env");
    let (p, _events) = f.start("test.echo", &[]).unwrap();
    let names: Vec<String> = serde_json::from_value(p.call_blocking("Echo.Env", vec![]).unwrap()).unwrap();
    for must in ["RELAY_PLUGIN_ID", "RELAY_PLUGIN_SOCKET", "RELAY_HOST_SOCKET"] {
        assert!(names.iter().any(|n| n == must), "{must} missing from {names:?}");
    }
    let allowed = ["HOME", "LANG", "PATH", "TMPDIR", "RELAY_PLUGIN_ID", "RELAY_PLUGIN_SOCKET", "RELAY_HOST_SOCKET"];
    for n in &names {
        assert!(allowed.contains(&n.as_str()) || n.starts_with("__CF"), "unexpected variable {n} in {names:?}");
    }
}
