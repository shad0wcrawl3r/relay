//! Buffer content items for planning, as internal/buffer/plan.go, served to
//! the Plane plugin as the `buffer-planning` capability. Buffer marks the
//! whole content item API Experimental, so every query is kept here. Card
//! text is the user's writing: logs carry IDs and counts only.

use jiff::civil::Date;
use serde_json::{Value, json};

use crate::client::{Client, Error};

const CONTENT_ITEM_FIELDS: &str = "id title targetDate createdAt allowedActions tags { id name color isLocked }
	body { __typename ... on DraftContent { text aiAssisted assets { id } } ... on PostContent { posts { id status text dueAt } } }";

/// A board load: 5 pages of Buffer's 100-item maximum.
const MAX_CONTENT_ITEMS: usize = 500;

pub const ERR_NOT_DRAFT: &str = "this card already has posts in Buffer, so it can't move between columns any more";
pub const ERR_HAS_ASSETS: &str = "this card's draft has attachments; move it in Buffer so they aren't lost";

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn other(e: impl Into<String>) -> Error {
    Error::Other(e.into())
}

fn refusal(message: &str, fallback: &str) -> Error {
    if message.is_empty() { other(fallback) } else { other(format!("Buffer: {message}")) }
}

fn tag(t: &Value) -> Value {
    json!({"id": s(t, "id"), "name": s(t, "name"), "color": s(t, "color"), "isLocked": t["isLocked"].as_bool().unwrap_or(false)})
}

