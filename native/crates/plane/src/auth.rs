//! Signing in to Plane, as internal/plane/oauth.go: the app-installation
//! flow. Relay opens authorize-app, waits on the loopback redirect port for
//! the redirect carrying `app_installation_id`, then mints a bot token for
//! that installation with client_credentials. The redirect's code isn't
//! used: Plane refuses the authorization_code grant for this app.
//!
//! The token lives in Relay's keychain entry `plane-oauth`, shared with
//! relay-core and the Wails app. Minting a new token replaces the one the
//! other copy holds, so a refresh rereads the keychain first and uses a
//! newer token found there rather than minting one that would knock the
//! other copy out in turn (the 401 loop two copies once caused).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{self, PlaneConfig};
use crate::host::Host;
use crate::model::ZERO_TIME;

/// The keychain entry, shared through the `secret-rw:plane-oauth` grant.
pub const TOKEN_ENTRY: &str = "plane-oauth";
pub const CLIENT_SECRET_ENTRY: &str = "plane-client-secret";
pub const ERR_NOT_CONNECTED: &str = "plane: not connected";

const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Renew a token this long before it expires.
const SKEW: SignedDuration = SignedDuration::from_secs(60);

/// The bot token for Relay's Plane app installation, as Go stores it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Token {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// RFC 3339; Go's zero time means it doesn't expire.
    #[serde(default = "zero")]
    pub expiry: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub installation_id: String,
}

fn zero() -> String {
    ZERO_TIME.to_string()
}

impl Token {
    fn expires(&self) -> Option<Timestamp> {
        if self.expiry.is_empty() || self.expiry == ZERO_TIME {
            return None;
        }
        self.expiry.parse().ok()
    }

    /// Good for more than a minute, or never expires.
    pub fn fresh(&self, now: Timestamp) -> bool {
        self.expires().is_none_or(|e| e - SKEW > now)
    }
}

type Log = Box<dyn Fn(&str, &str) + Send + Sync>;

pub struct Auth {
    host: Arc<dyn Host>,
    agent: ureq::Agent,
    /// The token in memory, loaded from the keychain on first use.
    token: Mutex<Option<Token>>,
    sign_in: Mutex<()>,
    log: Mutex<Log>,
}

/// A token endpoint failure, worded as Go's tokenError.
fn token_error(status: u16, code: &str, desc: &str) -> String {
    if !desc.is_empty() {
        format!("token request failed: {desc} ({code})")
    } else {
        format!("token request failed: {status} {code}")
    }
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("the OS random source");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html><meta charset="utf-8"><title>Relay</title><body style="margin:0;height:100vh;display:grid;place-items:center;background:#09090b;color:#e4e4e7;font-family:system-ui,sans-serif"><div style="text-align:center"><h1 style="font-size:18px;font-weight:600;color:#fafafa">{title}</h1><p style="color:#a1a1aa;font-size:14px">{body}</p></div></body>"#
    )
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

fn basic(id: &str, secret: &str) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data = format!("{id}:{secret}").into_bytes();
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    format!("Basic {out}")
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into()
}

impl Auth {
    pub fn new(host: Arc<dyn Host>) -> Auth {
        Auth { host, agent: agent(), token: Mutex::new(None), sign_in: Mutex::new(()), log: Mutex::new(Box::new(|_, _| {})) }
    }

    pub fn set_log(&self, log: Log) {
        *self.log.lock().unwrap() = log;
    }

    fn log(&self, level: &str, message: &str) {
        (self.log.lock().unwrap())(level, message)
    }

    fn cfg(&self) -> PlaneConfig {
        config::plane(&*self.host)
    }

    fn stored(&self) -> Option<Token> {
        let raw = self.host.secret(TOKEN_ENTRY).ok().flatten()?;
        serde_json::from_str::<Token>(&raw).ok().filter(|t| !t.access_token.is_empty())
    }

    /// The token, from memory or the keychain.
    pub fn load(&self) -> Result<Token, String> {
        let mut held = self.token.lock().unwrap();
        if let Some(t) = held.as_ref() {
            return Ok(t.clone());
        }
        let t = self.stored().ok_or(ERR_NOT_CONNECTED)?;
        *held = Some(t.clone());
        Ok(t)
    }

    pub fn connected(&self) -> bool {
        self.load().is_ok()
    }

    pub fn workspace(&self) -> String {
        self.load().map(|t| t.workspace).unwrap_or_default()
    }

    /// Forgets the token held, so the next use reads the keychain again
    /// (another copy of Relay may have signed out or in).
    pub fn forget(&self) {
        *self.token.lock().unwrap() = None;
    }

