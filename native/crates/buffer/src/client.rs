//! Buffer's OAuth tokens and GraphQL endpoint, as internal/buffer/buffer.go.
//!
//! The sign-in lives in Relay's keychain entry (`buffer-oauth`, or
//! `buffer-oauth-dev` for dev builds), shared with relay-core and the Wails
//! app. A refresh token works once and reusing one makes Buffer revoke the
//! grant, so before refreshing the client rereads the keychain: another
//! process may have rotated it already. After a 429 nothing is asked of
//! Buffer until Retry-After passes. Post text is the user's writing: logs
//! carry IDs and counts only.

use std::sync::Mutex;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Relay's public OAuth client. Not a secret: desktop apps sign in with
/// PKCE alone.
pub const DEFAULT_CLIENT_ID: &str = "xsMEmIPh3en3hTnQKBj2IhKHoNjY8Icks76JeA_1DgQ";
/// Buffer sends the browser here; the page forwards to the loopback
/// listener (site/public/oauth/forward.js).
pub const REDIRECT_URI: &str = "https://relay.shadowcrawler.dev/oauth/callback";
pub const SCOPE: &str = "posts:read posts:write ideas:read ideas:write account:read offline_access";

/// Renew a token this long before Buffer would reject it.
const REFRESH_SKEW: SignedDuration = SignedDuration::from_secs(60);
const DEFAULT_RETRY_AFTER: SignedDuration = SignedDuration::from_secs(60);
/// Token endpoint errors (on a 400 or 401) that mean signing in again.
const GRANT_OVER: [&str; 3] = ["invalid_grant", "invalid_client", "unauthorized_client"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub access_token: String,
    pub refresh_token: String,
    pub expiry: Timestamp,
    /// The app the token was issued to; a refresh must use the same one.
    /// Empty means Relay's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
}

impl Token {
    fn fresh(&self, now: Timestamp) -> bool {
        now < self.expiry - REFRESH_SKEW
    }

    fn app(&self) -> &str {
        if self.client_id.is_empty() {
            DEFAULT_CLIENT_ID
        } else {
            &self.client_id
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Signed out, or Buffer revoked the grant.
    NotConnected,
    /// Buffer asked Relay to wait until then.
    RateLimited(Timestamp),
    /// A personal API key Buffer refused.
    BadKey,
    /// Buffer refused the grant or the sign-in (code, description).
    Refused(String, String),
    /// A GraphQL reply with errors, and whatever data came with them.
    Query {
        messages: Vec<String>,
        data: Value,
    },
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotConnected => write!(f, "buffer: not connected"),
            Error::RateLimited(until) => {
                let secs = (until.as_second() - Timestamp::now().as_second()).max(1);
                write!(
                    f,
                    "Buffer's rate limit was reached; try again in {secs} seconds"
                )
            }
            Error::BadKey => write!(f, "Buffer refused the API key"),
            Error::Refused(code, desc) if desc.is_empty() => {
                write!(f, "Buffer refused the request ({code})")
            }
            Error::Refused(code, desc) => write!(f, "Buffer refused the request ({code}: {desc})"),
            Error::Query { messages, .. } => {
                write!(f, "Buffer: {}", messages.first().map_or("", String::as_str))
            }
            Error::Other(s) => f.write_str(s),
        }
    }
}

impl From<Error> for String {
    fn from(e: Error) -> String {
        e.to_string()
    }
}

impl Error {
    /// Every error is about something missing, and Buffer still sent data.
    pub fn only_not_found(&self) -> bool {
        match self {
            Error::Query { messages, data } => {
                !data.is_null()
                    && messages
                        .iter()
                        .all(|m| m.to_lowercase().contains("not found"))
            }
            _ => false,
        }
    }
}

/// Where the sign-in is kept: Relay's keychain entry, through the plugin's grant.
pub trait TokenStore: Send + Sync {
    fn get(&self) -> Option<String>;
    fn set(&self, raw: &str) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
}

/// A store in memory, for tests.
#[derive(Default)]
pub struct MemoryStore(pub Mutex<Option<String>>);