/// A content item as Go's buffer.ContentItem marshals it.
pub fn content_item(r: &Value) -> Value {
    let body = &r["body"];
    let tags: Vec<Value> = r["tags"].as_array().into_iter().flatten().map(tag).collect();
    let can_delete = r["allowedActions"].as_array().into_iter().flatten().any(|a| a == "deleteContentItem");
    let (draft, posts) = if body["__typename"] == "DraftContent" {
        let has_assets = body["assets"].as_array().is_some_and(|a| !a.is_empty());
        (json!({"text": s(body, "text"), "aiAssisted": body["aiAssisted"].as_bool().unwrap_or(false), "hasAssets": has_assets}), Value::Null)
    } else {
        let posts: Vec<Value> = body["posts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| json!({"id": s(p, "id"), "status": s(p, "status"), "text": s(p, "text"), "dueAt": s(p, "dueAt")}))
            .collect();
        (Value::Null, json!(posts))
    };
    json!({
        "id": s(r, "id"), "title": s(r, "title"), "targetDate": s(r, "targetDate"), "createdAt": s(r, "createdAt"),
        "tags": tags, "canDelete": can_delete, "draft": draft, "posts": posts,
    })
}

/// YYYY-MM-DD as the DateTime Buffer wants, at noon UTC so the day doesn't
/// shift in any time zone Buffer shows it in.
pub fn date_time(day: &str) -> Option<String> {
    let d: Date = day.trim().parse().ok()?;
    Some(format!("{d}T12:00:00Z"))
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

impl Client {
    /// An organization's content items, by target date.
    pub fn content_items(&self, org: &str) -> Result<Vec<Value>, Error> {
        if org.is_empty() {
            return Err(other("choose a Buffer organization"));
        }
        let q = format!(
            "query ContentItems($input: ContentItemsInput!, $first: Int, $after: String) {{
			contentItems(input: $input, first: $first, after: $after) {{ edges {{ node {{ {CONTENT_ITEM_FIELDS} }} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let mut out = Vec::new();
        let mut after = String::new();
        while out.len() < MAX_CONTENT_ITEMS {
            let mut vars = json!({
                "input": {"organizationId": org, "sort": [{"field": "targetDate", "direction": "asc"}, {"field": "createdAt", "direction": "desc"}]},
                "first": 100,
            });
            if !after.is_empty() {
                vars["after"] = json!(after);
            }
            let d = self.query(&q, vars)?;
            let c = &d["contentItems"];
            out.extend(c["edges"].as_array().into_iter().flatten().map(|e| content_item(&e["node"])));
            let info = &c["pageInfo"];
            after = s(info, "endCursor");
            if !info["hasNextPage"].as_bool().unwrap_or(false) || after.is_empty() {
                break;
            }
        }
        (self.log)("debug", &format!("{} content items loaded", out.len()));
        Ok(out)
    }

    /// An organization's tags.
    pub fn tags(&self, org: &str) -> Result<Vec<Value>, Error> {
        if org.is_empty() {
            return Err(other("choose a Buffer organization"));
        }
        let q = "query Tags($input: TagsInput!, $first: Int, $after: String) {
			tagsV2(input: $input, first: $first, after: $after) { edges { node { id name color isLocked } } pageInfo { hasNextPage endCursor } } }";
        let mut out = Vec::new();
        let mut after = String::new();
        for _ in 0..10 {
            let mut vars = json!({"input": {"organizationId": org}, "first": 100});
            if !after.is_empty() {
                vars["after"] = json!(after);
            }
            let d = self.query(q, vars)?;
            let t = &d["tagsV2"];
            out.extend(t["edges"].as_array().into_iter().flatten().map(|e| tag(&e["node"])));
            after = s(&t["pageInfo"], "endCursor");
            if !t["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) || after.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    /// Adds a tag to the organization; color is "#RRGGBB".
    pub fn create_tag(&self, org: &str, name: &str, color: &str) -> Result<Value, Error> {
        let q = "mutation CreateTag($input: CreateTagInput!) {
		createTag(input: $input) { ... on TagActionSuccess { tag { id name color isLocked } } ... on MutationError { message } } }";
        let d = self.query(q, json!({"input": {"organizationId": org, "tag": {"name": name, "color": color}}}))?;
        let r = &d["createTag"];
        match r.get("tag").filter(|t| t.is_object()) {
            Some(t) => {
                (self.log)("info", "tag created");
                Ok(tag(t))
            }
            None => Err(refusal(&s(r, "message"), &format!("Buffer didn't create the tag {name}"))),
        }
    }

    /// Creates a content item holding a channel-less draft. Buffer needs
    /// draft text, so a card with only a title uses it as the text.
    /// `n`: {organizationId, title, text, tagIds, targetDate}.
    pub fn create_content_item(&self, n: &Value) -> Result<Value, Error> {
        let (title, mut text) = (s(n, "title").trim().to_string(), s(n, "text").trim().to_string());
        if title.is_empty() && text.is_empty() {
            return Err(other("the card is empty"));
        }
        if text.is_empty() {
            text = title.clone();
        }
        let mut input = json!({
            "organizationId": s(n, "organizationId"),
            "draft": {"text": text, "aiAssisted": false, "assets": []},
            "tagIds": strings(&n["tagIds"]),
        });
        if !title.is_empty() {
            input["title"] = json!(title);
        }
        if let Some(d) = date_time(&s(n, "targetDate")) {
            input["targetDate"] = json!(d);
        }
        let q = format!(
            "mutation CreateContentItemDraft($input: CreateContentItemDraftInput!) {{
		createContentItemDraft(input: $input) {{ ... on CreateContentItemDraftSuccess {{ contentItem {{ {CONTENT_ITEM_FIELDS} }} }} ... on MutationError {{ message }} }} }}"
        );
        let d = self.query(&q, json!({"input": input}))?;
        let r = &d["createContentItemDraft"];
        match r.get("contentItem").filter(|c| c.is_object()) {
            Some(c) => {
                (self.log)("info", &format!("content item {} created", s(c, "id")));
                Ok(content_item(c))
            }
            None => Err(refusal(&s(r, "message"), "Buffer didn't create the card")),
        }
    }

    /// Retitles or redates a content item. `e`: {id, title?, targetDate?};
    /// a field left out is left alone, an empty targetDate clears it.
    pub fn edit_content_item(&self, e: &Value) -> Result<(), Error> {
        let mut input = json!({"id": s(e, "id")});
        if let Some(t) = e.get("title").and_then(Value::as_str) {
            input["title"] = json!(t.trim());
        }
        if let Some(d) = e.get("targetDate").and_then(Value::as_str) {
            input["targetDate"] = date_time(d).map_or(Value::Null, Value::from);
        }
        let q = "mutation UpdateContentItem($input: UpdateContentItemInput!) {
		updateContentItem(input: $input) { ... on UpdateContentItemSuccess { contentItem { id } } ... on MutationError { message } } }";
        let d = self.query(q, json!({"input": input}))?;
        let r = &d["updateContentItem"];
        if r["contentItem"].is_object() {
            Ok(())
        } else {
            Err(refusal(&s(r, "message"), "Buffer didn't update the card"))
        }
    }

    /// Replaces a draft content item's tags. Buffer only takes tags with the
    /// full draft, so the draft goes back unchanged.
    pub fn set_content_item_tags(&self, item: &Value, tag_ids: &[String]) -> Result<(), Error> {
        let draft = &item["draft"];
        if !draft.is_object() {
            return Err(other(ERR_NOT_DRAFT));
        }
        if draft["hasAssets"].as_bool().unwrap_or(false) {
            return Err(other(ERR_HAS_ASSETS));
        }
        let input = json!({
            "id": s(item, "id"),
            "draft": {"text": s(draft, "text"), "aiAssisted": draft["aiAssisted"].as_bool().unwrap_or(false), "assets": []},
            "tagIds": tag_ids,
        });
        let q = "mutation UpdateContentItemDraft($input: UpdateContentItemDraftInput!) {
		updateContentItemDraft(input: $input) { ... on UpdateContentItemDraftSuccess { contentItem { id } } ... on MutationError { message } } }";
        let d = self.query(q, json!({"input": input}))?;
        let r = &d["updateContentItemDraft"];
        if r["contentItem"].is_object() {
            Ok(())
        } else {
            Err(refusal(&s(r, "message"), "Buffer didn't move the card"))
        }
    }

    /// A `buffer-planning` capability call from the Plane plugin.
    pub fn planning(&self, method: &str, args: &[Value]) -> Result<Value, String> {
        let a = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        let text = |i: usize| a(i).as_str().unwrap_or("").to_string();
        match method {
            "Connected" => Ok(json!(self.connected())),
            "Organizations" => Ok(self.account()?["organizations"].clone()),
            "ContentItems" => Ok(json!(self.content_items(&text(0))?)),
            "Tags" => Ok(json!(self.tags(&text(0))?)),
            "CreateTag" => Ok(self.create_tag(&text(0), &text(1), &text(2))?),
            "CreateContentItem" => Ok(self.create_content_item(&a(0))?),
            "EditContentItem" => self.edit_content_item(&a(0)).map(|_| Value::Null).map_err(String::from),
            "SetContentItemTags" => self.set_content_item_tags(&a(0), &strings(&a(1))).map(|_| Value::Null).map_err(String::from),
            _ => Err(format!("buffer-planning.{method} isn't offered")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_items_as_go_marshals_them() {
        let draft = content_item(&json!({
            "id": "c1", "title": null, "targetDate": "2026-12-20T12:00:00Z", "createdAt": "x",
            "allowedActions": ["deleteContentItem"], "tags": [{"id": "t", "name": "Relay: Ready", "color": "#3b82f6"}],
            "body": {"__typename": "DraftContent", "text": "Hi", "aiAssisted": true, "assets": [{"id": "a"}]}
        }));
        assert_eq!(draft["title"], "");
        assert_eq!(draft["canDelete"], true);
        assert_eq!(draft["draft"], json!({"text": "Hi", "aiAssisted": true, "hasAssets": true}));
        assert_eq!(draft["posts"], Value::Null);
        assert_eq!(draft["tags"][0]["isLocked"], false);
        let posted = content_item(&json!({"id": "c2", "body": {"__typename": "PostContent", "posts": [{"id": "p", "status": "sent", "text": "t", "dueAt": "d"}]}}));
        assert_eq!(posted["draft"], Value::Null);
        assert_eq!(posted["posts"][0]["status"], "sent");
        assert_eq!(posted["tags"], json!([]));
        assert_eq!(date_time("2026-12-20"), Some("2026-12-20T12:00:00Z".into()));
        assert_eq!(date_time(""), None);
        assert_eq!(date_time("soon"), None);
    }
}
