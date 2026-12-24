//! The host side of a running plugin (design/plugins-native.md §1).
//!
//! Relay starts the plugin with two socket paths in its environment and a
//! secret on the first line of its stdin. The plugin serves `Plugin` on
//! one socket and writes `ready`; Relay serves `Host` on the other, for
//! that plugin alone, and checks the plugin's `Hello`. Calls the plugin
//! makes into Relay pass the gate before they reach the core.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::metadata::MetadataValue;
use tonic::service::Interceptor;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Endpoint, Server, Uri};
use tonic::{Request, Response, Status};

use crate::gate;
use crate::manifest::Manifest;
use crate::proto::host_server::{Host, HostServer};
use crate::proto::plugin_client::PluginClient;
use crate::proto::{self, PROTOCOL, SECRET_KEY};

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

/// What Relay does for a plugin's calls, after the gate let them through.
/// Vault and secret keys arrive already namespaced (`plugin/<id>/<key>`).
pub trait Core: Send + Sync + 'static {
    fn vault_get(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    fn vault_put(&self, key: &str, value: &[u8]) -> Result<(), String>;
    fn vault_delete(&self, key: &str) -> Result<(), String>;
    fn secret_get(&self, key: &str) -> Result<Option<String>, String>;
    fn secret_set(&self, key: &str, value: &str) -> Result<(), String>;
    /// Must go through the AI client with the plugin as origin, so locked
    /// content only reaches a private provider (PS-9).
    fn ai_complete(&self, plugin_id: &str, system: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String>;
    /// Goes to the in-memory logs at the plugin's level (PS-10).
    fn log(&self, plugin_id: &str, level: &str, message: &str);
    fn notify(&self, plugin_id: &str, title: &str, body: &str) -> Result<(), String>;
    /// Calls `<capability>.<method>` on the plugin linked to `plugin_id`'s
    /// requirement. The gate has checked the plugin requires it.
    fn call_capability(&self, plugin_id: &str, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String> {
        let _ = (plugin_id, args);
        Err(format!("{capability}.{method}: no plugin provides {capability}"))
    }
    /// Opens an https link in the browser.
    fn open_url(&self, plugin_id: &str, url: &str) -> Result<(), String> {
        let _ = (plugin_id, url);
        Err("Relay can't open links for plugins here".to_string())
    }
    /// The `Locked.` methods. The gate has checked the plugin has
    /// `locked_data` and the key's form. The core serves a locked project's
    /// or module's data only while it's unlocked, and never logs it.
    fn locked_state(&self) -> Result<LockState, String> {
        Err(NO_LOCKED.to_string())
    }
    fn locked_unlock(&self, plugin_id: &str, key: &str, name: &str) -> Result<(), String> {
        let _ = (plugin_id, key, name);
        Err(NO_LOCKED.to_string())
    }
    fn locked_lock(&self, key: &str) -> Result<(), String> {
        let _ = key;
        Err(NO_LOCKED.to_string())
    }
    fn locked_set_lockable(&self, key: &str, locked: bool) -> Result<(), String> {
        let _ = (key, locked);
        Err(NO_LOCKED.to_string())
    }
    fn locked_data(&self, key: &str) -> Result<Value, String> {
        let _ = key;
        Err(NO_LOCKED.to_string())
    }
    /// A settings section; the gate has checked the plugin's grant.
    fn config_get(&self, section: &str) -> Result<Value, String> {
        let _ = section;
        Err("Relay can't share its settings here".to_string())
    }
    fn config_set(&self, section: &str, fields: Value) -> Result<(), String> {
        let _ = (section, fields);
        Err("Relay can't share its settings here".to_string())
    }
}

const NO_LOCKED: &str = "Relay can't serve locked data here";

/// What's lockable and what's unlocked (`Locked.State`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LockState {
    pub lockable: Vec<String>,
    /// Unlocked key → when its unlock expires, Unix milliseconds.
    pub unlocked: std::collections::BTreeMap<String, i64>,
    pub auto_lock_minutes: u32,
    /// How unlocking verifies the user.
    pub method: UnlockMethod,
}

/// How `Locked.Unlock` verifies the user, as Go's `unlock.Method`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct UnlockMethod {
    pub available: bool,
    /// "touchid", "faceid", "opticid" or "".
    pub biometry: String,
    pub label: String,
}

