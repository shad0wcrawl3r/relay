//! Spotting edits made on Dev.to, as Go's drift.go. Each send or pull
//! records a fingerprint of Dev.to's copy; if the live copy no longer
//! matches, it was edited there, and Relay shows the difference instead of
//! overwriting it.

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::forem::Article;
use crate::posts::Post;

/// Dev.to's copy of a post next to Relay's, when they disagree.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drift {
    pub remote_title: String,
    pub remote_body: String,
    pub local_title: String,
    pub local_body: String,
    pub edited_at: String,
    /// False for posts sent before Relay kept fingerprints: then it can't
    /// tell which side changed, only that they differ.
    pub known: bool,
}

/// Ignores line endings and trailing whitespace, which Dev.to may change
/// without anyone editing.
fn normalise(s: &str) -> String {
    s.replace("\r\n", "\n").split('\n').map(|l| l.trim_end_matches([' ', '\t'])).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// The same hex SHA-256 Go computes, so either app reads the other's.
pub fn fingerprint(title: &str, body: &str) -> String {
    let sum = Sha256::digest(format!("{}\0{}", normalise(title), normalise(body)));
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether Dev.to's copy moved on since the last send or pull; `known` is
/// false with no fingerprint to compare.
pub fn remote_changed(p: &Post, a: &Article) -> (bool, bool) {
    if p.meta.devto_hash.is_empty() {
        return (false, false);
    }
    (fingerprint(&a.title, &a.body_markdown) != p.meta.devto_hash, true)
}

/// The drift between a post and Dev.to's copy, if it was edited there.
pub fn drift(p: &Post, a: &Article) -> Option<Drift> {
    let (remote, _) = crate::disclosure::split(&a.body_markdown);
    let same = fingerprint(&a.title, &remote) == fingerprint(&p.meta.title, &p.body);
    let (changed, known) = remote_changed(p, a);
    if same || (known && !changed) {
        return None;
    }
    Some(Drift {
        remote_title: a.title.clone(),
        remote_body: a.body_markdown.clone(),
        local_title: p.meta.title.clone(),
        local_body: p.body.clone(),
        edited_at: a.edited_at.clone(),
        known,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_go() {
        // Go: fingerprint("Title", "Body\r\nline  \n") in drift.go.
        assert_eq!(fingerprint("Title", "Body\r\nline  \n"), fingerprint(" Title ", "Body\nline"));
        let want = {
            let s = Sha256::digest(b"Title\0Body\nline");
            s.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(fingerprint("Title", "Body\r\nline  \n"), want);
    }

    #[test]
    fn drift_only_when_edited_there() {
        let mut p = Post::default();
        p.meta.title = "T".into();
        p.body = "mine".into();
        let a = Article { title: "T".into(), body_markdown: "theirs".into(), ..Default::default() };
        // No fingerprint: differs, but unknown which side changed.
        assert!(drift(&p, &a).is_some_and(|d| !d.known));
        // Fingerprint of Dev.to's copy as last sent: Relay's edit, no drift.
        p.meta.devto_hash = fingerprint("T", "theirs");
        assert_eq!(drift(&p, &a), None);
        // Edited on Dev.to since.
        let edited = Article { body_markdown: "theirs, edited".into(), ..a.clone() };
        assert!(drift(&p, &edited).is_some_and(|d| d.known));
        // Same text: nothing to report.
        p.body = "theirs, edited".into();
        assert_eq!(drift(&p, &edited), None);
    }
}
