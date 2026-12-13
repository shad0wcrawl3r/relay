//! Starts the echo test plugin through the host.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_plugin::manifest::Manifest;
use relay_plugin::process::{Handler, Plugin};
use serde_json::{Value, json};

const RELAY: &str = "0.1.0";

fn echo_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_relay-plugin-echo"))
}

fn manifest(id: &str, perms: &[&str]) -> Manifest {
    Manifest::parse(
        &json!({
            "id": id, "name": "Echo", "publisher": "Relay", "version": "0.1.0", "min_relay": "0.0.0",
            "exec": "echo", "services": ["Echo"], "permissions": perms,
        })
        .to_string(),
    )
    .unwrap()
}

fn handler() -> Handler {
    Arc::new(|method: &str, args: Vec<Value>| match method {
        "Vault.Get" => Ok(json!(format!("secret-for-{}", args.first().and_then(Value::as_str).unwrap_or("")))),
        _ => Err("no such core method".into()),
    })
}

fn start(id: &str, perms: &[&str]) -> (Arc<Plugin>, async_channel::Receiver<(String, Value)>) {
    Plugin::start(echo_bin(), &manifest(id, perms), RELAY, handler()).unwrap()
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn hello_then_call() {
    let (p, _events) = start("test.echo", &[]);
    assert_eq!(p.id(), "test.echo");
    assert!(p.alive());
    assert_eq!(p.call_blocking("Echo.Say", vec![json!("hi")]), Ok(json!("hi")));
    let quoted = json!({"text": "say \"hi\"\nplease"});
    assert_eq!(p.call_blocking("Echo.Say", vec![quoted.clone()]), Ok(quoted));
    let err = p.call_blocking("Echo.Nope", vec![]).unwrap_err();
    assert!(err.contains("unknown method"), "{err}");
}

#[test]
fn async_call() {
    let (p, _events) = start("test.echo", &[]);
    let fut = p.call("Echo.Say", vec![json!(7)]);
    assert_eq!(futures_lite_block_on(fut), Ok(json!(7)));
}

/// Drives a future to completion on this thread.
fn futures_lite_block_on<F: std::future::Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park_timeout(Duration::from_millis(50));
    }
}

#[test]
fn another_protocol_is_refused() {
    let err = match Plugin::start(echo_bin(), &manifest("test.oldproto", &[]), RELAY, handler()) {
        Ok(_) => panic!("a plugin speaking protocol 0 was accepted"),
        Err(e) => e,
    };
    assert!(err.contains("protocol"), "{err}");
}

#[test]
fn a_missing_executable_is_an_error() {
    let err = match Plugin::start(Path::new("/nonexistent/relay-plugin"), &manifest("test.echo", &[]), RELAY, handler()) {
        Ok(_) => panic!("started a missing executable"),
        Err(e) => e,
    };
    assert!(err.starts_with("starting /nonexistent/relay-plugin"), "{err}");
}

#[test]
fn core_calls_pass_the_gate() {
    let (p, _events) = start("test.echo", &["vault"]);
    assert_eq!(p.call_blocking("Echo.Vault", vec![json!("k")]), Ok(json!("secret-for-k")));

    let (p, _events) = start("test.echo", &[]);
    let err = p.call_blocking("Echo.Vault", vec![json!("k")]).unwrap_err();
    assert!(err.contains("lacks the vault permission"), "{err}");
}

#[test]
fn events_arrive() {
    let (p, events) = start("test.echo", &[]);
    assert_eq!(p.call_blocking("Echo.Emit", vec![json!("x")]), Ok(Value::Null));
    assert_eq!(events.recv_blocking(), Ok(("echo:said".to_string(), json!("x"))));
}

#[test]
fn a_crash_fails_the_call() {
    let (p, _events) = start("test.echo", &[]);
    assert!(p.call_blocking("Echo.Exit", vec![]).is_err());
    wait_until("the plugin is gone", || !p.alive());
    let err = p.call_blocking("Echo.Say", vec![json!(1)]).unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn dropping_kills_the_plugin() {
    let (p, events) = start("test.echo", &[]);
    let pid = p.pid();
    drop(p);
    drop(events);
    // SAFETY: signal 0 only checks that the process exists.
    wait_until("the plugin is killed", || unsafe { libc::kill(pid as i32, 0) } != 0);
}

#[test]
fn the_environment_is_clean() {
    let (p, _events) = start("test.echo", &[]);
    let names: Vec<String> = serde_json::from_value(p.call_blocking("Echo.Env", vec![]).unwrap()).unwrap();
    assert!(names.iter().any(|n| n == "RELAY_PLUGIN_ID"), "{names:?}");
    let allowed = ["HOME", "LANG", "PATH", "RELAY_PLUGIN_ID", "TMPDIR"];
    for n in &names {
        assert!(allowed.contains(&n.as_str()) || n.starts_with("__CF"), "unexpected variable {n} in {names:?}");
    }
}