/// A plugin's events: (name, data).
pub type Events = async_channel::Receiver<(String, Value)>;

/// How long a plugin has to be ready and answer `Hello`.
const HANDSHAKE: Duration = Duration::from_secs(5);

/// Variables a plugin's environment keeps; everything else is cleared.
const KEEP_ENV: [&str; 4] = ["PATH", "HOME", "LANG", "TMPDIR"];

/// The runtime the host's gRPC clients and servers run on.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("relay-plugins")
            .enable_all()
            .build()
            .expect("starting the plugin runtime")
    })
}

/// This launch's socket folder, `<base>/run/<pid>` (0700).
/// It is removed when dropped.
pub struct RunDir {
    path: PathBuf,
    next: AtomicU32,
}

impl RunDir {
    /// Creates the folder, and removes those of launches no longer running.
    pub fn create(base: &Path) -> Result<RunDir, String> {
        let fail = |e: std::io::Error| format!("plugin sockets in {}: {e}", base.display());
        let run = base.join("run");
        std::fs::create_dir_all(&run).map_err(fail)?;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).map_err(fail)?;
        let me = std::process::id();
        if let Ok(entries) = std::fs::read_dir(&run) {
            for e in entries.flatten() {
                let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                    continue;
                };
                if pid == me || !running(pid) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        let path = run.join(me.to_string());
        std::fs::create_dir(&path).map_err(fail)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).map_err(fail)?;
        Ok(RunDir { path, next: AtomicU32::new(1) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn sockets(&self) -> (PathBuf, PathBuf) {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        (self.path.join(format!("{n}.plugin.sock")), self.path.join(format!("{n}.host.sock")))
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Whether a process with this pid exists.
fn running(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else { return false };
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// A random per-launch secret, hex.
fn new_secret() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("making a plugin secret: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Adds the secret to every outgoing call.
#[derive(Clone)]
pub(crate) struct AddSecret(pub(crate) MetadataValue<tonic::metadata::Ascii>);

impl Interceptor for AddSecret {
    fn call(&mut self, mut req: Request<()>) -> Result<Request<()>, Status> {
        req.metadata_mut().insert(SECRET_KEY, self.0.clone());
        Ok(req)
    }
}

/// Refuses incoming calls without the secret (PS-3).
#[derive(Clone)]
pub(crate) struct CheckSecret(pub(crate) Arc<str>);

impl Interceptor for CheckSecret {
    fn call(&mut self, req: Request<()>) -> Result<Request<()>, Status> {
        let got = req.metadata().get(SECRET_KEY).map(|v| v.as_bytes()).unwrap_or_default();
        if constant_time_eq(got, self.0.as_bytes()) {
            Ok(req)
        } else {
            Err(Status::unauthenticated("wrong or missing secret"))
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Binds a socket file readable and writable only by this user.
pub(crate) fn bind(path: &Path) -> std::io::Result<UnixListener> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// A gRPC channel over a socket file. Connects on first use.
pub(crate) fn channel(path: &Path) -> Channel {
    let path = path.to_path_buf();
    Endpoint::from_static("http://relay.plugin").connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
        let path = path.clone();
        async move { Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(path).await?)) }
    }))
}

type Client = PluginClient<InterceptedService<Channel, AddSecret>>;

/// A running plugin. Dropping the last reference stops it.
pub struct Plugin {
    id: String,
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    client: Client,
    socket: PathBuf,
    host_socket: PathBuf,
    stop_host: Mutex<Option<oneshot::Sender<()>>>,
}

impl Plugin {
    /// Starts a plugin and checks its handshake. Blocks for up to 5 s.
    /// Returns it with the receiver of its events.
    /// Don't call it from inside the plugin runtime.
    pub fn start(
        exec: &Path,
        manifest: &Manifest,
        relay_version: &str,
        run: &RunDir,
        core: Arc<dyn Core>,
    ) -> Result<(Arc<Plugin>, Events), String> {
        Self::start_with_env(exec, manifest, relay_version, run, core, &[])
    }

    /// Like `start`, adding variables its grants allow (`RELAY_POSTS_DIR`).
    pub fn start_with_env(
        exec: &Path,
        manifest: &Manifest,
        relay_version: &str,
        run: &RunDir,
        core: Arc<dyn Core>,
        env: &[(&str, &Path)],
    ) -> Result<(Arc<Plugin>, Events), String> {
        let fail = |e: std::io::Error| format!("starting {}: {e}", exec.display());
        let secret: Arc<str> = new_secret()?.into();
        let (socket, host_socket) = run.sockets();

        // Relay's side first, so the plugin can call it as soon as it runs.
        let (events_tx, events) = async_channel::unbounded();
        let host = HostService { manifest: manifest.clone(), core, events: events_tx };
        let listener = {
            let _rt = runtime().enter();
            bind(&host_socket).map_err(fail)?
        };
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        runtime().spawn(
            Server::builder()
                .add_service(HostServer::with_interceptor(host, CheckSecret(secret.clone())))
                .serve_with_incoming_shutdown(UnixListenerStream::new(listener), async {
                    let _ = stop_rx.await;
                }),
        );
        let cleanup = |child: Option<&mut Child>| {
            if let Some(c) = child {
                let _ = c.kill();
                let _ = c.wait();
            }
            let _ = std::fs::remove_file(&socket);
            let _ = std::fs::remove_file(&host_socket);
        };

        let mut cmd = Command::new(exec);
        cmd.env_clear();
        for name in KEEP_ENV {
            if let Some(v) = std::env::var_os(name) {
                cmd.env(name, v);
            }
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.env("RELAY_PLUGIN_ID", &manifest.id)
            .env("RELAY_PLUGIN_SOCKET", &socket)
            .env("RELAY_HOST_SOCKET", &host_socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = stop_tx.send(());
                cleanup(None);
                return Err(fail(e));
            }
        };

        let ready = (|| {
            let mut stdin = child.stdin.take().ok_or("no stdin")?;
            writeln!(stdin, "{secret}").map_err(|_| "the plugin exited before it was ready".to_string())?;
            let stdout = child.stdout.take().ok_or("no stdout")?;
            wait_ready(stdout)?;
            Ok::<_, String>(stdin)
        })();
        let stdin = match ready {
            Ok(s) => s,
            Err(e) => {
                let _ = stop_tx.send(());
                cleanup(Some(&mut child));
                return Err(e);
            }
        };

        let value = MetadataValue::try_from(&*secret).expect("hex is ASCII");
        let client = {
            let _rt = runtime().enter();
            PluginClient::with_interceptor(channel(&socket), AddSecret(value))
        };
        let hello = proto::HelloRequest {
            protocol: PROTOCOL,
            relay_version: relay_version.into(),
            plugin_id: manifest.id.clone(),
        };
        let mut c = client.clone();
        let sent = hello.clone();
        let answer = runtime().block_on(async move { tokio::time::timeout(HANDSHAKE, c.hello(sent)).await });
        let checked = match answer {
            Err(_) => Err("no handshake from the plugin".to_string()),
            Ok(Err(status)) => Err(format!("handshake refused: {}", status.message())),
            Ok(Ok(reply)) => proto::check_reply(&hello, reply.get_ref()),
        };
        if let Err(e) = checked {
            let _ = stop_tx.send(());
            drop(stdin);
            cleanup(Some(&mut child));
            return Err(e);
        }

        let plugin = Plugin {
            id: manifest.id.clone(),
            child: Mutex::new(child),
            stdin: Mutex::new(Some(stdin)),
            client,
            socket,
            host_socket,
            stop_host: Mutex::new(Some(stop_tx)),
        };
        Ok((Arc::new(plugin), events))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().unwrap().id()
    }

    /// The socket the plugin serves on.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The socket Relay serves this plugin on.
    pub fn host_socket(&self) -> &Path {
        &self.host_socket
    }

    /// Whether the process is still running.
    pub fn alive(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }

    /// Calls a method the plugin serves.
    pub fn call(&self, method: &str, args: Vec<Value>) -> impl std::future::Future<Output = Result<Value, String>> + use<> {
        let rx = self.send(method, args);
        async move { rx.recv().await.map_err(|_| "plugin stopped".to_string())? }
    }

    /// Calls a method the plugin serves and blocks until it answers.
    /// Don't call it from inside the plugin runtime.
    pub fn call_blocking(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        self.send(method, args).recv_blocking().map_err(|_| "plugin stopped".to_string())?
    }

    fn send(&self, method: &str, args: Vec<Value>) -> async_channel::Receiver<Result<Value, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let mut client = self.client.clone();
        let req = proto::InvokeRequest { method: method.into(), args_json: Value::Array(args).to_string() };
        let method = method.to_string();
        runtime().spawn(async move {
            let result = match client.invoke(req).await {
                Ok(reply) => serde_json::from_str(&reply.into_inner().result_json)
                    .map_err(|e| format!("{method}: bad result from the plugin: {e}")),
                Err(s) if s.code() == tonic::Code::Unavailable => Err(format!("{method}: the plugin isn't running")),
                Err(s) => Err(s.message().to_string()),
            };
            let _ = tx.send(result).await;
        });
        rx
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // Closing stdin tells the plugin to exit; kill it anyway.
        drop(self.stdin.get_mut().unwrap_or_else(|e| e.into_inner()).take());
        let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
        if let Some(stop) = self.stop_host.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = stop.send(());
        }
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(&self.host_socket);
    }
}

/// Waits for the plugin's `ready` line, then keeps draining its stdout so
/// a plugin that prints doesn't block.
fn wait_ready(stdout: std::process::ChildStdout) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("plugin stdout".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let first = match reader.read_line(&mut line) {
                Ok(n) if n > 0 => Ok(line.trim_end().to_string()),
                _ => Err(()),
            };
            let _ = tx.send(first);
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        })
        .map_err(|e| e.to_string())?;
    match rx.recv_timeout(HANDSHAKE) {
        Ok(Ok(line)) if line == "ready" => Ok(()),
        Ok(Ok(_)) => Err("bad handshake: the plugin's first line wasn't \"ready\"".into()),
        Ok(Err(())) => Err("the plugin exited before it was ready".into()),
        Err(_) => Err("no handshake from the plugin".into()),
    }
}

