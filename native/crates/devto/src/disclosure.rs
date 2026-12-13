//! AI-use disclosure, as Go's disclosure.go: the post keeps the user's
//! choice and it's sent as Forem's `ai_disclosure_level`, so the body stays
//! as written. Lines Relay used to append are still taken off bodies from
//! Dev.to, and read as the level when the article doesn't say.

pub const NONE: &str = "none";
pub const ASSISTED: &str = "assisted";
pub const GENERATED: &str = "generated";

/// Forem's level for Relay's; empty is "none".
pub fn devto_level(level: &str) -> &'static str {
    match level {
        ASSISTED => "some_ai",
        GENERATED => "fully_autonomous",
        _ => "no_ai",
    }
}

/// Relay's level for Forem's, or "" when the article doesn't say.
pub fn relay_level(devto: &str) -> &'static str {
    match devto {
        "no_ai" => NONE,
        "some_ai" => ASSISTED,
        "fully_autonomous" => GENERATED,
        _ => "",
    }
}

const LEGACY: [(&str, &str); 2] =
    [(ASSISTED, "*This post was written with the help of AI.*"), (GENERATED, "*This post was generated with AI.*")];

/// Takes a line Relay used to add off the end of a body, and says which
/// level it was ("" when there was none).
pub fn split(body: &str) -> (String, &'static str) {
    let trimmed = body.trim_end_matches([' ', '\t', '\r', '\n']);
    for (level, line) in LEGACY {
        if let Some(rest) = trimmed.strip_suffix(line) {
            let rest = rest.trim_end_matches([' ', '\t', '\r', '\n']);
            let rest = if rest.is_empty() { String::new() } else { format!("{rest}\n") };
            return (rest, level);
        }
    }
    (body.to_string(), "")
}

/// A Dev.to article's body and AI level as Relay keeps them; the level is
/// "" when Dev.to doesn't say.
pub fn remote_body(body: &str, devto: &str) -> (String, &'static str) {
    let (body, line) = split(body);
    match relay_level(devto) {
        "" => (body, line),
        level => (body, level),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(devto_level(""), "no_ai");
        assert_eq!(devto_level(ASSISTED), "some_ai");
        assert_eq!(devto_level("junk"), "no_ai");
        assert_eq!(relay_level("fully_autonomous"), GENERATED);
        assert_eq!(relay_level("not_disclosed"), "");
    }

    #[test]
    fn old_lines_come_off() {
        let (b, l) = split("Text.\n\n*This post was written with the help of AI.*\n");
        assert_eq!((b.as_str(), l), ("Text.\n", ASSISTED));
        assert_eq!(split("Plain.\n"), ("Plain.\n".to_string(), ""));
        // Dev.to's own marker wins over an old line.
        assert_eq!(remote_body("T\n*This post was generated with AI.*", "some_ai"), ("T\n".to_string(), ASSISTED));
        assert_eq!(remote_body("T\n*This post was generated with AI.*", "not_disclosed"), ("T\n".to_string(), GENERATED));
    }
}
