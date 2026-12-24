//! Plane's REST v1, as internal/plane/client.go. Plane rate-limits per
//! token, so every request shares a small token bucket. Error bodies are cut
//! short: they can carry item content.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::auth::{Auth, Token};
use crate::config;
use crate::host::Host;

/// A token bucket: `size` at once, refilled one per `every`.
pub struct Bucket {
    state: Mutex<(f64, Instant)>,
    size: f64,
    every: Duration,
}

impl Bucket {
    pub fn new(size: u32, every: Duration) -> Bucket {
        Bucket { state: Mutex::new((size as f64, Instant::now())), size: size as f64, every }
    }

    pub fn wait(&self) {
        loop {
            let need = {
                let mut s = self.state.lock().unwrap();
                let now = Instant::now();
                s.0 = (s.0 + now.duration_since(s.1).as_secs_f64() / self.every.as_secs_f64()).min(self.size);
                s.1 = now;
                if s.0 >= 1.0 {
                    s.0 -= 1.0;
                    return;
                }
                self.every.mul_f64(1.0 - s.0)
            };
            std::thread::sleep(need);
        }
    }
}

pub struct Api {
    pub auth: Arc<Auth>,
    host: Arc<dyn Host>,
    agent: ureq::Agent,
    bucket: Bucket,
    /// How long to wait after a 429 without Retry-After; tests shorten it.
    pub retry_wait: Duration,
}

/// "plane: <status> <body>", as Go's APIError.
pub fn api_error(status: u16, body: &str) -> String {
    let cut: String = body.chars().take(200).collect();
    format!("plane: {status} {cut}")
}

/// An error as it may be logged or shown for a sync: the status without
/// Plane's response, which can name projects and quote their content.
pub fn public_error(e: &str) -> String {
    if e.starts_with("plane: bad reply") {
        return "plane: bad reply".into();
    }
    match e.strip_prefix("plane: ").and_then(|r| r.split(' ').next()).and_then(|s| s.parse::<u16>().ok()) {
        Some(status) => format!("plane: {status}"),
        None => e.to_string(),
    }
}

impl Api {
    pub fn new(auth: Arc<Auth>, host: Arc<dyn Host>) -> Api {
        Api { auth, host, agent: crate::auth::agent(), bucket: Bucket::new(40, Duration::from_secs(1)), retry_wait: Duration::from_secs(5) }
    }

    /// A workspace-relative path as a URL; paths starting "/api/" are
    /// taken as absolute API paths.
    fn resolve(&self, t: &Token, path: &str) -> String {
        let base = config::plane(&*self.host).base();
        if path.starts_with("/api/") {
            return format!("{base}{path}");
        }
        let ws: String = url::form_urlencoded::byte_serialize(t.workspace.as_bytes()).collect();
        format!("{base}/api/v1/workspaces/{}{path}", ws.replace('+', "%20"))
    }

    /// One request. A 401 re-mints the token once; a 429 waits for
    /// Retry-After, up to three times.
    pub fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let mut t = self.auth.valid()?;
        let mut attempt = 0;
        loop {
            self.bucket.wait();
            let url = self.resolve(&t, path);
            let auth = format!("Bearer {}", t.access_token);
            let payload = body.map(Value::to_string).unwrap_or_default();
            let with_body = |b: ureq::RequestBuilder<ureq::typestate::WithBody>| {
                b.header("Authorization", &auth).header("Accept", "application/json").header("Content-Type", "application/json").send(&payload)
            };
            let resp = match method {
                "GET" => self.agent.get(&url).header("Authorization", &auth).header("Accept", "application/json").call(),
                "DELETE" => self.agent.delete(&url).header("Authorization", &auth).header("Accept", "application/json").call(),
                "POST" => with_body(self.agent.post(&url)),
                "PATCH" => with_body(self.agent.patch(&url)),
                "PUT" => with_body(self.agent.put(&url)),
                m => return Err(format!("plane: no method {m}")),
            }
            .map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let retry = resp.headers().get("Retry-After").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
            let data = resp.into_body().with_config().limit(16 << 20).read_to_string().unwrap_or_default();
            match status {
                401 if attempt == 0 => {
                    t = self.auth.refresh(&t)?;
                }
                429 if attempt < 3 => {
                    std::thread::sleep(retry.map(Duration::from_secs).unwrap_or(self.retry_wait));
                }
                s if s >= 300 => return Err(api_error(s, &data)),
                _ => {
                    if data.trim().is_empty() {
                        return Ok(Value::Null);
                    }
                    return serde_json::from_str(&data).map_err(|e| format!("plane: bad reply: {e}"));
                }
            }
            attempt += 1;
        }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        serde_json::from_value(self.send("GET", path, None)?).map_err(|e| format!("plane: bad reply: {e}"))
    }

    /// Follows Plane's cursor pagination; a bare array is taken whole.
    pub fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, String> {
        let mut all = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut q = url::form_urlencoded::Serializer::new(String::new());
            if !cursor.is_empty() {
                q.append_pair("cursor", &cursor);
            }
            q.append_pair("per_page", "100");
            let v = self.send("GET", &format!("{path}?{}", q.finish()), None)?;
            if v.is_array() {
                let arr: Vec<T> = serde_json::from_value(v).map_err(|e| format!("plane: bad reply: {e}"))?;
                all.extend(arr);
                return Ok(all);
            }
            let results = v.get("results").cloned().unwrap_or(Value::Array(vec![]));
            let page: Vec<T> = serde_json::from_value(results).map_err(|e| format!("plane: bad reply: {e}"))?;
            all.extend(page);
            let next = v.get("next_cursor").and_then(Value::as_str).unwrap_or("");
            if !v.get("next_page_results").and_then(Value::as_bool).unwrap_or(false) || next.is_empty() {
                return Ok(all);
            }
            cursor = next.to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_short() {
        let long = "x".repeat(500);
        assert_eq!(api_error(404, &long).len(), "plane: 404 ".len() + 200);
    }

    #[test]
    fn bucket_lets_a_burst_through_then_waits() {
        let b = Bucket::new(2, Duration::from_millis(50));
        let start = Instant::now();
        b.wait();
        b.wait();
        assert!(start.elapsed() < Duration::from_millis(30));
        b.wait();
        assert!(start.elapsed() >= Duration::from_millis(40));
    }
}
