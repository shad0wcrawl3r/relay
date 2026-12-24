//! The plugin side (design/plugins-native.md §1).
//!
//! A plugin executable calls `serve` with its handler. Relay started it
//! with the socket paths in its environment and the secret on the first
//! line of stdin. `serve` serves the `Plugin` service, writes `ready`, and
//! exits when stdin closes, which happens when Relay goes away (PS-6).
//! Each call runs the handler on a blocking thread, so a handler may call
//! back into Relay through its `Ctx`.

use std::io::BufRead;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::metadata::MetadataValue;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Server};
use tonic::{Request, Response, Status};

use crate::process::{AddSecret, CheckSecret, LockState, UnlockMethod, bind, channel};
use crate::proto::host_client::HostClient;
use crate::proto::plugin_server::{Plugin, PluginServer};
use crate::proto::{self, PROTOCOL};

type Host = HostClient<InterceptedService<Channel, AddSecret>>;

/// What a handler can do besides answering: call into Relay.
/// Each call needs the manifest permission named in the proto. Cheap to
/// clone: clones share the connection.
#[derive(Clone)]
pub struct Ctx {
    host: Host,
    rt: tokio::runtime::Handle,
}

impl Ctx {
    fn run<T, F>(&self, f: impl FnOnce(Host) -> F) -> Result<T, String>
    where
        F: Future<Output = Result<Response<T>, Status>>,
    {
        self.rt.block_on(f(self.host.clone())).map(Response::into_inner).map_err(|s| s.message().to_string())
    }

