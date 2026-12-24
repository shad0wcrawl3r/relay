//! relay-webhook: posts what happens in Relay to URLs the user picks, with
//! the event's fields filled into a template (minijinja: `{{ title }}`,
//! `{{ tags | join(", ") }}`, `{% if url %}…{% endif %}`, `| tojson`).
//!
//! Events: `devto:published`, `devto:draft` (the article's public fields,
//! never its body), `devto:milestone` (an article passed 100, 500, 1,000…
//! views: id, title, url, views, milestone) and `buffer:failed` (IDs, channel, error). Hook URLs
//! and headers are secrets (they often carry a token): never log them, or
//! a rendered body.

use std::time::Duration;

use minijinja::{Environment, UndefinedBehavior, Value as Tpl};
use serde_json::{Map, Value, json};

pub const SLOTS: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(10);
const TRIES: u32 = 3;
/// The longest Retry-After honoured; longer waits give up.
const MAX_WAIT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Published,
    Draft,
    Milestone,
    BufferFailed,
}

impl Trigger {
    pub const ALL: [Trigger; 4] = [Trigger::Published, Trigger::Draft, Trigger::Milestone, Trigger::BufferFailed];

    pub fn from_choice(s: &str) -> Option<Trigger> {
        match s {
            "Article published" => Some(Trigger::Published),
            "Draft sent to Dev.to" => Some(Trigger::Draft),
            "Article passed a views milestone" => Some(Trigger::Milestone),
            "Buffer post failed" => Some(Trigger::BufferFailed),
            _ => None,
        }
    }

    pub fn event(self) -> &'static str {
        match self {
            Trigger::Published => "devto:published",
            Trigger::Draft => "devto:draft",
            Trigger::Milestone => "devto:milestone",
            Trigger::BufferFailed => "buffer:failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Discord,
    Slack,
    Json,
    Text,
    Form,
}

impl Format {
    pub fn from_choice(s: &str) -> Format {
        match s {
            "Discord" => Format::Discord,
            "Slack" => Format::Slack,
            "Text" => Format::Text,
            "Form" => Format::Form,
            _ => Format::Json,
        }
    }
}

/// One configured hook (slot 1..=SLOTS).
#[derive(Debug, Clone, PartialEq)]
pub struct Hook {
    pub slot: usize,
    pub on: Trigger,
    pub url: String,
    pub format: Format,
    pub template: String,
    /// "Name: value", or empty.
    pub header: String,
}

/// The hooks that are on, from the settings form and the secrets.
pub fn hooks(settings: &Map<String, Value>, secret: impl Fn(&str) -> String) -> Vec<Hook> {
    let get = |k: String| settings.get(&k).and_then(Value::as_str).unwrap_or("").to_string();
    (1..=SLOTS)
        .filter_map(|n| {
            let on = Trigger::from_choice(&get(format!("hook{n}_on")))?;
            let url = secret(&format!("hook{n}_url")).trim().to_string();
            (!url.is_empty()).then(|| Hook {
                slot: n,
                on,
                url,
                format: Format::from_choice(&get(format!("hook{n}_format"))),
                template: get(format!("hook{n}_template")),
                header: secret(&format!("hook{n}_header")).trim().to_string(),
            })
        })
        .collect()
}

/// https anywhere; http only to this computer or the local network, so a
/// token never crosses the internet in the clear.
pub fn check_url(raw: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(raw).map_err(|_| "isn't a URL".to_string())?;
    match u.scheme() {
        "https" => Ok(u),
        "http" if local(&u) => Ok(u),
        "http" => Err("needs https (http only works for this computer or your local network)".into()),
        _ => Err("needs an https link".into()),
    }
}

fn local(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00 || (ip.segments()[0] & 0xffc0) == 0xfe80,
        Some(url::Host::Domain(d)) => {
            let d = d.to_ascii_lowercase();
            d == "localhost" || [".localhost", ".local", ".lan", ".home.arpa", ".internal"].iter().any(|s| d.ends_with(s))
        }
        None => false,
    }
}