impl TokenStore for MemoryStore {
    fn get(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
    fn set(&self, raw: &str) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(raw.to_string());
        Ok(())
    }
    fn delete(&self) -> Result<(), String> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

type Log = Box<dyn Fn(&str, &str) + Send + Sync>;

pub struct Client {
    pub auth_url: String,
    pub token_url: String,
    pub api_url: String,
    agent: ureq::Agent,
    store: Box<dyn TokenStore>,
    /// The token in memory. Held across a refresh: a refresh token works once.
    token: Mutex<Option<Token>>,
    limited_until: Mutex<Option<Timestamp>>,
    /// The user's own Buffer app (id, secret), or empty for Relay's.
    pub credentials: Box<dyn Fn() -> (String, String) + Send + Sync>,
    /// Runs when Buffer ends the sign-in (not when the user disconnects).
    pub on_sign_out: Box<dyn Fn() + Send + Sync>,
    pub log: Log,
    pub(crate) sign_in: Mutex<()>,
    pub(crate) stop_sign_in: Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicU8>>>,
}

pub fn retry_after(header: Option<&str>, now: Timestamp) -> Timestamp {
    let v = header.unwrap_or("").trim();
    if let Ok(n) = v.parse::<i64>()
        && n >= 0
    {
        return now + SignedDuration::from_secs(n);
    }
    if let Ok(z) = jiff::fmt::rfc2822::parse(v)
        && z.timestamp() > now
    {
        return z.timestamp();
    }
    now + DEFAULT_RETRY_AFTER
}

impl Client {
    pub fn new(store: Box<dyn TokenStore>) -> Client {
        Client::with_urls(
            store,
            "https://auth.buffer.com/auth",
            "https://auth.buffer.com/token",
            "https://api.buffer.com",
        )
    }

    pub fn with_urls(store: Box<dyn TokenStore>, auth: &str, token: &str, api: &str) -> Client {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        Client {
            auth_url: auth.into(),
            token_url: token.into(),
            api_url: api.into(),
            agent,
            store,
            token: Mutex::new(None),
            limited_until: Mutex::new(None),
            credentials: Box::new(|| (String::new(), String::new())),
            on_sign_out: Box::new(|| {}),
            log: Box::new(|_, _| {}),
            sign_in: Mutex::new(()),
            stop_sign_in: Mutex::new(None),
        }
    }

    /// The app new sign-ins use: the user's own, or Relay's.
    pub fn app(&self) -> (String, String) {
        let (id, secret) = (self.credentials)();
        if id.trim().is_empty() {
            (DEFAULT_CLIENT_ID.into(), String::new())
        } else {
            (id.trim().into(), secret.trim().into())
        }
    }

    /// The app a token belongs to, with its secret when it's the current one.
    fn app_for(&self, t: &Token) -> (String, String) {
        let (cur, secret) = self.app();
        if cur == t.app() {
            (cur, secret)
        } else {
            (t.app().to_string(), String::new())
        }
    }

    /// When Buffer will take requests again, if it's making Relay wait.
    pub fn rate_limit(&self) -> Option<Timestamp> {
        (*self.limited_until.lock().unwrap()).filter(|u| *u > Timestamp::now())
    }

    pub fn reset_rate_limit(&self) {
        *self.limited_until.lock().unwrap() = None;
    }

    /// Starts the wait a 429 asked for and returns when it ends.
    fn limit(&self, retry: Option<&str>) -> Timestamp {
        let until = retry_after(retry, Timestamp::now());
        let mut l = self.limited_until.lock().unwrap();
        if l.is_none_or(|cur| until > cur) {
            *l = Some(until);
        }
        (self.log)(
            "warn",
            &format!(
                "rate limited for {}s",
                until.as_second() - Timestamp::now().as_second()
            ),
        );
        until
    }

    /// Whether a sign-in is stored. No network calls.
    pub fn connected(&self) -> bool {
        let mut t = self.token.lock().unwrap();
        self.load(&mut t).is_some()
    }

    /// The app the stored sign-in belongs to, "" when signed out.
    pub fn client_id(&self) -> String {
        let mut t = self.token.lock().unwrap();
        self.load(&mut t)
            .map(|t| t.app().to_string())
            .unwrap_or_default()
    }

    /// Forgets the sign-in (the user disconnected).
    pub fn disconnect(&self) -> Result<(), String> {
        let mut t = self.token.lock().unwrap();
        *t = None;
        self.store.delete()
    }

    fn load(&self, slot: &mut Option<Token>) -> Option<Token> {
        if slot.is_none() {
            *slot = self.reload();
        }
        slot.clone()
    }

    /// The sign-in as the keychain has it now.
    fn reload(&self) -> Option<Token> {
        serde_json::from_str(&self.store.get()?).ok()
    }

    pub(crate) fn save(&self, slot: &mut Option<Token>, t: Token) -> Result<(), String> {
        let raw = serde_json::to_string(&t).map_err(|e| e.to_string())?;
        *slot = Some(t);
        self.store.set(&raw)
    }

    pub(crate) fn store_token(&self, t: Token) -> Result<(), String> {
        let mut slot = self.token.lock().unwrap();
        self.save(&mut slot, t)
    }