/// Relay's side of one plugin's calls.
struct HostService {
    manifest: Manifest,
    core: Arc<dyn Core>,
    events: async_channel::Sender<(String, Value)>,
}

impl HostService {
    fn allow(&self, method: &str) -> Result<(), Status> {
        gate::check(&self.manifest, method).map_err(Status::permission_denied)
    }

    fn key(&self, key: &str) -> Result<String, Status> {
        gate::namespaced(&self.manifest.id, key).map_err(Status::invalid_argument)
    }

    /// Runs a core call off the async threads.
    async fn core<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Core) -> Result<T, String> + Send + 'static,
    ) -> Result<T, Status> {
        let core = self.core.clone();
        tokio::task::spawn_blocking(move || f(&*core))
            .await
            .map_err(|_| Status::internal("the core call failed"))?
            .map_err(Status::unknown)
    }
}

#[tonic::async_trait]
impl Host for HostService {
    async fn vault_get(&self, req: Request<proto::KeyRequest>) -> Result<Response<proto::BytesReply>, Status> {
        self.allow("Vault.Get")?;
        let key = self.key(&req.into_inner().key)?;
        let v = self.core(move |c| c.vault_get(&key)).await?;
        Ok(Response::new(proto::BytesReply { found: v.is_some(), value: v.unwrap_or_default() }))
    }