/// The events a hook sends for one event from Relay. Buffer's plugin reports
/// failures as `{"all": [...], "new": [...]}`: each new one is sent on its
/// own, with only the fields templates document. Ones an earlier launch
/// already reported (`firstReport` false) aren't sent again.
pub fn payloads(t: Trigger, data: Value) -> Vec<Value> {
    if t != Trigger::BufferFailed {
        return vec![data];
    }
    data["new"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["firstReport"] != false)
        .map(|p| {
            let service = p["channelService"].as_str().unwrap_or("");
            json!({"id": p["id"], "channel": channel_name(service), "service": service, "error": p["error"]})
        })
        .collect()
}

fn channel_name(service: &str) -> String {
    match service {
        "linkedin" => "LinkedIn".into(),
        "youtube" => "YouTube".into(),
        "tiktok" => "TikTok".into(),
        "googlebusiness" => "Google Business".into(),
        "" => "Buffer".into(),
        s => s[..1].to_uppercase() + &s[1..],
    }
}

/// What a template sees: the event's fields, plus `event` and `now`.
pub fn context(event: &str, data: &Value) -> Value {
    let mut c = match data {
        Value::Object(m) => m.clone(),
        other => Map::from_iter([("data".to_string(), other.clone())]),
    };
    c.insert("event".into(), json!(event));
    c.insert("now".into(), json!(now_rfc3339()));
    Value::Object(c)
}

fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // Days since the epoch to a civil date (Howard Hinnant's algorithm).
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Renders `template` with `ctx`. Unknown fields render empty; templates
/// can't read files or include other templates.
pub fn render(template: &str, ctx: &Value) -> Result<String, String> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Chainable);
    env.set_fuel(Some(50_000));
    let out = env.render_str(template, Tpl::from(minijinja::value::Serde(ctx))).map_err(|e| format!("the template has a problem: {}", e.detail().unwrap_or("it can't be read")))?;
    if out.len() > MAX_BODY {
        return Err("the template's output is too long".into());
    }
    Ok(out)
}

/// The text a preset uses when there's no template.
fn default_text(ctx: &Value) -> String {
    let s = |k: &str| ctx[k].as_str().unwrap_or("").to_string();
    match s("event").as_str() {
        "devto:published" => format!("Published: {} {}", s("title"), s("url")).trim().to_string(),
        "devto:draft" => format!("Draft sent to Dev.to: {}", s("title")),
        "devto:milestone" => format!("{} passed {} views {}", s("title"), ctx["milestone"].as_i64().unwrap_or(0), s("url")).trim().to_string(),
        "buffer:failed" => format!("A Buffer post failed on {}: {}", s("channel"), s("error")),
        e => format!("Relay: {e}"),
    }
}

/// The request body and its content type.
pub fn body(hook: &Hook, event: &str, data: &Value) -> Result<(String, &'static str), String> {
    let ctx = context(event, data);
    let text = if hook.template.trim().is_empty() { None } else { Some(render(&hook.template, &ctx)?) };
    Ok(match hook.format {
        Format::Discord => (json!({"content": text.unwrap_or_else(|| default_text(&ctx)), "allowed_mentions": {"parse": []}}).to_string(), "application/json"),
        Format::Slack => (json!({"text": text.unwrap_or_else(|| default_text(&ctx))}).to_string(), "application/json"),
        Format::Text => (text.unwrap_or_else(|| default_text(&ctx)), "text/plain; charset=utf-8"),
        Format::Json => match text {
            Some(t) => {
                serde_json::from_str::<Value>(&t).map_err(|_| "the template's output isn't valid JSON (use | tojson for fields)".to_string())?;
                (t, "application/json")
            }
            None => (json!({"event": event, "data": data}).to_string(), "application/json"),
        },
        Format::Form => {
            let pairs: Vec<(String, String)> = match text {
                Some(t) => vec![("text".into(), t)],
                None => ctx.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect(),
            };
            let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
            (form, "application/x-www-form-urlencoded")
        }
    })
}

