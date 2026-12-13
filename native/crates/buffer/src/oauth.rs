//! Signing in to Buffer: the Authorization Code flow with PKCE, as
//! internal/buffer/oauth.go. Buffer redirects to Relay's hosted page, which
//! forwards to a loopback listener here using the port in `state`
//! (`<port>.<nonce>`); keep that format in step with
//! site/public/oauth/forward.js.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::client::{Client, Error, REDIRECT_URI, SCOPE};

const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const WAITING: u8 = 0;
const CANCELLED: u8 = 1;
const APP_CHANGED: u8 = 2;

pub const ERR_CANCELLED: &str = "Buffer sign-in cancelled";
pub const ERR_APP_CHANGED: &str =
    "the Buffer app changed while you were signing in. Connect again to sign in with the new one";

/// Base64url without padding.
pub fn b64url(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn random() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the OS random source");
    b64url(&b)
}

pub fn challenge_for(verifier: &str) -> String {
    b64url(&Sha256::digest(verifier.as_bytes()))
}

/// Equal without leaking where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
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
        .replace('"', "&quot;")
}

impl Client {
    /// Ends a sign-in waiting in the browser, because the Buffer app it
    /// started with is no longer the one to use.
    pub fn cancel_sign_in(&self) {
        if let Some(s) = self.stop_sign_in.lock().unwrap().as_ref() {
            s.store(APP_CHANGED, Ordering::SeqCst);
        }
    }

    /// Ends a waiting sign-in because the user gave up.
    pub fn abandon_sign_in(&self) {
        if let Some(s) = self.stop_sign_in.lock().unwrap().as_ref() {
            s.store(CANCELLED, Ordering::SeqCst);
        }
    }

    /// Signs in: opens Buffer's consent page and waits for the redirect.
    pub fn connect(&self, open_url: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
        let Ok(_guard) = self.sign_in.try_lock() else {
            return Err("a Buffer sign-in is already waiting in your browser".into());
        };
        let server = tiny_http::Server::http("127.0.0.1:0")
            .map_err(|e| format!("could not listen for the Buffer redirect: {e}"))?;
        let port = server
            .server_addr()
            .to_ip()
            .map(|a| a.port())
            .ok_or("could not listen for the Buffer redirect")?;
        let state = format!("{port}.{}", random());
        let verifier = random();
        (self.log)("info", &format!("sign-in started on port {port}"));

        let (client_id, secret) = self.app();
        let q = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", REDIRECT_URI)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge_for(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "consent")
            .finish();
        let stop = Arc::new(AtomicU8::new(WAITING));
        *self.stop_sign_in.lock().unwrap() = Some(stop.clone());
        let result = (|| {
            open_url(&format!("{}?{q}", self.auth_url))?;
            let deadline = Instant::now() + SIGN_IN_TIMEOUT;
            let code = loop {
                match stop.load(Ordering::SeqCst) {
                    CANCELLED => return Err(ERR_CANCELLED.to_string()),
                    APP_CHANGED => return Err(ERR_APP_CHANGED.to_string()),
                    _ => {}
                }
                if Instant::now() > deadline {
                    return Err("timed out waiting for Buffer sign-in".to_string());
                }
                let Ok(Some(req)) = server.recv_timeout(Duration::from_millis(200)) else {
                    continue;
                };
                let (path, query) = req.url().split_once('?').unwrap_or((req.url(), ""));
                let params: std::collections::HashMap<String, String> =
                    url::form_urlencoded::parse(query.as_bytes())
                        .into_owned()
                        .collect();
                let html =
                    tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8")
                        .unwrap();
                let get = |k: &str| params.get(k).cloned().unwrap_or_default();
                // Anything on this machine can reach the port: ignore a wrong
                // state and keep waiting for the real redirect.
                if path != "/oauth/callback"
                    || *req.method() != tiny_http::Method::Get
                    || !same(&get("state"), &state)
                {
                    (self.log)("warn", "ignored a redirect with the wrong state");
                    let body = page(
                        "Relay couldn't connect to Buffer",
                        "This sign-in link has expired. Start again from Relay.",
                    );
                    let _ = req.respond(
                        tiny_http::Response::from_string(body)
                            .with_status_code(400)
                            .with_header(html),
                    );
                    continue;
                }
                let outcome = if !get("error").is_empty() {
                    Err(Error::Refused(get("error"), get("error_description")).to_string())
                } else if get("code").is_empty() {
                    Err("Buffer sent no authorization code".to_string())
                } else {
                    Ok(get("code"))
                };
                let body = match &outcome {
                    Ok(_) => page(
                        "Relay is connected to Buffer",
                        "You can close this tab and return to Relay.",
                    ),
                    Err(e) => page(
                        "Relay couldn't connect to Buffer",
                        &format!(
                            "{}<br>You can close this tab and try again from Relay.",
                            escape(e)
                        ),
                    ),
                };
                let _ = req.respond(tiny_http::Response::from_string(body).with_header(html));
                break outcome?;
            };
            let tok = self
                .redeem(
                    &client_id,
                    &secret,
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", &code),
                        ("redirect_uri", REDIRECT_URI),
                        ("code_verifier", &verifier),
                    ],
                )
                .map_err(|e| {
                    (self.log)("warn", &format!("token exchange failed: {e}"));
                    e.to_string()
                })?;
            self.store_token(tok)
                .map_err(|e| format!("could not save the Buffer token to the keychain: {e}"))?;
            (self.log)(
                "info",
                &format!(
                    "signed in with {} app",
                    if client_id == crate::client::DEFAULT_CLIENT_ID {
                        "Relay's"
                    } else {
                        "a custom"
                    }
                ),
            );
            Ok(())
        })();
        *self.stop_sign_in.lock().unwrap() = None;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_the_rfc() {
        // RFC 7636 appendix B.
        assert_eq!(
            challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(b64url(b"f"), "Zg");
        assert_eq!(b64url(b"fo"), "Zm8");
        assert_eq!(b64url(b"foo"), "Zm9v");
        assert_eq!(random().len(), 43);
        assert!(same("a.b", "a.b") && !same("a.b", "a.c") && !same("a", "ab"));
    }
}
