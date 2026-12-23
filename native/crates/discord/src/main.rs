//! relay-discord: the Discord plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol. One background thread keeps the
//! Gateway connection while a token and application ID are set.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_discord::gateway::{Action, Session};
use relay_discord::{API, Config, Relay, announcement, answer, commands, parse_use};
use relay_plugin::sdk::{self, Ctx};
use serde_json::{Map, Value, json};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

const UA: &str = "DiscordBot (https://github.com/shad0wcrawl3r/relay, 0.1)";

/// Relay, through the capabilities the manifest requires.
struct Caps(Ctx);

impl Relay for Caps {
    fn posts(&self) -> Result<Value, String> {
        self.0.call("articles", "List", vec![])
    }
    fn create_draft(&self, title: &str) -> Result<Value, String> {
        self.0.call("articles", "CreateDraft", vec![json!({"title": title, "body": ""})])
    }
    fn items(&self) -> Result<Value, String> {
        self.0.call("plane-items", "Items", vec![])
    }
}

#[derive(Default)]
struct Bot {
    /// What the running connection was started with.
    key: (String, String),
    stop: Option<Arc<AtomicBool>>,
}

#[derive(Default, Clone)]
struct Shared {
    cfg: Config,
    status: String,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into()
}

fn rest(token: &str, method: &str, path: &str, body: &Value) -> Result<Value, String> {
    let url = format!("{API}{path}");
    let a = agent();
    let auth = format!("Bot {token}");
    let req = match method {
        "PUT" => a.put(&url),
        "PATCH" => a.patch(&url),
        _ => a.post(&url),
    };
    let mut r = req.header("Authorization", &auth).header("User-Agent", UA).send_json(body).map_err(|_| "Discord couldn't be reached".to_string())?;
    let code = r.status().as_u16();
    if (200..300).contains(&code) {
        return Ok(r.body_mut().read_json::<Value>().unwrap_or(Value::Null));
    }
    // Discord's error message names no secret.
    let msg = r.body_mut().read_json::<Value>().ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or_default();
    Err(format!("Discord answered HTTP {code}{}", if msg.is_empty() { String::new() } else { format!(": {msg}") }))
}

fn set_status(shared: &Mutex<Shared>, s: impl Into<String>) {
    shared.lock().unwrap_or_else(|e| e.into_inner()).status = s.into();
}

/// Connects and serves until stopped or a fatal close.
fn run(c: Ctx, token: String, app_id: String, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    match rest(&token, "PUT", &format!("/applications/{app_id}/commands"), &commands()) {
        Ok(_) => {
            let _ = c.log("info", "discord: /relay registered");
        }
        Err(e) => {
            let _ = c.log("warn", &format!("discord: registering /relay failed: {e}"));
            set_status(&shared, format!("Couldn't register /relay: {e}"));
            let _ = c.notify("Discord", &format!("Couldn't register /relay: {e}."));
            return;
        }
    }
    let mut session = Session::new(token.clone());
    let mut resume = false;
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        let outcome = connection(&c, &mut session, resume, &token, &shared, &stop);
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match outcome {
            Action::Fatal(why) => {
                let _ = c.log("warn", &format!("discord: stopped: {why}"));
                set_status(&shared, why.clone());
                let _ = c.notify("Discord", &format!("{why}. Check the token in Settings → Plugins → Discord."));
                return;
            }
            Action::Reconnect { resume: r } => resume = r,
            _ => resume = true,
        }
        // A connection that lasted a while resets the wait.
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(1);
        }
        set_status(&shared, "Reconnecting…");
        let until = Instant::now() + backoff;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
    set_status(&shared, "Off");
}

fn read_timeout(ws: &WebSocket<MaybeTlsStream<TcpStream>>) {
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::Rustls(s) => s.get_ref(),
        _ => return,
    };
    let _ = tcp.set_read_timeout(Some(Duration::from_millis(500)));
}

