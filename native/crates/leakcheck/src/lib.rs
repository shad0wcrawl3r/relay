//! relay-leakcheck: looks for secrets and private details in text that's
//! about to leave Relay (a Dev.to draft, a publish, a Buffer promotion),
//! inspired by Leakwall from Buffer Commit. Local only: no permissions, no
//! network. Findings carry a masked excerpt, never the whole secret, and
//! the plugin logs nothing.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

/// The longest text scanned.
pub const MAX_TEXT: usize = 2 << 20;
const MAX_FINDINGS: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub kind: &'static str,
    /// What it is, for the dialog.
    pub label: &'static str,
    pub line: usize,
    /// Masked: the start and end only.
    pub excerpt: String,
}

impl Finding {
    pub fn json(&self) -> Value {
        json!({"kind": self.kind, "label": self.label, "line": self.line, "excerpt": self.excerpt})
    }
}

struct Rule {
    kind: &'static str,
    label: &'static str,
    re: Regex,
    /// The capture group holding the secret (0: the whole match).
    group: usize,
}

fn rule(kind: &'static str, label: &'static str, re: &str, group: usize) -> Rule {
    Rule { kind, label, re: Regex::new(re).expect("leak rule"), group }
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    vec![
        rule("private-key", "A private key", r"-----BEGIN (?:[A-Z]+ )*PRIVATE KEY(?: BLOCK)?-----", 0),
        rule("aws-key", "An AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
        rule("github-token", "A GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{50,})\b", 0),
        rule("gitlab-token", "A GitLab token", r"\bglpat-[A-Za-z0-9_\-]{20,}\b", 0),
        rule("slack-token", "A Slack token", r"\bxox[abposr]-[A-Za-z0-9-]{10,}\b", 0),
        rule("slack-webhook", "A Slack webhook URL", r"https://hooks\.slack\.com/services/[A-Za-z0-9/]{20,}", 0),
        rule("discord-webhook", "A Discord webhook URL", r"https://(?:ptb\.|canary\.)?discord(?:app)?\.com/api/webhooks/\d+/[A-Za-z0-9_\-]{30,}", 0),
        rule("stripe-key", "A Stripe secret key", r"\b(?:sk|rk)_live_[A-Za-z0-9]{20,}\b", 0),
        rule("anthropic-key", "An Anthropic API key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}", 0),
        rule("openai-key", "An OpenAI API key", r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_\-]{32,}", 0),
        rule("google-key", "A Google API key", r"\bAIza[0-9A-Za-z_\-]{35}\b", 0),
        rule("npm-token", "An npm token", r"\bnpm_[A-Za-z0-9]{36}\b", 0),
        rule("jwt", "A login token (JWT)", r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}", 0),
        rule("url-password", "A password in a link", r"\b[a-z][a-z0-9+.\-]*://[^\s/:@]+:([^\s/@]{3,})@[^\s/]+", 1),
        rule(
            "assigned-secret",
            "A password or secret",
            r#"(?i)\b(?:password|passwd|pwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token|client[_-]?secret)\b["']?\s*[:=]\s*["']?([^\s"'`,;]{6,})"#,
            1,
        ),
        rule("private-ip", "A private network address", r"\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3})\b", 0),
        rule("internal-host", "An internal host name", r"(?i)\b[a-z0-9\-]+(?:\.[a-z0-9\-]+)*\.(?:internal|corp|lan|intranet|home\.arpa)\b", 0),
        rule("email", "An email address", r"\b[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}\b", 0),
    ]
});

/// Values that are clearly placeholders, not secrets.
fn placeholder(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    let words = ["your", "example", "xxxx", "****", "redacted", "changeme", "placeholder", "dummy", "<", "${", "{{", "env", "process.", "os.getenv", "secret_here", "token_here", "..."];
    words.iter().any(|w| l.contains(w)) || s.chars().all(|c| c == s.chars().next().unwrap_or('x'))
}

fn ignorable(kind: &str, found: &str) -> bool {
    let l = found.to_ascii_lowercase();
    match kind {
        // Documentation domains and addresses people use on purpose.
        "email" => {
            let domain = l.rsplit('@').next().unwrap_or("");
            domain.ends_with("example.com")
                || domain.ends_with("example.org")
                || domain.ends_with("example.net")
                || domain.ends_with(".test")
                || domain.ends_with(".invalid")
                || domain.ends_with(".example")
                || l.starts_with("noreply@")
                || l.starts_with("no-reply@")
                || l.contains("@users.noreply.github.com")
        }
        "assigned-secret" | "url-password" => placeholder(found),
        _ => placeholder(found) && kind != "private-key",
    }
}

