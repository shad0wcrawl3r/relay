//! EventKit, on one thread that owns the event store: EventKit's objects
//! may not cross threads, so calls are sent to it as jobs.

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use jiff::Timestamp;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::sel;
use objc2_app_kit::{NSColor, NSColorSpace};
use objc2_event_kit::{EKAuthorizationStatus, EKCalendar, EKEntityType, EKEvent, EKEventStore, EKSpan};
use objc2_foundation::{NSArray, NSDate, NSError, NSString};

use crate::{Access, Calendar, Checked, Event};

/// How long Connect waits for an answer to macOS's question.
const ASK_TIMEOUT: Duration = Duration::from_secs(300);

type Job = Box<dyn FnOnce(&EKEventStore) + Send>;

pub struct Store {
    jobs: mpsc::Sender<Job>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Self {
        let (jobs, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            // SAFETY: a plain init; the store stays on this thread.
            let store = unsafe { EKEventStore::new() };
            for job in rx {
                objc2::rc::autoreleasepool(|_| job(&store));
            }
        });
        Store { jobs }
    }

    /// Runs `f` on the store's thread and waits for it.
    fn run<T: Send + 'static>(&self, f: impl FnOnce(&EKEventStore) -> T + Send + 'static) -> Result<T, String> {
        let (tx, rx) = mpsc::channel();
        self.jobs
            .send(Box::new(move |s| {
                let _ = tx.send(f(s));
            }))
            .map_err(|_| "the calendar thread stopped".to_string())?;
        rx.recv().map_err(|_| "the calendar thread stopped".to_string())
    }

    pub fn access(&self) -> Access {
        access()
    }

    /// Asks macOS for full access (the system's question, once); then the
    /// answer.
    pub fn connect(&self) -> Result<Access, String> {
        if access() != Access::NotAsked {
            return Ok(access());
        }
        self.run(|store| {
            let (tx, rx) = mpsc::channel::<bool>();
            let done = RcBlock::new(move |granted: Bool, _e: *mut NSError| {
                let _ = tx.send(granted.as_bool());
            });
            // SAFETY: the block lives until EventKit has called it (it's
            // copied); the selector check picks the call macOS has.
            unsafe {
                if store.respondsToSelector(sel!(requestFullAccessToEventsWithCompletion:)) {
                    store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&done));
                } else {
                    #[allow(deprecated)]
                    store.requestAccessToEntityType_completion(EKEntityType::Event, RcBlock::as_ptr(&done));
                }
            }
            let _ = rx.recv_timeout(ASK_TIMEOUT);
            // SAFETY: plain call; the store sees the calendars once allowed.
            unsafe { store.reset() };
        })?;
        Ok(access())
    }

    pub fn calendars(&self, hidden: Vec<String>) -> Result<Vec<Calendar>, String> {
        granted()?;
        self.run(move |store| {
            // SAFETY: plain getters on objects owned by this thread.
            unsafe {
                let default = store.defaultCalendarForNewEvents().map(|c| c.calendarIdentifier().to_string()).unwrap_or_default();
                let mut out: Vec<Calendar> = store
                    .calendarsForEntityType(EKEntityType::Event)
                    .iter()
                    .map(|c| {
                        let id = c.calendarIdentifier().to_string();
                        Calendar {
                            hidden: hidden.contains(&id),
                            default: id == default,
                            title: c.title().to_string(),
                            color: color(&c),
                            source: c.source().map(|s| s.title().to_string()).unwrap_or_default(),
                            editable: c.allowsContentModifications(),
                            id,
                        }
                    })
                    .collect();
                out.sort_by(|a, b| a.source.cmp(&b.source).then(a.title.cmp(&b.title)));
                out
            }
        })
    }

    /// The window's events from the calendars not hidden, read fresh.
    pub fn events(&self, from: Timestamp, to: Timestamp, hidden: Vec<String>) -> Result<Vec<Event>, String> {
        granted()?;
        self.run(move |store| {
            // SAFETY: plain EventKit calls on this thread's store.
            unsafe {
                // Changes made in Calendar since the last call.
                store.refreshSourcesIfNecessary();
                store.reset();
                let shown: Vec<Retained<EKCalendar>> = store
                    .calendarsForEntityType(EKEntityType::Event)
                    .iter()
                    .filter(|c| !hidden.contains(&c.calendarIdentifier().to_string()))
                    .collect();
                if shown.is_empty() {
                    return vec![];
                }
                let shown = NSArray::from_retained_slice(&shown);
                let p = store.predicateForEventsWithStartDate_endDate_calendars(&date(from), &date(to), Some(&shown));
                let mut out: Vec<Event> = store.eventsMatchingPredicate(&p).iter().map(|e| event(&e)).collect();
                out.sort_by(|a, b| a.start.cmp(&b.start).then(a.title.cmp(&b.title)));
                out
            }
        })
    }

    /// Adds an event, or changes one occurrence of one. Returns it as saved.
    pub fn save(&self, c: Checked) -> Result<Event, String> {
        granted()?;
        self.run(move |store| {
            // SAFETY: plain EventKit calls on this thread's store.
            unsafe {
                let ev = match &c.id {
                    Some(id) => find(store, id, c.occurrence).ok_or("That event isn't in your calendar any more")?,
                    None => EKEvent::eventWithEventStore(store),
                };
                let cal = match &c.calendar_id {
                    Some(id) => Some(store.calendarWithIdentifier(&NSString::from_str(id)).ok_or("That calendar isn't there any more")?),
                    None if c.id.is_none() => Some(store.defaultCalendarForNewEvents().ok_or("Choose a calendar for the event")?),
                    None => None,
                };
                if let Some(cal) = &cal {
                    if !cal.allowsContentModifications() {
                        return Err("That calendar can't be changed".to_string());
                    }
                    ev.setCalendar(Some(cal));
                }
                if ev.calendar().is_some_and(|c| !c.allowsContentModifications()) {
                    return Err("That calendar can't be changed".to_string());
                }
                ev.setTitle(Some(&NSString::from_str(&c.title)));
                ev.setAllDay(c.all_day);
                ev.setStartDate(Some(&date(c.start)));
                ev.setEndDate(Some(&date(c.end)));
                let location = (!c.location.is_empty()).then(|| NSString::from_str(&c.location));
                ev.setLocation(location.as_deref());
                // A repeating event: this occurrence only.
                store.saveEvent_span_commit_error(&ev, EKSpan::ThisEvent, true).map_err(|e| why(&e))?;
                Ok(event(&ev))
            }
        })?
    }

    /// Removes one occurrence (or the event, when it doesn't repeat).
    pub fn delete(&self, id: String, occurrence: Option<Timestamp>) -> Result<(), String> {
        granted()?;
        self.run(move |store| {
            // SAFETY: plain EventKit calls on this thread's store.
            unsafe {
                let ev = find(store, &id, occurrence).ok_or("That event isn't in your calendar any more")?;
                if ev.calendar().is_some_and(|c| !c.allowsContentModifications()) {
                    return Err("That calendar can't be changed".to_string());
                }
                store.removeEvent_span_commit_error(&ev, EKSpan::ThisEvent, true).map_err(|e| why(&e))
            }
        })?
    }
}