    async fn vault_put(&self, req: Request<proto::BytesPut>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Vault.Put")?;
        let req = req.into_inner();
        let key = self.key(&req.key)?;
        self.core(move |c| c.vault_put(&key, &req.value)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn vault_delete(&self, req: Request<proto::KeyRequest>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Vault.Delete")?;
        let key = self.key(&req.into_inner().key)?;
        self.core(move |c| c.vault_delete(&key)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn secret_get(&self, req: Request<proto::KeyRequest>) -> Result<Response<proto::StringReply>, Status> {
        self.allow("Secrets.Get")?;
        let key = gate::secret_key(&self.manifest, &req.into_inner().key).map_err(Status::permission_denied)?;
        let v = self.core(move |c| c.secret_get(&key)).await?;
        Ok(Response::new(proto::StringReply { found: v.is_some(), value: v.unwrap_or_default() }))
    }

    async fn secret_set(&self, req: Request<proto::StringPut>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Secrets.Set")?;
        let req = req.into_inner();
        let key = gate::secret_write_key(&self.manifest, &req.key).map_err(Status::permission_denied)?;
        self.core(move |c| c.secret_set(&key, &req.value)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn ai_complete(&self, req: Request<proto::AiRequest>) -> Result<Response<proto::AiReply>, Status> {
        self.allow("Ai.Complete")?;
        let req = req.into_inner();
        let id = self.manifest.id.clone();
        let text = self.core(move |c| c.ai_complete(&id, &req.system, &req.prompt, &req.privacy_keys)).await?;
        Ok(Response::new(proto::AiReply { text }))
    }

    async fn log(&self, req: Request<proto::LogRequest>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Log.Write")?;
        let req = req.into_inner();
        if !matches!(req.level.as_str(), "debug" | "info" | "warn" | "error") {
            return Err(Status::invalid_argument(format!("bad log level {:?}", req.level)));
        }
        let id = self.manifest.id.clone();
        self.core(move |c| {
            c.log(&id, &req.level, &req.message);
            Ok(())
        })
        .await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn notify(&self, req: Request<proto::NotifyRequest>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Notify.Send")?;
        let req = req.into_inner();
        let id = self.manifest.id.clone();
        self.core(move |c| c.notify(&id, &req.title, &req.body)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn call(&self, req: Request<proto::CapabilityCall>) -> Result<Response<proto::InvokeReply>, Status> {
        let req = req.into_inner();
        gate::capability_call(&self.manifest, &req.capability, &req.method).map_err(Status::permission_denied)?;
        let args: Vec<Value> = serde_json::from_str(&req.args_json)
            .map_err(|e| Status::invalid_argument(format!("{}.{}: args must be a JSON array: {e}", req.capability, req.method)))?;
        let id = self.manifest.id.clone();
        let v = self.core(move |c| c.call_capability(&id, &req.capability, &req.method, args)).await?;
        Ok(Response::new(proto::InvokeReply { result_json: v.to_string() }))
    }

    async fn open_url(&self, req: Request<proto::UrlRequest>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Net.OpenUrl")?;
        let url = req.into_inner().url;
        if !url.starts_with("https://") || url.len() > 4096 || url.chars().any(char::is_control) {
            return Err(Status::invalid_argument("only https links can be opened"));
        }
        let id = self.manifest.id.clone();
        self.core(move |c| c.open_url(&id, &url)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn locked_state(&self, _: Request<proto::Empty>) -> Result<Response<proto::LockState>, Status> {
        self.allow("Locked.State")?;
        let st = self.core(|c| c.locked_state()).await?;
        Ok(Response::new(proto::LockState {
            lockable: st.lockable,
            unlocked: st.unlocked.into_iter().collect(),
            auto_lock_minutes: st.auto_lock_minutes,
            unlock_available: st.method.available,
            unlock_biometry: st.method.biometry,
            unlock_label: st.method.label,
        }))
    }

    async fn locked_unlock(&self, req: Request<proto::UnlockRequest>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Locked.Unlock")?;
        let req = req.into_inner();
        gate::lock_key(&req.key, false).map_err(Status::invalid_argument)?;
        let id = self.manifest.id.clone();
        self.core(move |c| c.locked_unlock(&id, &req.key, &req.name)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn locked_lock(&self, req: Request<proto::KeyRequest>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Locked.Lock")?;
        let key = req.into_inner().key;
        gate::lock_key(&key, true).map_err(Status::invalid_argument)?;
        self.core(move |c| c.locked_lock(&key)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn locked_set_lockable(&self, req: Request<proto::LockablePut>) -> Result<Response<proto::Empty>, Status> {
        self.allow("Locked.SetLockable")?;
        gate::lock_list(&self.manifest).map_err(Status::permission_denied)?;
        let req = req.into_inner();
        gate::lock_key(&req.key, false).map_err(Status::invalid_argument)?;
        self.core(move |c| c.locked_set_lockable(&req.key, req.locked)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn locked_data(&self, req: Request<proto::KeyRequest>) -> Result<Response<proto::InvokeReply>, Status> {
        self.allow("Locked.Data")?;
        let key = req.into_inner().key;
        gate::lock_key(&key, false).map_err(Status::invalid_argument)?;
        let v = self.core(move |c| c.locked_data(&key)).await?;
        Ok(Response::new(proto::InvokeReply { result_json: v.to_string() }))
    }

    async fn config_get(&self, req: Request<proto::KeyRequest>) -> Result<Response<proto::InvokeReply>, Status> {
        let section = req.into_inner().key;
        gate::config_section(&self.manifest, &section, false).map_err(Status::permission_denied)?;
        let v = self.core(move |c| c.config_get(&section)).await?;
        Ok(Response::new(proto::InvokeReply { result_json: v.to_string() }))
    }

    async fn config_set(&self, req: Request<proto::ConfigPut>) -> Result<Response<proto::Empty>, Status> {
        let req = req.into_inner();
        gate::config_section(&self.manifest, &req.section, true).map_err(Status::permission_denied)?;
        let fields: Value = serde_json::from_str(&req.json).map_err(|e| Status::invalid_argument(format!("settings: {e}")))?;
        if !fields.is_object() {
            return Err(Status::invalid_argument("settings must be a JSON object"));
        }
        self.core(move |c| c.config_set(&req.section, fields)).await?;
        Ok(Response::new(proto::Empty {}))
    }

    async fn emit(&self, req: Request<proto::EventRequest>) -> Result<Response<proto::Empty>, Status> {
        let req = req.into_inner();
        if !self.manifest.emits.contains(&req.event) {
            return Err(Status::permission_denied(format!(
                "{} doesn't declare the event {} in emits",
                self.manifest.id, req.event
            )));
        }
        let data: Value = if req.data_json.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&req.data_json).map_err(|e| Status::invalid_argument(format!("event data: {e}")))?
        };
        let _ = self.events.send((req.event, data)).await;
        Ok(Response::new(proto::Empty {}))
    }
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

    #[test]
    fn lock_state_reads_go_json() {
        let st: LockState = serde_json::from_str(r#"{"lockable":["project:ENG"],"unlocked":{"project:ENG":1765972800000},"autoLockMinutes":15,"method":{"available":true,"biometry":"touchid","label":"Unlock with Touch ID"}}"#).unwrap();
        assert_eq!(st.method.label, "Unlock with Touch ID");
        assert_eq!(st.lockable, ["project:ENG"]);
        assert_eq!(st.unlocked.get("project:ENG"), Some(&1765972800000));
        assert_eq!(st.auto_lock_minutes, 15);
    }

    #[test]
    fn secrets_compare() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(!constant_time_eq(b"", b"a"));
        let a = new_secret().unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(a, new_secret().unwrap());
    }

    #[test]
    fn run_dir_is_private_and_stale_ones_go() {
        let base = std::env::temp_dir().join(format!("relay-rundir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // i32::MAX is above any macOS pid, so its folder is stale.
        let stale = base.join("run").join(i32::MAX.to_string());
        std::fs::create_dir_all(&stale).unwrap();
        let run = RunDir::create(&base).unwrap();
        assert!(!stale.exists());
        let mode = std::fs::metadata(run.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let (a, b) = run.sockets();
        assert_ne!(a, b);
        assert!(a.as_os_str().len() < 104);
        let path = run.path().to_path_buf();
        drop(run);
        assert!(!path.exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
