//! Toasts and the notification inbox, as in Toaster.tsx: messages show for a
//! few seconds; errors are also kept in the inbox (in memory only) unless the
//! caller says not to, which item-specific errors do so a relocked project
//! isn't named there.

use std::time::{Duration, Instant};

pub const INFO_FOR: Duration = Duration::from_secs(4);
pub const ERROR_FOR: Duration = Duration::from_secs(8);
const INBOX_MAX: usize = 50;

/// A button on a toast.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Starts a plugin that stopped on its own.
    RestartPlugin(String),
    /// Opens a link in the browser (an article on Dev.to).
    OpenUrl(String),
    /// Opens Buffer on its Failed tab.
    ShowBufferFailed,
}

impl Action {
    pub fn label(&self) -> &'static str {
        match self {
            Action::RestartPlugin(_) => "Restart",
            Action::OpenUrl(_) => "Open in browser",
            Action::ShowBufferFailed => "Show",
        }
    }
}

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
    pub until: Instant,
    pub action: Option<Action>,
}

#[derive(Default)]
pub struct Toasts {
    next: u64,
    pub shown: Vec<Toast>,
    /// Newest first.
    pub inbox: Vec<Toast>,
    pub unread: usize,
}

impl Toasts {
    /// Shows a message; errors go to the inbox too when `keep`.
    pub fn push(&mut self, text: impl Into<String>, error: bool, keep: bool, now: Instant) -> Duration {
        self.next += 1;
        let life = if error { ERROR_FOR } else { INFO_FOR };
        let t = Toast { id: self.next, text: text.into(), error, until: now + life, action: None };
        if error && keep {
            self.inbox.insert(0, t.clone());
            self.inbox.truncate(INBOX_MAX);
            self.unread += 1;
        }
        self.shown.push(t);
        life
    }

    /// Asks the user something: an error with a button, shown until it's
    /// answered or dismissed. One per action: asking again replaces it.
    pub fn ask(&mut self, text: impl Into<String>, action: Action, now: Instant) {
        self.shown.retain(|t| t.action.as_ref() != Some(&action));
        self.next += 1;
        let until = now + Duration::from_secs(60 * 60 * 24 * 365);
        self.shown.push(Toast { id: self.next, text: text.into(), error: true, until, action: Some(action) });
    }

    /// Shows a message with a button, for the usual time.
    pub fn tell(&mut self, text: impl Into<String>, action: Action, now: Instant) -> Duration {
        self.next += 1;
        self.shown.push(Toast { id: self.next, text: text.into(), error: false, until: now + INFO_FOR * 2, action: Some(action) });
        INFO_FOR * 2
    }

    /// An error with a button, kept in the inbox; one per action, so a
    /// newer one replaces it.
    pub fn alert(&mut self, text: impl Into<String>, action: Action, now: Instant) -> Duration {
        self.shown.retain(|t| t.action.as_ref() != Some(&action));
        self.next += 1;
        let t = Toast { id: self.next, text: text.into(), error: true, until: now + ERROR_FOR, action: Some(action) };
        self.inbox.insert(0, t.clone());
        self.inbox.truncate(INBOX_MAX);
        self.unread += 1;
        self.shown.push(t);
        ERROR_FOR
    }

    /// Drops the question with this action, once it's been answered elsewhere.
    pub fn answered(&mut self, action: &Action) {
        self.shown.retain(|t| t.action.as_ref() != Some(action));
    }

    /// Drops expired toasts; true when any went.
    pub fn prune(&mut self, now: Instant) -> bool {
        let n = self.shown.len();
        self.shown.retain(|t| t.until > now);
        n != self.shown.len()
    }

    pub fn dismiss(&mut self, id: u64) {
        self.shown.retain(|t| t.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_kept_unless_told_not_to() {
        let now = Instant::now();
        let mut t = Toasts::default();
        t.push("Synced", false, true, now);
        t.push("Sync failed", true, true, now);
        t.push("Couldn't update RELAY-1", true, false, now);
        assert_eq!(t.shown.len(), 3);
        assert_eq!(t.inbox.len(), 1);
        assert_eq!(t.inbox[0].text, "Sync failed");
        assert_eq!(t.unread, 1);

        assert!(!t.prune(now + Duration::from_secs(1)));
        assert!(t.prune(now + INFO_FOR));
        assert_eq!(t.shown.len(), 2);
        assert!(t.prune(now + ERROR_FOR));
        assert!(t.shown.is_empty());
        assert_eq!(t.inbox.len(), 1, "the inbox outlives the toast");
    }

    #[test]
    fn questions_stay_until_answered() {
        let now = Instant::now();
        let mut t = Toasts::default();
        let restart = Action::RestartPlugin("acme.x".into());
        t.ask("Acme stopped", restart.clone(), now);
        t.ask("Acme stopped again", restart.clone(), now);
        assert_eq!(t.shown.len(), 1, "one question per action");
        assert!(!t.prune(now + ERROR_FOR * 100));
        assert!(t.inbox.is_empty());
        t.answered(&restart);
        assert!(t.shown.is_empty());
    }
}