fn access() -> Access {
    // SAFETY: a class method with no arguments to check.
    match unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) } {
        EKAuthorizationStatus::FullAccess => Access::Granted,
        EKAuthorizationStatus::WriteOnly => Access::WriteOnly,
        EKAuthorizationStatus::Denied => Access::Denied,
        EKAuthorizationStatus::Restricted => Access::Restricted,
        _ => Access::NotAsked,
    }
}

fn granted() -> Result<(), String> {
    match access() {
        Access::Granted => Ok(()),
        _ => Err("Relay can't see your calendars yet".into()),
    }
}

/// An event by id; for a repeating one, the occurrence that starts at
/// `occurrence` (EventKit's own lookup gives the first).
unsafe fn find(store: &EKEventStore, id: &str, occurrence: Option<Timestamp>) -> Option<Retained<EKEvent>> {
    // SAFETY: (all) plain EventKit calls on the caller's thread.
    unsafe {
        let first = store.eventWithIdentifier(&NSString::from_str(id))?;
        let Some(at) = occurrence.filter(|_| first.hasRecurrenceRules()) else { return Some(first) };
        let day = jiff::SignedDuration::from_hours(24);
        let (from, to) = (at.checked_sub(day).ok()?, at.checked_add(day).ok()?);
        let p = store.predicateForEventsWithStartDate_endDate_calendars(&date(from), &date(to), None);
        store.eventsMatchingPredicate(&p).iter().find(|e| {
            e.eventIdentifier().is_some_and(|i| i.to_string() == id)
                && e.occurrenceDate().map(|d| stamp(&d)).unwrap_or_else(|| stamp(&e.startDate())) == at
        })
    }
}

unsafe fn event(e: &EKEvent) -> Event {
    // SAFETY: (all) plain getters.
    unsafe {
        let cal = e.calendar();
        let start = stamp(&e.startDate());
        Event {
            id: e.eventIdentifier().map(|i| i.to_string()).unwrap_or_default(),
            occurrence: e.occurrenceDate().map(|d| stamp(&d)).unwrap_or(start).to_string(),
            calendar_id: cal.as_ref().map(|c| c.calendarIdentifier().to_string()).unwrap_or_default(),
            calendar: cal.as_ref().map(|c| c.title().to_string()).unwrap_or_default(),
            color: cal.as_ref().map(|c| color(c)).unwrap_or_default(),
            title: e.title().to_string(),
            start: start.to_string(),
            end: stamp(&e.endDate()).to_string(),
            all_day: e.isAllDay(),
            location: e.location().map(|l| l.to_string()).unwrap_or_default(),
            recurring: e.hasRecurrenceRules(),
            editable: cal.is_some_and(|c| c.allowsContentModifications()),
        }
    }
}

/// A calendar's colour as #rrggbb.
unsafe fn color(c: &EKCalendar) -> String {
    // SAFETY: a getter; NSColor's conversions are thread-safe.
    let ns: Retained<NSColor> = unsafe { c.color() };
    let Some(rgb) = ns.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()) else { return String::new() };
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb.redComponent()), byte(rgb.greenComponent()), byte(rgb.blueComponent()))
}

fn date(t: Timestamp) -> Retained<NSDate> {
    NSDate::dateWithTimeIntervalSince1970(t.as_millisecond() as f64 / 1000.0)
}

fn stamp(d: &NSDate) -> Timestamp {
    Timestamp::from_second(d.timeIntervalSince1970().round() as i64).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// EventKit's reason, which names no event content.
fn why(e: &NSError) -> String {
    format!("The calendar refused: {}", e.localizedDescription())
}
