//! relay-calendar: the Mac's calendars on Relay's Timeline, both ways.
//! EventKit (macos.rs) reads every account the Calendar app has (iCloud,
//! Google, Exchange, subscriptions…); Relay keeps no copy. Events are read
//! live for the window the Timeline shows, and edits made in Relay are
//! saved straight to the calendar they belong to.
//!
//! Event titles, locations and notes are the user's: never log them.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(target_os = "macos")]
pub mod macos;

/// The longest window one Events call may ask for.
pub const MAX_WINDOW_DAYS: i64 = 62;
const MAX_TEXT: usize = 1024;

/// An event, as the Timeline shows it. A repeating event's occurrences share
/// `id`; `occurrence` tells them apart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Event {
    pub id: String,
    pub occurrence: String,
    pub calendar_id: String,
    pub calendar: String,
    /// The calendar's colour, as #rrggbb.
    pub color: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub location: String,
    pub recurring: bool,
    /// Whether its calendar can be changed (not birthdays, holidays or a
    /// subscription).
    pub editable: bool,
}

/// A calendar, for the Timeline's list and the event form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Calendar {
    pub id: String,
    pub title: String,
    pub color: String,
    /// The account it belongs to (iCloud, a Google address…).
    pub source: String,
    pub editable: bool,
    pub hidden: bool,
    pub default: bool,
}

/// What Save is given: a new event (no id) or a change to one occurrence.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Edit {
    pub id: String,
    pub occurrence: String,
    pub calendar_id: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub location: String,
}

/// An edit, checked: what EventKit is given.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub id: Option<String>,
    pub occurrence: Option<Timestamp>,
    pub calendar_id: Option<String>,
    pub title: String,
    pub start: Timestamp,
    pub end: Timestamp,
    pub all_day: bool,
    pub location: String,
}

/// Macos's access, as the UI words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    NotAsked,
    Granted,
    /// Only adding events: Relay needs to read them too.
    WriteOnly,
    Denied,
    /// Blocked by a profile (a managed Mac).
    Restricted,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Access::NotAsked => "notAsked",
            Access::Granted => "granted",
            Access::WriteOnly => "writeOnly",
            Access::Denied => "denied",
            Access::Restricted => "restricted",
        }
    }
}

fn ts(s: &str, what: &str) -> Result<Timestamp, String> {
    s.parse::<Timestamp>().map_err(|_| format!("{what} isn't a time"))
}

fn text(s: &str, what: &str) -> Result<String, String> {
    let s = s.trim();
    if s.chars().count() > MAX_TEXT {
        return Err(format!("The {what} is too long"));
    }
    Ok(s.to_string())
}

/// Checks a Save request.
pub fn check(e: &Edit) -> Result<Checked, String> {
    let title = text(&e.title, "title")?;
    if title.is_empty() {
        return Err("An event needs a title".into());
    }
    let start = ts(&e.start, "The start")?;
    let end = ts(&e.end, "The end")?;
    if end < start {
        return Err("The event ends before it starts".into());
    }
    let opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    let occurrence = match opt(&e.occurrence) {
        Some(o) => Some(ts(&o, "The occurrence")?),
        None => None,
    };
    Ok(Checked {
        id: opt(&e.id),
        occurrence,
        calendar_id: opt(&e.calendar_id),
        title,
        start,
        end,
        all_day: e.all_day,
        location: text(&e.location, "location")?,
    })
}

/// Checks an Events window: [from, to), at most MAX_WINDOW_DAYS.
pub fn window(args: &[Value]) -> Result<(Timestamp, Timestamp), String> {
    let arg = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or("");
    let (from, to) = (ts(arg(0), "The window's start")?, ts(arg(1), "The window's end")?);
    if to <= from {
        return Err("The window is empty".into());
    }
    if to.duration_since(from).as_secs() > MAX_WINDOW_DAYS * 86_400 {
        return Err(format!("Ask for at most {MAX_WINDOW_DAYS} days at a time"));
    }
    Ok((from, to))
}

/// The calendars hidden from the Timeline, from what the vault holds.
pub fn hidden_from(bytes: Option<&[u8]>) -> Vec<String> {
    bytes.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edit() -> Edit {
        Edit { title: " Standup ".into(), start: "2026-12-23T09:00:00Z".into(), end: "2026-12-23T09:15:00Z".into(), ..Default::default() }
    }

    #[test]
    fn a_new_event_is_checked() {
        let c = check(&edit()).unwrap();
        assert_eq!(c.title, "Standup");
        assert_eq!(c.id, None);
        assert_eq!(c.calendar_id, None);
        assert_eq!(c.occurrence, None);
        assert_eq!(c.end.duration_since(c.start).as_secs(), 900);
    }

    #[test]
    fn bad_edits_are_refused() {
        assert!(check(&Edit { title: "  ".into(), ..edit() }).unwrap_err().contains("title"));
        assert!(check(&Edit { end: "2026-12-23T08:00:00Z".into(), ..edit() }).unwrap_err().contains("before"));
        assert!(check(&Edit { start: "tomorrow".into(), ..edit() }).unwrap_err().contains("start"));
        assert!(check(&Edit { location: "x".repeat(MAX_TEXT + 1), ..edit() }).unwrap_err().contains("location"));
        assert!(check(&Edit { id: "a".into(), occurrence: "soon".into(), ..edit() }).is_err());
    }

    #[test]
    fn an_occurrence_is_kept() {
        let c = check(&Edit { id: "abc".into(), occurrence: "2026-12-23T09:00:00Z".into(), ..edit() }).unwrap();
        assert_eq!(c.id.as_deref(), Some("abc"));
        assert!(c.occurrence.is_some());
    }

    #[test]
    fn windows_are_bounded() {
        assert!(window(&[json!("2026-12-01T00:00:00Z"), json!("2026-12-22T00:00:00Z")]).is_ok());
        assert!(window(&[json!("2026-12-22T00:00:00Z"), json!("2026-12-01T00:00:00Z")]).is_err());
        assert!(window(&[json!("2026-01-01T00:00:00Z"), json!("2026-06-01T00:00:00Z")]).unwrap_err().contains("62"));
        assert!(window(&[]).is_err());
    }

    #[test]
    fn hidden_calendars_read_back() {
        assert_eq!(hidden_from(Some(br#"["a","b"]"#)), vec!["a", "b"]);
        assert!(hidden_from(Some(b"junk")).is_empty());
        assert!(hidden_from(None).is_empty());
    }

    #[test]
    fn events_serialise_for_the_timeline() {
        let e = Event { id: "x".into(), all_day: true, calendar_id: "c".into(), ..Default::default() };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["allDay"], true);
        assert_eq!(v["calendarId"], "c");
    }
}

// EventKit loads and answers. Reading the access status never asks the
// user anything, so this is safe to run anywhere.
#[cfg(all(test, target_os = "macos"))]
mod eventkit {
    #[test]
    fn eventkit_answers() {
        let store = super::macos::Store::new();
        let a = store.access();
        eprintln!("calendar access here: {}", a.as_str());
        if a != super::Access::Granted {
            assert!(store.calendars(vec![]).unwrap_err().contains("can't see"));
        }
    }
}
