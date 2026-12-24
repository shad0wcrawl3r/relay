//! relay-webhook: the Webhooks plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol.

use std::sync::{Arc, Mutex};

use relay_plugin::sdk::{self, Ctx};
use relay_webhook::{Hook, Outcome, Trigger, body, deliver, hooks, payloads, sample};
use serde_json::{Map, Value, json};

/// Delivers in the background so Relay never waits on a slow service.
fn send_all(c: &Ctx, targets: Vec<Hook>, event: &'static str, items: Vec<Value>, test: bool) {
    let c = c.clone();
    std::thread::spawn(move || {
        for (data, h) in items.iter().flat_map(|d| targets.iter().map(move |h| (d, h))) {
            let outcome = match body(h, event, data) {
                Ok((b, ct)) => deliver(h, &b, ct, &std::thread::sleep),
                Err(e) => Outcome::Failed(e),
            };
            // Slot and status only: never the URL or the body.
            match outcome {
                Outcome::Sent(code) => {
                    let _ = c.log("info", &format!("webhook {}: {event} sent (HTTP {code})", h.slot));
                    if test {
                        let _ = c.notify("Webhooks", &format!("Webhook {} answered HTTP {code}.", h.slot));
                    }
                }
                Outcome::Failed(why) => {
                    let _ = c.log("warn", &format!("webhook {}: {event} not sent: {why}", h.slot));
                    let _ = c.notify("Webhooks", &format!("Webhook {} wasn't sent: {why}.", h.slot));
                }
            }
        }
    });
}

fn main() {
    let settings: Arc<Mutex<Map<String, Value>>> = Arc::default();
    sdk::serve(env!("CARGO_PKG_VERSION"), move |c, method, args| {
        let configured = |c: &Ctx| {
            let s = settings.lock().unwrap_or_else(|e| e.into_inner()).clone();
            hooks(&s, |k| c.secret_get(k).ok().flatten().unwrap_or_default())
        };
        match method {
            "Relay.Settings" => {
                if let Some(Value::Object(m)) = args.into_iter().next() {
                    *settings.lock().unwrap_or_else(|e| e.into_inner()) = m;
                }
                Ok(Value::Null)
            }
            "Relay.Event" => {
                let event = args.first().and_then(Value::as_str).unwrap_or("");
                let Some(t) = Trigger::ALL.into_iter().find(|t| t.event() == event) else {
                    return Ok(Value::Null);
                };
                let targets: Vec<Hook> = configured(c).into_iter().filter(|h| h.on == t).collect();
                if !targets.is_empty() {
                    send_all(c, targets, t.event(), payloads(t, args.get(1).cloned().unwrap_or(Value::Null)), false);
                }
                Ok(Value::Null)
            }
            "Relay.SettingsPage" => {
                let s = args.into_iter().next().and_then(|v| v.as_object().cloned()).unwrap_or_default();
                let set = |k: &str| c.secret_get(k).ok().flatten().is_some_and(|v| !v.trim().is_empty());
                Ok(relay_webhook::page(&s, set))
            }
            "WebhookService.Test" => {
                let targets = configured(c);
                if targets.is_empty() {
                    return Ok(json!("No webhook is on yet: give one a URL and pick when it sends, in Settings → Plugins → Webhooks."));
                }
                let n = targets.len();
                // As if an article had been published, whatever each hook is for.
                send_all(c, targets, "devto:published", vec![sample()], true);
                Ok(json!(format!("Sending a test to {n} webhook{}.", if n == 1 { "" } else { "s" })))
            }
            m if m.starts_with("Relay.") => Ok(Value::Null),
            _ => Err(format!("relay-webhook doesn't serve {method}")),
        }
    })
}