    fn store(&self, t: &Token) -> Result<(), String> {
        let raw = serde_json::to_string(t).map_err(|e| e.to_string())?;
        *self.token.lock().unwrap() = Some(t.clone());
        self.host.set_secret(TOKEN_ENTRY, &raw)
    }

    pub fn clear(&self) -> Result<(), String> {
        *self.token.lock().unwrap() = None;
        self.host.set_secret(TOKEN_ENTRY, "")
    }

    /// A token that's good for now, minting a new one when it's about to
    /// expire.
    pub fn valid(&self) -> Result<Token, String> {
        let t = self.load()?;
        if t.fresh(Timestamp::now()) {
            return Ok(t);
        }
        self.refresh(&t)
    }

    /// Mints a fresh bot token for the stored installation, unless the
    /// keychain already holds a newer one than `t` (see the module note).
    pub fn refresh(&self, t: &Token) -> Result<Token, String> {
        if let Some(stored) = self.stored()
            && stored.access_token != t.access_token
            && stored.fresh(Timestamp::now())
        {
            *self.token.lock().unwrap() = Some(stored.clone());
            return Ok(stored);
        }
        if t.installation_id.is_empty() {
            return Err(ERR_NOT_CONNECTED.into());
        }
        let cfg = self.cfg();
        let mut next = self
            .bot_token(&cfg, &t.installation_id)
            .map_err(|e| format!("{ERR_NOT_CONNECTED}: refresh failed: {e}"))?;
        next.workspace = t.workspace.clone();
        self.store(&next)?;
        self.log("info", "minted a new bot token");
        Ok(next)
    }

    /// A client_credentials token for an app installation, sent the way
    /// Plane's docs and SDKs send it: client_id:secret as HTTP Basic, the
    /// grant in the form.
    fn bot_token(&self, cfg: &PlaneConfig, installation: &str) -> Result<Token, String> {
        let secret = self.host.secret(CLIENT_SECRET_ENTRY)?.unwrap_or_default();
        let mut form = vec![("grant_type", "client_credentials"), ("app_installation_id", installation)];
        if !cfg.scope.is_empty() {
            form.push(("scope", &cfg.scope));
        }
        let resp = self
            .agent
            .post(&format!("{}/auth/o/token/", cfg.base()))
            .header("Authorization", &basic(cfg.client_id.trim(), secret.trim()))
            .header("Accept", "application/json")
            .send_form(form)
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let body: Value = match resp.into_body().read_json() {
            Ok(v) => v,
            Err(_) => return Err(token_error(status, "", "")),
        };
        let s = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        if status >= 300 || s("access_token").is_empty() {
            return Err(token_error(status, &s("error"), &s("error_description")));
        }
        let expiry = match body.get("expires_in").and_then(Value::as_i64) {
            Some(n) if n > 0 => (Timestamp::now() + SignedDuration::from_secs(n)).to_string(),
            _ => zero(),
        };
        Ok(Token {
            access_token: s("access_token"),
            refresh_token: s("refresh_token"),
            expiry,
            workspace: String::new(),
            installation_id: installation.to_string(),
        })
    }

    /// The workspace slug of the installation the token sees.
    fn installation(&self, cfg: &PlaneConfig, access: &str, id: &str) -> Result<String, String> {
        let mut endpoint = format!("{}/auth/o/app-installation/", cfg.base());
        if !id.is_empty() {
            endpoint += &format!("?id={}", url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>());
        }
        let resp = self
            .agent
            .get(&endpoint)
            .header("Authorization", &format!("Bearer {access}"))
            .header("Accept", "application/json")
            .call()
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        if status.as_u16() >= 300 {
            return Err(format!("app-installation: {status}"));
        }
        let body: Value = resp.into_body().read_json().map_err(|e| e.to_string())?;
        let slug = |v: &Value| v["workspace_detail"]["slug"].as_str().unwrap_or("").to_string();
        // Documented as a list; a single object is accepted too.
        let found = match &body {
            Value::Array(a) => a.first().map(slug),
            o => Some(slug(o)),
        };
        found.filter(|s| !s.is_empty()).ok_or_else(|| "app-installation: no workspace in response".to_string())
    }