/// Start and end only: enough to recognise it, not to use it.
pub fn mask(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 8 {
        return format!("{}…", chars.iter().take(2).collect::<String>());
    }
    let keep = (chars.len() / 6).clamp(2, 4);
    format!("{}…{}", chars[..keep].iter().collect::<String>(), chars[chars.len() - keep..].iter().collect::<String>())
}

/// The findings in `text`, in order.
pub fn scan(text: &str) -> Vec<Finding> {
    let text = if text.len() > MAX_TEXT { &text[..text.floor_char_boundary(MAX_TEXT)] } else { text };
    let line_of = |at: usize| text[..at].matches('\n').count() + 1;
    let mut out: Vec<(usize, Finding)> = vec![];
    let mut covered: Vec<(usize, usize)> = vec![];
    for r in RULES.iter() {
        for c in r.re.captures_iter(text) {
            let Some(m) = c.get(r.group) else { continue };
            let whole = c.get(0).unwrap();
            // A span already reported by a more specific rule.
            if covered.iter().any(|&(s, e)| whole.start() < e && s < whole.end()) {
                continue;
            }
            if ignorable(r.kind, m.as_str()) {
                continue;
            }
            covered.push((whole.start(), whole.end()));
            let excerpt = if r.kind == "private-key" { "-----BEGIN … PRIVATE KEY-----".into() } else { mask(m.as_str()) };
            out.push((m.start(), Finding { kind: r.kind, label: r.label, line: line_of(m.start()), excerpt }));
        }
    }
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(_, f)| f).take(MAX_FINDINGS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(t: &str) -> Vec<&'static str> {
        scan(t).into_iter().map(|f| f.kind).collect()
    }

    #[test]
    fn finds_tokens_and_keys() {
        let gh = format!("ghp_{}", "a1B2".repeat(9));
        assert_eq!(kinds(&format!("export GITHUB_TOKEN={gh}")), ["github-token"]);
        assert_eq!(kinds("AKIAIOSFODNN7EXAMPLQ in the config"), ["aws-key"]);
        assert_eq!(kinds("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n-----END OPENSSH PRIVATE KEY-----"), ["private-key"]);
        assert_eq!(kinds(&format!("key: sk-ant-api03-{}", "x9Y8".repeat(10))), ["anthropic-key"]);
        assert_eq!(kinds(&format!("hook https://hooks.slack.com/services/T000/B000/{}", "a".repeat(10) + "Z9q")), ["slack-webhook"]);
        assert_eq!(kinds("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"), ["jwt"]);
    }

    #[test]
    fn finds_passwords_and_private_places() {
        assert_eq!(kinds("DATABASE_URL=postgres://app:hunter2pass@db.prod:5432/app"), ["url-password"]);
        assert_eq!(kinds("password = \"Tr0ub4dor&3\""), ["assigned-secret"]);
        assert_eq!(kinds("curl http://10.13.0.10:11434/api/tags"), ["private-ip"]);
        assert_eq!(kinds("ssh build.corp then"), ["internal-host"]);
        assert_eq!(kinds("mail me at jane.doe@acme.io"), ["email"]);
    }

    #[test]
    fn leaves_placeholders_and_examples() {
        assert!(scan("password = YOUR_PASSWORD_HERE").is_empty());
        assert!(scan("api_key: ${API_KEY}").is_empty());
        assert!(scan("token = process.env.TOKEN").is_empty());
        assert!(scan("write to someone@example.com or bot@users.noreply.github.com").is_empty());
        assert!(scan("postgres://user:<password>@localhost/db").is_empty());
        assert!(scan("the 8.8.8.8 resolver and 127.0.0.1").is_empty());
        assert!(scan("A normal paragraph about Rust and GPUI.").is_empty());
    }

    #[test]
    fn findings_are_masked_with_lines() {
        let gh = format!("ghp_{}", "Q7w8".repeat(9));
        let f = &scan(&format!("intro\n\nToken: {gh}"))[0];
        assert_eq!(f.line, 3);
        assert!(!f.excerpt.contains(&gh[6..30]), "{}", f.excerpt);
        assert!(f.excerpt.starts_with("ghp") && f.excerpt.contains('…'));
        assert_eq!(mask("abc"), "ab…");
    }

    #[test]
    fn one_finding_per_span() {
        // The Discord webhook isn't also an "email" or a "password in a link".
        let t = format!("https://discord.com/api/webhooks/123456789012345678/{}", "AbC_-".repeat(8));
        assert_eq!(kinds(&t), ["discord-webhook"]);
    }
}