/// One WebSocket connection; returns why it ended.
fn connection(c: &Ctx, s: &mut Session, resume: bool, token: &str, shared: &Arc<Mutex<Shared>>, stop: &AtomicBool) -> Action {
    let Ok((mut ws, _)) = tungstenite::connect(s.url(resume)) else { return Action::Reconnect { resume } };
    read_timeout(&ws);
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = ws.close(None);
            return Action::Reconnect { resume: false };
        }
        let mut actions = s.on_tick(Instant::now());
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Ok(f) = serde_json::from_str::<Value>(t.as_str()) {
                    actions.extend(s.on_frame(&f, Instant::now(), resume));
                }
            }
            Ok(Message::Close(frame)) => return s.on_close(frame.map(|f| u16::from(f.code)).unwrap_or(1000)),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Action::Reconnect { resume: true },
        }
        for a in actions {
            match a {
                Action::Send(v) => {
                    if ws.send(Message::text(v.to_string())).is_err() {
                        return Action::Reconnect { resume: true };
                    }
                }
                Action::Ready { user } => {
                    let _ = c.log("info", "discord: connected");
                    set_status(shared, format!("Connected as {user}"));
                }
                Action::Interaction(d) => {
                    let Some(u) = parse_use(&d) else { continue };
                    let cfg = shared.lock().unwrap_or_else(|e| e.into_inner()).cfg.clone();
                    let reply = answer(&cfg, &u, &Caps(c.clone()));
                    // The command's name only: never what was typed or answered.
                    let _ = c.log("info", &format!("discord: /relay {}", u.sub));
                    let body = json!({"type": 4, "data": reply});
                    if let Err(e) = rest(token, "POST", &format!("/interactions/{}/{}/callback", u.id, u.token), &body) {
                        let _ = c.log("warn", &format!("discord: reply failed: {e}"));
                    }
                }
                other => {
                    let _ = ws.close(None);
                    return other;
                }
            }
        }
    }
}

fn main() {
    let bot: Arc<Mutex<Bot>> = Arc::default();
    let shared: Arc<Mutex<Shared>> = Arc::new(Mutex::new(Shared { status: "Not set up".into(), ..Default::default() }));
    sdk::serve(env!("CARGO_PKG_VERSION"), move |c, method, args| match method {
        "Relay.Settings" => {
            let m: Map<String, Value> = args.into_iter().next().and_then(|v| v.as_object().cloned()).unwrap_or_default();
            let cfg = Config::from_settings(&m);
            let token = c.secret_get("bot_token").ok().flatten().unwrap_or_default().trim().to_string();
            shared.lock().unwrap_or_else(|e| e.into_inner()).cfg = cfg.clone();
            let mut b = bot.lock().unwrap_or_else(|e| e.into_inner());
            let key = (cfg.app_id.clone(), token.clone());
            if b.key == key && b.stop.is_some() {
                return Ok(Value::Null);
            }
            if let Some(s) = b.stop.take() {
                s.store(true, Ordering::Relaxed);
            }
            b.key = key;
            if token.is_empty() || !relay_discord::is_snowflake(&cfg.app_id) {
                set_status(&shared, "Not set up: add the application ID and bot token");
                return Ok(Value::Null);
            }
            let stop = Arc::new(AtomicBool::new(false));
            b.stop = Some(stop.clone());
            set_status(&shared, "Connecting…");
            let (c, shared) = (c.clone(), shared.clone());
            std::thread::spawn(move || run(c, token, cfg.app_id, shared, stop));
            Ok(Value::Null)
        }
        "Relay.Event" => {
            let event = args.first().and_then(Value::as_str).unwrap_or("");
            let cfg = shared.lock().unwrap_or_else(|e| e.into_inner()).cfg.clone();
            let wanted = match event {
                "devto:published" => cfg.announce,
                "devto:milestone" => cfg.milestones,
                _ => false,
            };
            if !wanted || !relay_discord::is_snowflake(&cfg.announce_channel) {
                return Ok(Value::Null);
            }
            let Some(msg) = announcement(event, args.get(1).unwrap_or(&Value::Null)) else { return Ok(Value::Null) };
            let token = c.secret_get("bot_token").ok().flatten().unwrap_or_default();
            let c = c.clone();
            std::thread::spawn(move || match rest(token.trim(), "POST", &format!("/channels/{}/messages", cfg.announce_channel), &msg) {
                Ok(_) => {
                    let _ = c.log("info", "discord: announced an article");
                }
                Err(e) => {
                    let _ = c.log("warn", &format!("discord: announcing failed: {e}"));
                    let _ = c.notify("Discord", &format!("Couldn't announce the article: {e}."));
                }
            });
            Ok(Value::Null)
        }
        "DiscordService.Status" => Ok(json!(shared.lock().unwrap_or_else(|e| e.into_inner()).status.clone())),
        m if m.starts_with("Relay.") => Ok(Value::Null),
        _ => Err(format!("relay-discord doesn't serve {method}")),
    })
}
