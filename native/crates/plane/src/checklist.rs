//! Checklists in item descriptions, as internal/plane/checklist.go. Plane's
//! editor stores one as
//!
//! `<ul data-type="taskList"><li data-checked="false" data-type="taskItem">…</li></ul>`
//!
//! Relay ticks an item by re-reading the description from Plane and
//! flipping only that item's `data-checked`, so nothing else in it can be
//! lost and an edit made in Plane meanwhile isn't overwritten.

use std::sync::OnceLock;

use regex::Regex;

pub const ERR_NO_TASK: &str = "that checklist item isn't in the description any more; reload the item";

fn task_item_tag() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"<li\b[^>]*\bdata-type="taskItem"[^>]*>"#).unwrap())
}

fn checked_attr() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"\bdata-checked="(?:true|false)""#).unwrap())
}

/// `html` with the index-th checklist item (0-based, in document order)
/// ticked or not.
pub fn set_task(html: &str, index: i64, checked: bool) -> Result<String, String> {
    let locs: Vec<_> = task_item_tag().find_iter(html).collect();
    let Some(m) = usize::try_from(index).ok().and_then(|i| locs.get(i)) else {
        return Err(ERR_NO_TASK.into());
    };
    let tag = m.as_str();
    let val = if checked { r#"data-checked="true""# } else { r#"data-checked="false""# };
    let next = if checked_attr().is_match(tag) {
        checked_attr().replace_all(tag, val).into_owned()
    } else {
        format!("{} {val}>", &tag[..tag.len() - 1])
    };
    Ok(format!("{}{next}{}", &html[..m.start()], &html[m.end()..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_only_that_item() {
        let html = r#"<p>@<span data-id="u1">me</span></p><ul data-type="taskList"><li data-checked="false" data-type="taskItem"><p>a</p></li><li data-type="taskItem" data-checked="true"><p>b</p></li><li data-type="taskItem"><p>c</p></li></ul>"#;
        let a = set_task(html, 0, true).unwrap();
        assert_eq!(a, html.replacen(r#"data-checked="false""#, r#"data-checked="true""#, 1));
        let b = set_task(html, 1, false).unwrap();
        assert!(b.contains(r#"<li data-type="taskItem" data-checked="false"><p>b</p>"#), "{b}");
        let c = set_task(html, 2, true).unwrap();
        assert!(c.contains(r#"<li data-type="taskItem" data-checked="true"><p>c</p>"#), "{c}");
        assert!(c.starts_with(r#"<p>@<span data-id="u1">me</span></p>"#));
        assert_eq!(set_task(html, 3, true).unwrap_err(), ERR_NO_TASK);
        assert_eq!(set_task(html, -1, true).unwrap_err(), ERR_NO_TASK);
        assert_eq!(set_task("<p>none</p>", 0, true).unwrap_err(), ERR_NO_TASK);
    }
}