/// What a delivery came to, for the log and the notice: never the URL or
/// the body.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Sent(u16),
    Failed(String),
}

/// Posts the body, trying again after a network error, a 5xx or a 429
/// (honouring Retry-After up to MAX_WAIT).
pub fn deliver(hook: &Hook, body: &str, content_type: &str, sleep: &dyn Fn(Duration)) -> Outcome {
    let url = match check_url(&hook.url) {
        Ok(u) => u,
        Err(e) => return Outcome::Failed(format!("the URL {e}")),
    };
    let header = match hook.header.split_once(':') {
        Some((n, v)) if !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => Some((n.trim().to_string(), v.trim().to_string())),
        Some(_) => return Outcome::Failed("the extra header should look like Name: value".into()),
        None if hook.header.is_empty() => None,
        None => return Outcome::Failed("the extra header should look like Name: value".into()),
    };
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).http_status_as_error(false).max_redirects(0).build().into();
    let mut last = String::new();
    for attempt in 0..TRIES {
        let mut req = agent.post(url.as_str()).header("Content-Type", content_type).header("User-Agent", "Relay-Webhook/0.1");
        if let Some((n, v)) = &header {
            req = req.header(n.as_str(), v.as_str());
        }
        let wait = match req.send(body) {
            Ok(r) if r.status().is_success() => return Outcome::Sent(r.status().as_u16()),
            Ok(r) if r.status().as_u16() == 429 || r.status().is_server_error() => {
                last = format!("HTTP {}", r.status().as_u16());
                let after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_secs);
                match after {
                    Some(d) if d > MAX_WAIT => return Outcome::Failed(format!("{last}; the service asked to wait {}s", d.as_secs())),
                    Some(d) => d,
                    None => Duration::from_secs(1 << (2 * attempt)),
                }
            }
            Ok(r) => return Outcome::Failed(format!("HTTP {}", r.status().as_u16())),
            Err(e) => {
                last = match e {
                    ureq::Error::Timeout(_) => "it timed out".into(),
                    ureq::Error::HostNotFound => "the host wasn't found".into(),
                    ureq::Error::ConnectionFailed => "it couldn't connect".into(),
                    _ => "the connection failed".into(),
                };
                Duration::from_secs(1 << (2 * attempt))
            }
        };
        if attempt + 1 < TRIES {
            sleep(wait);
        }
    }
    Outcome::Failed(last)
}

/// A sample event for Test: a published article.
/// A sample event of each kind, for previews.
pub fn sample_for(t: Trigger) -> Value {
    match t {
        Trigger::Published => sample(),
        Trigger::Draft => json!({"id": 0, "title": "Relay webhook test", "description": "A draft.", "tags": ["relay"], "series": "", "canonicalUrl": "", "url": ""}),
        Trigger::Milestone => json!({"id": 0, "title": "Relay webhook test", "url": "https://dev.to/", "views": 1042, "milestone": 1000}),
        Trigger::BufferFailed => json!({"id": "abc123", "channel": "LinkedIn", "service": "linkedin", "error": "The token expired."}),
    }
}