    /// Runs the app-installation flow and stores the token.
    pub fn authorize(&self, open_url: &dyn Fn(&str) -> Result<(), String>) -> Result<Token, String> {
        let Ok(_guard) = self.sign_in.try_lock() else {
            return Err("a Plane sign-in is already waiting in your browser".into());
        };
        let cfg = self.cfg();
        let secret = self.host.secret(CLIENT_SECRET_ENTRY)?.unwrap_or_default();
        if cfg.client_id.is_empty() || secret.is_empty() {
            return Err("set the Plane client ID and secret in Settings first".into());
        }
        let state = random_hex(16);
        // A sign-in that just ended frees the port a moment later (tiny_http
        // closes its listener on its own thread), so a retry waits briefly.
        let mut tries = 0;
        let server = loop {
            match tiny_http::Server::http(("127.0.0.1", cfg.redirect_port)) {
                Ok(s) => break s,
                Err(_) if tries < 40 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(format!("could not listen for the OAuth redirect on port {}: {e}", cfg.redirect_port)),
            }
        };
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        q.append_pair("client_id", &cfg.client_id)
            .append_pair("redirect_uri", &cfg.redirect_uri())
            .append_pair("response_type", "code");
        if !cfg.scope.is_empty() {
            q.append_pair("scope", &cfg.scope);
        }
        q.append_pair("state", &state);
        // Not secret, and the first thing to compare when Plane answers 400.
        self.log("info", &format!("opening consent page; redirect_uri={} scope={}", cfg.redirect_uri(), cfg.scope));
        open_url(&format!("{}/auth/o/authorize-app/?{}", cfg.base(), q.finish()))?;

        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        let installation = loop {
            if Instant::now() > deadline {
                return Err("timed out waiting for Plane authorization".into());
            }
            let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            let (path, query) = req.url().split_once('?').unwrap_or((req.url(), ""));
            if path != "/oauth/callback" {
                let _ = req.respond(tiny_http::Response::from_string("not found").with_status_code(404));
                continue;
            }
            let params: std::collections::HashMap<String, String> =
                url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
            let get = |k: &str| params.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
            // Any page or local program can reach this port: what isn't
            // Plane's answer to this sign-in doesn't end the wait.
            // Plane may not echo state on installs.
            let wrong = !get("state").is_empty() && get("state") != state;
            if wrong || (get("state").is_empty() && get("app_installation_id").is_empty()) {
                let _ = req.respond(tiny_http::Response::from_string("not this sign-in").with_status_code(400));
                continue;
            }
            let outcome = if !get("error").is_empty() {
                let mut msg = get("error");
                if !get("error_description").is_empty() {
                    msg += &format!(": {}", get("error_description"));
                }
                Err(format!("Plane refused the request ({msg})"))
            } else if get("app_installation_id").is_empty() {
                Err("no app_installation_id in redirect".to_string())
            } else {
                Ok(get("app_installation_id"))
            };
            let html = tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap();
            let body = match &outcome {
                Ok(_) => page("Relay is connected to Plane", "You can close this tab and return to Relay."),
                Err(e) => page(
                    "Relay couldn't connect to Plane",
                    &format!("{}<br>You can close this tab and try again from Relay.", escape(e)),
                ),
            };
            let _ = req.respond(tiny_http::Response::from_string(body).with_header(html));
            break outcome?;
        };
        drop(server);

        let mut tok = self.bot_token(&cfg, &installation)?;
        let slug = self
            .installation(&cfg, &tok.access_token, &installation)
            .map_err(|e| format!("got a bot token, but couldn't verify the installation: {e}"))?;
        tok.workspace = if cfg.workspace.is_empty() { slug } else { cfg.workspace.clone() };
        self.store(&tok).map_err(|e| format!("could not save token to the keychain: {e}"))?;
        self.log("info", "signed in");
        Ok(tok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_json_matches_go() {
        let t: Token = serde_json::from_str(
            r#"{"access_token":"a","refresh_token":"","expiry":"0001-01-01T00:00:00Z","workspace":"w","installation_id":"i"}"#,
        )
        .unwrap();
        assert!(t.fresh(Timestamp::now()));
        let now: Timestamp = "2026-12-17T12:00:00Z".parse().unwrap();
        let soon = Token { expiry: "2026-12-17T12:00:30+00:00".into(), ..t.clone() };
        assert!(!soon.fresh(now));
        let later = Token { expiry: "2026-12-17T13:00:00.123456789+01:00".into(), ..t.clone() };
        assert!(!later.fresh(now), "13:00+01:00 is 12:00Z");
        let later = Token { expiry: "2026-12-17T12:05:00Z".into(), ..t };
        assert!(later.fresh(now));
        let v: Value = serde_json::to_value(&later).unwrap();
        assert_eq!(v["installation_id"], "i");
    }

    #[test]
    fn basic_auth_matches_go() {
        // Go: req.SetBasicAuth("id", "s3cret")
        assert_eq!(basic("id", "s3cret"), "Basic aWQ6czNjcmV0");
        assert_eq!(basic("a", ""), "Basic YTo=");
        assert_eq!(random_hex(16).len(), 32);
        assert_eq!(escape("<b>\"x\"&'"), "&lt;b&gt;&#34;x&#34;&amp;&#39;");
    }
}