    fn signed_out(&self) {
        (self.on_sign_out)();
    }

    /// A usable token, refreshed when needed. The rotated token is saved
    /// before anything uses it.
    fn valid(&self) -> Result<Token, Error> {
        let mut slot = self.token.lock().unwrap();
        let now = Timestamp::now();
        let mut t = self.load(&mut slot).ok_or(Error::NotConnected)?;
        if t.fresh(now) {
            return Ok(t);
        }
        // Another process may have refreshed already; ours is then spent.
        match self.reload() {
            Some(s) if s.refresh_token != t.refresh_token => {
                *slot = Some(s.clone());
                t = s;
                if t.fresh(now) {
                    return Ok(t);
                }
            }
            Some(_) => {}
            None => {
                *slot = None;
                return Err(Error::NotConnected);
            }
        }
        // A 429 may have arrived while this call waited for the token.
        if let Some(until) = self.rate_limit() {
            return Err(Error::RateLimited(until));
        }
        let (id, secret) = self.app_for(&t);
        match self.redeem(
            &id,
            &secret,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &t.refresh_token),
            ],
        ) {
            Err(Error::Refused(..)) => {
                if let Some(s) = self.reload().filter(|s| s.refresh_token != t.refresh_token) {
                    (self.log)(
                        "info",
                        "refresh refused, using the token another instance saved",
                    );
                    *slot = Some(s.clone());
                    return Ok(s);
                }
                (self.log)("warn", "refresh refused, signing out");
                *slot = None;
                let _ = self.store.delete();
                drop(slot);
                self.signed_out();
                Err(Error::NotConnected)
            }
            Err(e) => {
                (self.log)("warn", &format!("refresh failed: {e}"));
                Err(e)
            }
            Ok(mut next) => {
                if next.refresh_token.is_empty() {
                    next.refresh_token = t.refresh_token.clone();
                }
                if let Err(e) = self.save(&mut slot, next.clone()) {
                    // The old refresh token is spent: keep this one in memory.
                    (self.log)("error", &format!("could not save the refreshed token: {e}"));
                }
                Ok(next)
            }
        }
    }

    /// Exchanges a code or refresh token at the token endpoint. Only
    /// `Refused` means the grant is over; anything else may pass.
    pub(crate) fn redeem(
        &self,
        client_id: &str,
        secret: &str,
        form: &[(&str, &str)],
    ) -> Result<Token, Error> {
        let mut f: Vec<(&str, &str)> = form.to_vec();
        f.push(("client_id", client_id));
        if !secret.is_empty() {
            f.push(("client_secret", secret));
        }
        let mut resp = self
            .agent
            .post(&self.token_url)
            .send_form(f)
            .map_err(|e| Error::Other(format!("could not reach Buffer: {e}")))?;
        let status = resp.status().as_u16();
        if status == 429 {
            let header = resp.headers().get("Retry-After");
            let until = self.limit(header.and_then(|v| v.to_str().ok()));
            return Err(Error::RateLimited(until));
        }
        let body = resp
            .body_mut()
            .with_config()
            .limit(1 << 20)
            .read_to_string()
            .map_err(|e| Error::Other(e.to_string()))?;
        let v: Value = serde_json::from_str(&body)
            .map_err(|_| Error::Other(format!("unexpected reply from Buffer (HTTP {status})")))?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let code = s("error");
        if matches!(status, 400 | 401) && GRANT_OVER.contains(&code.as_str()) {
            return Err(Error::Refused(code, s("error_description")));
        }
        if !code.is_empty() {
            let desc = s("error_description");
            let sep = if desc.is_empty() { "" } else { ": " };
            return Err(Error::Other(format!(
                "Buffer couldn't issue a token (HTTP {status}: {code}{sep}{desc})"
            )));
        }
        if status != 200 || s("access_token").is_empty() {
            return Err(Error::Other(format!(
                "unexpected reply from Buffer (HTTP {status})"
            )));
        }
        let expires = v.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
        Ok(Token {
            access_token: s("access_token"),
            refresh_token: s("refresh_token"),
            expiry: Timestamp::now() + SignedDuration::from_secs(expires),
            client_id: client_id.to_string(),
        })
    }

    /// Runs a GraphQL query with variables (user text never goes into the
    /// query itself) and returns its data.
    pub fn query(&self, query: &str, vars: Value) -> Result<Value, Error> {
        if let Some(until) = self.rate_limit() {
            return Err(Error::RateLimited(until));
        }
        let mut tried = false;
        loop {
            let t = self.valid()?;
            match self.send(&t.access_token, false, query, &vars) {
                Err(Retry::Replaced) if !tried => tried = true,
                Err(Retry::Replaced) => return Err(Error::NotConnected),
                Err(Retry::Fail(e)) => return Err(e),
                Ok(v) => return Ok(v),
            }
        }
    }

    /// Runs a query with a personal API key instead of the sign-in. A 401
    /// means the key is wrong, never that the user signed out.
    pub fn query_with_key(&self, key: &str, query: &str, vars: Value) -> Result<Value, Error> {
        if let Some(until) = self.rate_limit() {
            return Err(Error::RateLimited(until));
        }
        self.send(key, true, query, &vars).map_err(|r| match r {
            Retry::Fail(e) => e,
            Retry::Replaced => Error::BadKey,
        })
    }

    fn send(
        &self,
        bearer: &str,
        personal: bool,
        query: &str,
        vars: &Value,
    ) -> Result<Value, Retry> {
        let mut body = json!({ "query": query });
        if !vars.is_null() {
            body["variables"] = vars.clone();
        }
        let mut resp = self
            .agent
            .post(&self.api_url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .send_json(&body)
            .map_err(|e| Retry::Fail(Error::Other(format!("could not reach Buffer: {e}"))))?;
        match resp.status().as_u16() {
            401 if personal => return Err(Retry::Fail(Error::BadKey)),
            401 => {
                // A token another process already rotated away: retry with theirs.
                let theirs = {
                    let mut slot = self.token.lock().unwrap();
                    let s = self.reload();
                    let replaced = s.as_ref().is_some_and(|s| s.access_token != bearer);
                    if replaced {
                        *slot = s;
                    }
                    replaced
                };
                if theirs {
                    return Err(Retry::Replaced);
                }
                (self.log)("warn", "access revoked, signing out");
                let _ = self.disconnect();
                self.signed_out();
                return Err(Retry::Fail(Error::NotConnected));
            }
            429 => {
                let header = resp.headers().get("Retry-After");
                let until = self.limit(header.and_then(|v| v.to_str().ok()));
                return Err(Retry::Fail(Error::RateLimited(until)));
            }
            _ => {}
        }
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(8 << 20)
            .read_to_string()
            .map_err(|e| Retry::Fail(Error::Other(e.to_string())))?;
        let v: Value = serde_json::from_str(&text).map_err(|_| {
            Retry::Fail(Error::Other(format!(
                "unexpected reply from Buffer (HTTP {status})"
            )))
        })?;
        if let Some(errs) = v
            .get("errors")
            .and_then(Value::as_array)
            .filter(|e| !e.is_empty())
        {
            let messages: Vec<String> = errs
                .iter()
                .map(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            (self.log)("warn", &format!("query failed: {}", messages[0]));
            return Err(Retry::Fail(Error::Query {
                messages,
                data: v.get("data").cloned().unwrap_or(Value::Null),
            }));
        }
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }
}

enum Retry {
    Replaced,
    Fail(Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_reads_seconds_and_dates() {
        let now: Timestamp = "2026-12-13T12:00:00Z".parse().unwrap();
        assert_eq!(
            retry_after(Some("30"), now),
            "2026-12-13T12:00:30Z".parse().unwrap()
        );
        assert_eq!(
            retry_after(Some("Sun, 13 Dec 2026 12:05:00 GMT"), now),
            "2026-12-13T12:05:00Z".parse().unwrap()
        );
        assert_eq!(
            retry_after(None, now),
            "2026-12-13T12:01:00Z".parse().unwrap()
        );
        assert_eq!(
            retry_after(Some("soon"), now),
            "2026-12-13T12:01:00Z".parse().unwrap()
        );
    }

    #[test]
    fn tokens_read_what_go_writes() {
        let go = r#"{"access_token":"a","refresh_token":"r","expiry":"2026-12-13T12:00:00.123456789+05:45"}"#;
        let t: Token = serde_json::from_str(go).unwrap();
        assert_eq!(t.app(), DEFAULT_CLIENT_ID);
        assert_eq!(t.expiry, "2026-12-13T06:15:00.123456789Z".parse().unwrap());
        let back = serde_json::to_value(&t).unwrap();
        assert!(back.get("client_id").is_none());
    }

    #[test]
    fn not_found_errors() {
        let e = Error::Query {
            messages: vec!["Post not found".into()],
            data: json!({"a": 1}),
        };
        assert!(e.only_not_found());
        assert!(
            !Error::Query {
                messages: vec!["Post not found".into()],
                data: Value::Null
            }
            .only_not_found()
        );
        assert!(
            !Error::Query {
                messages: vec!["boom".into()],
                data: json!({})
            }
            .only_not_found()
        );
    }
}