/// What each event's template can use.
const FIELDS: &str = "Every event: {{ event }}, {{ now }}
Article published / draft sent: {{ title }}, {{ description }}, {{ tags | join(\", \") }}, {{ series }}, {{ url }}, {{ canonicalUrl }}, {{ id }}
Views milestone: {{ title }}, {{ url }}, {{ views }}, {{ milestone }}
Buffer post failed: {{ channel }}, {{ service }}, {{ error }}, {{ id }}
Filters: | upper, | lower, | truncate(80), | tojson, | urlencode, {% if url %}…{% endif %}";

/// Webhook's own Settings tab (relay_plugin::page): one card per hook with
/// its fields, its state and a preview of what it would send.
pub fn page(settings: &Map<String, Value>, secret_set: impl Fn(&str) -> bool) -> Value {
    let get = |k: String| settings.get(&k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut blocks = vec![json!({"type": "text", "text": "Send what happens in Relay to Discord, Slack, a chat bot or any URL. Each webhook sends on one event, shaped by a template. Article bodies are never sent, and links stay in your keychain."})];
    for n in 1..=SLOTS {
        let on = Trigger::from_choice(&get(format!("hook{n}_on")));
        let has_url = secret_set(&format!("hook{n}_url"));
        let (state, tone) = match (on, has_url) {
            (None, _) => ("Off".to_string(), "dim"),
            (Some(_), false) => ("Needs a URL".to_string(), "warn"),
            (Some(t), true) => (format!("On: sends on {}", t.event()), "ok"),
        };
        let mut card = vec![
            json!({"type": "row", "children": [{"type": "heading", "text": format!("Webhook {n}")}, {"type": "note", "text": state, "tone": tone}]}),
            json!({"type": "field", "key": format!("hook{n}_on")}),
        ];
        if on.is_some() {
            for f in ["url", "format", "template", "header"] {
                card.push(json!({"type": "field", "key": format!("hook{n}_{f}")}));
            }
            let t = on.unwrap_or(Trigger::Published);
            let hook = Hook {
                slot: n,
                on: t,
                url: "https://example.com".into(),
                format: Format::from_choice(&get(format!("hook{n}_format"))),
                template: get(format!("hook{n}_template")),
                header: String::new(),
            };
            let preview = match body(&hook, t.event(), &sample_for(t)) {
                Ok((b, _)) => serde_json::from_str::<Value>(&b).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or(b),
                Err(e) => format!("The template doesn't work yet: {e}"),
            };
            card.push(json!({"type": "note", "text": "What it would send, for a sample event:"}));
            card.push(json!({"type": "code", "text": preview}));
        }
        blocks.push(json!({"type": "card", "children": card}));
    }
    blocks.push(json!({"type": "heading", "text": "Templates"}));
    blocks.push(json!({"type": "code", "text": FIELDS}));
    blocks.push(json!({"type": "row", "children": [{"type": "button", "label": "Send a test to every webhook that's on", "call": "WebhookService.Test", "primary": true}]}));
    json!({"blocks": blocks})
}

pub fn sample() -> Value {
    json!({"id": 0, "title": "Relay webhook test", "description": "A test from Relay's webhook plugin.", "tags": ["relay", "test"],
           "series": "", "canonicalUrl": "", "url": "https://dev.to/"})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(format: Format, template: &str) -> Hook {
        Hook { slot: 1, on: Trigger::Published, url: "https://example.com/h".into(), format, template: template.into(), header: String::new() }
    }

    #[test]
    fn the_settings_page_passes_relays_check() {
        let m = relay_plugin::manifest::Manifest::parse(include_str!("../manifest.json")).unwrap();
        m.validate(false, "0.1.4").unwrap();
        let s: Map<String, Value> = serde_json::from_value(json!({
            "hook1_on": "Article published", "hook1_format": "Discord", "hook1_template": "New: {{ title }}",
            "hook2_on": "Article passed a views milestone", "hook3_on": "Buffer post failed", "hook3_template": "{{ broken",
        }))
        .unwrap();
        let page = page(&s, |k| k == "hook1_url");
        let checked = relay_plugin::page::check(&m, &page).unwrap();
        assert_eq!(checked.blocks.len(), 7);
        let text = page.to_string();
        assert!(text.contains("On: sends on devto:published") && text.contains("Needs a URL") && text.contains("New: Relay webhook test"));
        assert!(text.contains("doesn't work yet"));
    }

    #[test]
    fn milestones_have_a_default_text() {
        assert_eq!(Trigger::from_choice("Article passed a views milestone").map(Trigger::event), Some("devto:milestone"));
        let ctx = context("devto:milestone", &json!({"title": "T", "url": "https://dev.to/t", "views": 1042, "milestone": 1000}));
        assert_eq!(default_text(&ctx), "T passed 1000 views https://dev.to/t");
        assert_eq!(render("{{ title }}: {{ milestone }}+", &ctx).unwrap(), "T: 1000+");
    }

    fn published() -> Value {
        json!({"id": 7, "title": "Hello \"world\"", "tags": ["rust", "gpui"], "url": "https://dev.to/me/hello", "description": ""})
    }

    #[test]
    fn hooks_come_from_settings_and_secrets() {
        let s: Map<String, Value> = serde_json::from_value(json!({
            "hook1_on": "Article published", "hook1_format": "Discord", "hook1_template": "{{ title }}",
            "hook2_on": "Off",
            "hook3_on": "Buffer post failed",
        }))
        .unwrap();
        let secret = |k: &str| match k {
            "hook1_url" => "https://discord.com/api/webhooks/x".to_string(),
            "hook2_url" => "https://ignored".to_string(),
            _ => String::new(), // hook 3 has no URL: off
        };
        let h = hooks(&s, secret);
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].slot, h[0].on, h[0].format), (1, Trigger::Published, Format::Discord));
    }

    #[test]
    fn urls_are_https_or_local() {
        assert!(check_url("https://hooks.slack.com/x").is_ok());
        assert!(check_url("http://127.0.0.1:5678/webhook").is_ok());
        assert!(check_url("http://10.13.0.10/n8n").is_ok());
        assert!(check_url("http://nas.local/hook").is_ok());
        assert!(check_url("http://example.com/hook").is_err());
        assert!(check_url("ftp://example.com").is_err());
        assert!(check_url("not a url").is_err());
    }

    #[test]
    fn templates_fill_in_fields() {
        let ctx = context("devto:published", &published());
        assert_eq!(render("{{ title }} — {{ tags | join(', ') }}", &ctx).unwrap(), "Hello \"world\" — rust, gpui");
        assert_eq!(render("{{ missing.deeper }}|{{ event }}", &ctx).unwrap(), "|devto:published");
        assert_eq!(render("{% if url %}{{ url }}{% else %}none{% endif %}", &ctx).unwrap(), "https://dev.to/me/hello");
        assert!(render("{% include 'x' %}", &ctx).is_err());
        assert!(render("{{ unclosed", &ctx).unwrap_err().contains("template"));
        // Runaway loops stop.
        assert!(render("{% for i in range(100000) %}{% for j in range(100000) %}x{% endfor %}{% endfor %}", &ctx).is_err());
    }

    #[test]
    fn bodies_per_format() {
        let (b, t) = body(&hook(Format::Discord, ""), "devto:published", &published()).unwrap();
        assert_eq!(t, "application/json");
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["content"], "Published: Hello \"world\" https://dev.to/me/hello");
        assert_eq!(v["allowed_mentions"]["parse"], json!([]), "no @everyone from a title");

        let (b, _) = body(&hook(Format::Slack, "New: {{ title }}"), "devto:published", &published()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["text"], "New: Hello \"world\"");

        let (b, _) = body(&hook(Format::Json, r#"{"t": {{ title | tojson }}, "n": {{ tags | length }}}"#), "devto:published", &published()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&b).unwrap(), json!({"t": "Hello \"world\"", "n": 2}));
        assert!(body(&hook(Format::Json, r#"{"t": "{{ title }}"}"#), "devto:published", &published()).unwrap_err().contains("JSON"));

        let (b, _) = body(&hook(Format::Json, ""), "devto:published", &published()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["event"], "devto:published");

        let (b, t) = body(&hook(Format::Form, "{{ title }}"), "devto:published", &published()).unwrap();
        assert_eq!((b.as_str(), t), ("text=Hello+%22world%22", "application/x-www-form-urlencoded"));
        let (b, _) = body(&hook(Format::Text, ""), "buffer:failed", &json!({"channel": "LinkedIn", "error": "token expired"})).unwrap();
        assert_eq!(b, "A Buffer post failed on LinkedIn: token expired");
    }

    #[test]
    fn each_new_buffer_failure_is_its_own_event() {
        // The shape the Buffer plugin emits (check_failed).
        let row = |id: &str| json!({"id": id, "organizationId": "o1", "channelId": "c1", "channelService": "linkedin", "dueAt": "", "error": "token expired", "errorHelp": ""});
        let got = payloads(Trigger::BufferFailed, json!({"all": [row("old"), row("e1"), row("e2")], "new": [row("e1"), row("e2")]}));
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], json!({"id": "e1", "channel": "LinkedIn", "service": "linkedin", "error": "token expired"}));
        let (b, _) = body(&hook(Format::Text, ""), "buffer:failed", &got[1]).unwrap();
        assert_eq!(b, "A Buffer post failed on LinkedIn: token expired");
    }

    #[test]
    fn failures_reported_in_an_earlier_launch_arent_sent_again() {
        let row = |id: &str, first: bool| json!({"id": id, "channelService": "linkedin", "error": "x", "firstReport": first});
        let got = payloads(Trigger::BufferFailed, json!({"new": [row("old", false), row("e1", true)]}));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["id"], "e1");
    }

    #[test]
    fn now_is_a_timestamp() {
        let n = now_rfc3339();
        assert_eq!(n.len(), 20);
        assert!(n.starts_with("20") && n.ends_with('Z'));
    }

    /// A local server answering with the given statuses in turn; returns
    /// its address and what it received.
    fn server(statuses: Vec<(u16, Option<&'static str>)>) -> (String, std::sync::mpsc::Receiver<(String, String, Option<String>)>) {
        let s = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = format!("http://{}/hook", s.server_addr().to_ip().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (status, retry) in statuses {
                let Ok(mut r) = s.recv() else { return };
                let mut b = String::new();
                let _ = r.as_reader().read_to_string(&mut b);
                let ct = r.headers().iter().find(|h| h.field.equiv("Content-Type")).map(|h| h.value.to_string()).unwrap_or_default();
                let auth = r.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.to_string());
                let _ = tx.send((b, ct, auth));
                let mut resp = tiny_http::Response::empty(status);
                if let Some(ra) = retry {
                    resp = resp.with_header(tiny_http::Header::from_bytes("Retry-After", ra).unwrap());
                }
                let _ = r.respond(resp);
            }
        });
        (addr, rx)
    }


    #[test]
    fn delivery_retries_then_sends() {
        let (url, rx) = server(vec![(503, None), (429, Some("1")), (204, None)]);
        let mut h = hook(Format::Text, "{{ title }}");
        h.url = url;
        h.header = "Authorization: Bearer abc".into();
        let waits = std::cell::RefCell::new(vec![]);
        let out = deliver(&h, "hi", "text/plain", &|d| waits.borrow_mut().push(d));
        assert_eq!(out, Outcome::Sent(204));
        assert_eq!(waits.borrow().as_slice(), [Duration::from_secs(1), Duration::from_secs(1)]);
        let (b, ct, auth) = rx.recv().unwrap();
        assert_eq!((b.as_str(), ct.as_str(), auth.as_deref()), ("hi", "text/plain", Some("Bearer abc")));
    }

    #[test]
    fn delivery_gives_up_without_saying_the_url() {
        let (url, _rx) = server(vec![(400, None)]);
        let mut h = hook(Format::Text, "");
        h.url = url.clone();
        let out = deliver(&h, "x", "text/plain", &|_| {});
        assert_eq!(out, Outcome::Failed("HTTP 400".into()));
        h.url = "http://example.com/x".into();
        let Outcome::Failed(why) = deliver(&h, "x", "text/plain", &|_| {}) else { panic!() };
        assert!(why.contains("https") && !why.contains("example.com"));
        h.url = url;
        h.header = "no colon".into();
        assert!(matches!(deliver(&h, "x", "text/plain", &|_| {}), Outcome::Failed(w) if w.contains("Name: value")));
    }
}
