//! Toasts and the notification inbox, as in Toaster.tsx: messages show for a
//! few seconds; errors are also kept in the inbox (in memory only) unless the
//! caller says not to, which item-specific errors do so a relocked project
//! isn't named there.

use std::time::{Duration, Instant};

pub const INFO_FOR: Duration = Duration::from_secs(4);
pub const ERROR_FOR: Duration = Duration::from_secs(8);
const INBOX_MAX: usize = 50;

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
    pub until: Instant,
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
        let t = Toast { id: self.next, text: text.into(), error, until: now + life };
        if error && keep {
            self.inbox.insert(0, t.clone());
            self.inbox.truncate(INBOX_MAX);
            self.unread += 1;
        }
        self.shown.push(t);
        life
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
}
