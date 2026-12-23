//! relay-calendar: the Calendar plugin process. Relay starts it; see
//! relay_plugin::sdk for the protocol. Mac only for now: elsewhere it
//! answers that there's no calendar to connect.

use relay_plugin::sdk;

/// The vault key for the calendars hidden from the Timeline.
#[cfg(target_os = "macos")]
const HIDDEN: &str = "hidden";

#[cfg(target_os = "macos")]
fn main() {
    use relay_calendar::{Edit, check, hidden_from, macos::Store, window};
    use serde_json::{Value, json};

    let store = Store::new();
    let hidden = |c: &sdk::Ctx| hidden_from(c.vault_get(HIDDEN).ok().flatten().as_deref());
    sdk::serve(env!("CARGO_PKG_VERSION"), move |c, method, args| {
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        match method {
            "CalendarService.Status" => Ok(json!({"supported": true, "access": store.access().as_str()})),
            "CalendarService.Connect" => {
                let a = store.connect()?;
                let _ = c.log("info", &format!("calendar access: {}", a.as_str()));
                Ok(json!({"supported": true, "access": a.as_str()}))
            }
            "CalendarService.Calendars" => Ok(json!(store.calendars(hidden(c))?)),
            "CalendarService.Events" => {
                let (from, to) = window(&args)?;
                Ok(json!(store.events(from, to, hidden(c))?))
            }
            "CalendarService.Save" => {
                let edit: Edit = serde_json::from_value(arg(0)).map_err(|e| format!("bad event: {e}"))?;
                let saved = store.save(check(&edit)?)?;
                // IDs only: never the event's text.
                let _ = c.log("info", &format!("calendar: saved an event ({})", if edit.id.is_empty() { "new" } else { "changed" }));
                Ok(json!(saved))
            }
            "CalendarService.Delete" => {
                let id = arg(0).as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    return Err("Which event?".into());
                }
                let occurrence = arg(1).as_str().and_then(|s| s.parse().ok());
                store.delete(id, occurrence)?;
                let _ = c.log("info", "calendar: removed an event");
                Ok(Value::Null)
            }
            "CalendarService.SetHidden" => {
                let ids: Vec<String> = serde_json::from_value(arg(0)).map_err(|e| format!("bad calendar list: {e}"))?;
                c.vault_put(HIDDEN, &serde_json::to_vec(&ids).map_err(|e| e.to_string())?)?;
                Ok(Value::Null)
            }
            // Settings: none. Events: none listened to.
            m if m.starts_with("Relay.") => Ok(Value::Null),
            _ => Err(format!("relay-calendar doesn't serve {method}")),
        }
    })
}

#[cfg(not(target_os = "macos"))]
fn main() {
    use serde_json::{Value, json};
    sdk::serve(env!("CARGO_PKG_VERSION"), |_, method, _| match method {
        "CalendarService.Status" => Ok(json!({"supported": false, "access": "notAsked"})),
        m if m.starts_with("Relay.") => Ok(Value::Null),
        _ => Err("The Calendar plugin only works on macOS for now".into()),
    })
}