    pub fn vault_get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let req = proto::KeyRequest { key: key.into() };
        let r = self.run(|mut h| async move { h.vault_get(req).await })?;
        Ok(r.found.then_some(r.value))
    }

    pub fn vault_put(&self, key: &str, value: &[u8]) -> Result<(), String> {
        let req = proto::BytesPut { key: key.into(), value: value.to_vec() };
        self.run(|mut h| async move { h.vault_put(req).await }).map(drop)
    }

    pub fn vault_delete(&self, key: &str) -> Result<(), String> {
        let req = proto::KeyRequest { key: key.into() };
        self.run(|mut h| async move { h.vault_delete(req).await }).map(drop)
    }

    pub fn secret_get(&self, key: &str) -> Result<Option<String>, String> {
        let req = proto::KeyRequest { key: key.into() };
        let r = self.run(|mut h| async move { h.secret_get(req).await })?;
        Ok(r.found.then_some(r.value))
    }

    pub fn secret_set(&self, key: &str, value: &str) -> Result<(), String> {
        let req = proto::StringPut { key: key.into(), value: value.into() };
        self.run(|mut h| async move { h.secret_set(req).await }).map(drop)
    }

    /// `privacy_keys` name the Plane projects or modules the prompt's content
    /// comes from; Relay sends locked content only to a private provider.
    pub fn ai_complete(&self, system: &str, prompt: &str, privacy_keys: &[String]) -> Result<String, String> {
        let req = proto::AiRequest { system: system.into(), prompt: prompt.into(), privacy_keys: privacy_keys.to_vec() };
        Ok(self.run(|mut h| async move { h.ai_complete(req).await })?.text)
    }

    /// `level` is debug, info, warn or error.
    pub fn log(&self, level: &str, message: &str) -> Result<(), String> {
        let req = proto::LogRequest { level: level.into(), message: message.into() };
        self.run(|mut h| async move { h.log(req).await }).map(drop)
    }

    pub fn notify(&self, title: &str, body: &str) -> Result<(), String> {
        let req = proto::NotifyRequest { title: title.into(), body: body.into() };
        self.run(|mut h| async move { h.notify(req).await }).map(drop)
    }

    /// Calls a method of a capability the manifest `requires`, served by
    /// whichever plugin the user linked to it.
    pub fn call(&self, capability: &str, method: &str, args: Vec<Value>) -> Result<Value, String> {
        let req = proto::CapabilityCall { capability: capability.into(), method: method.into(), args_json: Value::Array(args).to_string() };
        let r = self.run(|mut h| async move { h.call(req).await })?;
        serde_json::from_str(&r.result_json).map_err(|e| format!("{capability}.{method}: bad reply: {e}"))
    }

    /// Opens an https link in the browser (needs `network`).
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        let req = proto::UrlRequest { url: url.into() };
        self.run(|mut h| async move { h.open_url(req).await }).map(drop)
    }

    /// What's lockable and what's unlocked until when (needs `locked_data`).
    pub fn locked_state(&self) -> Result<LockState, String> {
        let r = self.run(|mut h| async move { h.locked_state(proto::Empty {}).await })?;
        let method = UnlockMethod { available: r.unlock_available, biometry: r.unlock_biometry, label: r.unlock_label };
        Ok(LockState { lockable: r.lockable, unlocked: r.unlocked.into_iter().collect(), auto_lock_minutes: r.auto_lock_minutes, method })
    }

    /// Asks the OS to confirm the device owner, then unlocks `key`
    /// (`project:<IDENTIFIER>` or `module:<id>`) until the auto-lock. `name`
    /// is what the prompt calls it.
    pub fn locked_unlock(&self, key: &str, name: &str) -> Result<(), String> {
        let req = proto::UnlockRequest { key: key.into(), name: name.into() };
        self.run(|mut h| async move { h.locked_unlock(req).await }).map(drop)
    }

    /// Relocks `key`, or everything when it's empty.
    pub fn locked_lock(&self, key: &str) -> Result<(), String> {
        let req = proto::KeyRequest { key: key.into() };
        self.run(|mut h| async move { h.locked_lock(req).await }).map(drop)
    }

    /// Adds `key` to the locked list or takes it off (needs the built-in-only
    /// `lock_list` grant).
    pub fn locked_set_lockable(&self, key: &str, locked: bool) -> Result<(), String> {
        let req = proto::LockablePut { key: key.into(), locked };
        self.run(|mut h| async move { h.locked_set_lockable(req).await }).map(drop)
    }

    /// A locked project's or module's data, only while it's unlocked.
    pub fn locked_data(&self, key: &str) -> Result<Value, String> {
        let req = proto::KeyRequest { key: key.into() };
        let r = self.run(|mut h| async move { h.locked_data(req).await })?;
        serde_json::from_str(&r.result_json).map_err(|e| format!("Locked.Data: bad reply: {e}"))
    }

    /// A section of Relay's settings (needs a `config:<section>` grant).
    pub fn config_get(&self, section: &str) -> Result<Value, String> {
        let req = proto::KeyRequest { key: section.into() };
        let r = self.run(|mut h| async move { h.config_get(req).await })?;
        serde_json::from_str(&r.result_json).map_err(|e| format!("settings: bad reply: {e}"))
    }

    /// Changes the given fields of a section (needs `config-rw:<section>`).
    pub fn config_set(&self, section: &str, fields: Value) -> Result<(), String> {
        let req = proto::ConfigPut { section: section.into(), json: fields.to_string() };
        self.run(|mut h| async move { h.config_set(req).await }).map(drop)
    }

    /// Sends an event. The manifest must declare it in `emits`.
    pub fn emit(&self, event: &str, data: Value) -> Result<(), String> {
        let req = proto::EventRequest { event: event.into(), data_json: data.to_string() };
        self.run(|mut h| async move { h.emit(req).await }).map(drop)
    }
}

type Handler = dyn Fn(&Ctx, &str, Vec<Value>) -> Result<Value, String> + Send + Sync;

struct Service {
    protocol: u32,
    plugin_id: String,
    version: String,
    ctx: Arc<Ctx>,
    handler: Arc<Handler>,
}

#[tonic::async_trait]
impl Plugin for Service {
    async fn hello(&self, _: Request<proto::HelloRequest>) -> Result<Response<proto::HelloReply>, Status> {
        Ok(Response::new(proto::HelloReply {
            protocol: self.protocol,
            plugin_id: self.plugin_id.clone(),
            version: self.version.clone(),
        }))
    }

    async fn invoke(&self, req: Request<proto::InvokeRequest>) -> Result<Response<proto::InvokeReply>, Status> {
        let req = req.into_inner();
        let args: Vec<Value> = serde_json::from_str(&req.args_json)
            .map_err(|e| Status::invalid_argument(format!("{}: args must be a JSON array: {e}", req.method)))?;
        let (ctx, handler) = (self.ctx.clone(), self.handler.clone());
        let result = tokio::task::spawn_blocking(move || handler(&ctx, &req.method, args))
            .await
            .map_err(|_| Status::internal("the handler panicked"))?;
        match result {
            Ok(v) => Ok(Response::new(proto::InvokeReply { result_json: v.to_string() })),
            Err(e) => Err(Status::unknown(e)),
        }
    }
}

/// Serves calls from Relay until it goes away, then exits the process.
/// The plugin id comes from RELAY_PLUGIN_ID.
pub fn serve<F>(version: &str, handler: F) -> !
where
    F: Fn(&Ctx, &str, Vec<Value>) -> Result<Value, String> + Send + Sync + 'static,
{
    serve_with_protocol(PROTOCOL, version, handler)
}

/// Like serve, answering `Hello` with `protocol`.
/// Tests use it to pretend to be another version.
pub fn serve_with_protocol<F>(protocol: u32, version: &str, handler: F) -> !
where
    F: Fn(&Ctx, &str, Vec<Value>) -> Result<Value, String> + Send + Sync + 'static,
{
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    let (Some(id), Some(socket), Some(host_socket)) =
        (env("RELAY_PLUGIN_ID"), env("RELAY_PLUGIN_SOCKET"), env("RELAY_HOST_SOCKET"))
    else {
        eprintln!("start me from Relay: RELAY_PLUGIN_ID, RELAY_PLUGIN_SOCKET or RELAY_HOST_SOCKET is missing");
        std::process::exit(2);
    };
    let plugin_id = id.to_string_lossy().into_owned();

    // The first line of stdin is the secret; EOF after it means Relay is gone.
    let mut stdin = std::io::stdin().lock();
    let mut secret = String::new();
    if stdin.read_line(&mut secret).unwrap_or(0) == 0 || secret.trim().is_empty() {
        eprintln!("{plugin_id}: start me from Relay (no secret on stdin)");
        std::process::exit(2);
    }
    let secret: Arc<str> = secret.trim().into();
    drop(stdin);
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap_or_else(|e| {
        eprintln!("{plugin_id}: {e}");
        std::process::exit(2)
    });
    let value = MetadataValue::try_from(&*secret).unwrap_or_else(|_| {
        eprintln!("{plugin_id}: the secret isn't ASCII");
        std::process::exit(2)
    });
    let host = {
        let _rt = rt.enter();
        HostClient::with_interceptor(channel(&PathBuf::from(&host_socket)), AddSecret(value))
    };
    let service = Service {
        protocol,
        plugin_id: plugin_id.clone(),
        version: version.into(),
        ctx: Arc::new(Ctx { host, rt: rt.handle().clone() }),
        handler: Arc::new(handler),
    };
    let served = rt.block_on(async move {
        let listener = bind(&PathBuf::from(&socket)).map_err(|e| format!("serving {}: {e}", socket.display()))?;
        println!("ready");
        Server::builder()
            .add_service(PluginServer::with_interceptor(service, CheckSecret(secret)))
            .serve_with_incoming(UnixListenerStream::new(listener))
            .await
            .map_err(|e| e.to_string())
    });
    if let Err(e) = served {
        eprintln!("{plugin_id}: {e}");
        std::process::exit(1);
    }
    std::process::exit(0)
}
