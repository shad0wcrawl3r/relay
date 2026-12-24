//! Buffer's GraphQL queries, as internal/buffer/posts.go and dashboard.go,
//! returning the JSON Go's types marshal to. Post text and idea content
//! are the user's writing: logs carry IDs and counts only.

use jiff::Timestamp;
use serde_json::{Value, json};

use crate::client::{Client, Error};

const CHANNEL_FIELDS: &str = "id name displayName service avatar descriptor isQueuePaused isDisconnected isLocked timezone externalLink organizationId
	postingSchedule { day paused times } postingGoal { goal sentCount scheduledCount status }";

const POST_FIELDS: &str =
    "id text status dueAt sentAt createdAt channelId channelService externalLink allowedActions
	error { message supportUrl } tags { name color } assets { thumbnail type } author { name }";

/// Buffer's post states, in the order the tab shows them.
pub const POST_STATUSES: &[&str] = &[
    "scheduled",
    "needs_approval",
    "draft",
    "sent",
    "error",
    "sending",
];

const PAGE_SIZE: i64 = 25;

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn other(e: impl Into<String>) -> Error {
    Error::Other(e.into())
}

fn refusal(message: &str, fallback: &str) -> Error {
    if message.is_empty() {
        other(fallback)
    } else {
        other(format!("Buffer: {message}"))
    }
}

/// A Buffer time: UTC with milliseconds.
pub fn buffer_time(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A post as Go's buffer.Post marshals it.
pub fn post(r: &Value) -> Value {
    let images: Vec<Value> = arr(r, "assets")
        .iter()
        .map(|a| s(a, "thumbnail"))
        .filter(|t| !t.is_empty())
        .map(Value::from)
        .collect();
    let err = r.get("error").filter(|e| !e.is_null());
    json!({
        "id": s(r, "id"), "text": s(r, "text"), "status": s(r, "status"), "dueAt": s(r, "dueAt"), "sentAt": s(r, "sentAt"),
        "createdAt": s(r, "createdAt"), "channelId": s(r, "channelId"), "channelService": s(r, "channelService"),
        "externalLink": s(r, "externalLink"), "actions": arr(r, "allowedActions"),
        "error": err.map(|e| s(e, "message")).unwrap_or_default(), "errorHelp": err.map(|e| s(e, "supportUrl")).unwrap_or_default(),
        "tags": arr(r, "tags").iter().map(|t| json!({"name": s(t, "name"), "color": s(t, "color")})).collect::<Vec<_>>(),
        "images": images, "author": r.get("author").map(|a| s(a, "name")).unwrap_or_default(),
    })
}

fn channel(c: &Value) -> Value {
    let mut c = c.clone();
    if c.get("postingSchedule").is_none_or(Value::is_null) {
        c["postingSchedule"] = json!([]);
    }
    if c.get("postingGoal").is_none() {
        c["postingGoal"] = Value::Null;
    }
    c
}

fn idea(r: &Value) -> Value {
    let content = r.get("content").cloned().unwrap_or(Value::Null);
    json!({
        "id": s(r, "id"), "groupId": s(r, "groupId"), "title": s(&content, "title"), "text": s(&content, "text"),
        "services": arr(&content, "services"), "createdAt": r.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
    })
}

/// What's next first for the queue, newest first for everything else.
pub fn post_sort(statuses: &[String]) -> Value {
    let upcoming = !statuses.is_empty()
        && statuses
            .iter()
            .all(|s| matches!(s.as_str(), "scheduled" | "needs_approval" | "sending"));
    if upcoming {
        json!([{"field": "dueAt", "direction": "asc"}])
    } else if statuses.iter().any(|s| s == "draft") {
        json!([{"field": "createdAt", "direction": "desc"}])
    } else {
        json!([{"field": "dueAt", "direction": "desc"}, {"field": "createdAt", "direction": "desc"}])
    }
}

/// When a post should go out.
#[derive(Clone, Debug, PartialEq)]
pub enum Timing {
    Queue,
    Draft,
    Schedule(Timestamp),
}

impl Timing {
    pub fn parse(kind: &str, due: Option<Timestamp>) -> Result<Timing, String> {
        match (kind, due) {
            ("queue", _) => Ok(Timing::Queue),
            ("draft", _) => Ok(Timing::Draft),
            ("schedule", Some(t)) => Ok(Timing::Schedule(t)),
            ("schedule", None) => Err("pick a time in the future".into()),
            _ => Err(format!("unknown timing {kind:?}")),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Timing::Queue => "queue",
            Timing::Draft => "draft",
            Timing::Schedule(_) => "schedule",
        }
    }
}

impl Client {
    /// The signed-in account and its organizations.
    pub fn account(&self) -> Result<Value, Error> {
        let d = self.query("query { account { name email organizations { id name channelCount limits { channels scheduledPosts ideas tags } } } }", Value::Null)?;
        let a = d.get("account").cloned().unwrap_or(Value::Null);
        Ok(
            json!({"name": s(&a, "name"), "email": s(&a, "email"), "organizations": arr(&a, "organizations")}),
        )
    }

    /// The channels of these organizations (Organization JSON).
    pub fn channels_in(&self, orgs: &[Value]) -> Result<Vec<Value>, Error> {
        let mut out = vec![];
        for org in orgs {
            let q = format!(
                "query Channels($org: OrganizationId!) {{ channels(input: {{ organizationId: $org }}) {{ {CHANNEL_FIELDS} }} }}"
            );
            let d = self.query(&q, json!({"org": s(org, "id")}))?;
            out.extend(arr(&d, "channels").iter().map(channel));
        }
        (self.log)(
            "debug",
            &format!("{} channels in {} organizations", out.len(), orgs.len()),
        );
        Ok(out)
    }

    /// Every channel on the account.
    pub fn channels(&self) -> Result<Vec<Value>, Error> {
        let a = self.account()?;
        self.channels_in(&arr(&a, "organizations"))
    }

    /// Sends one post to one channel and returns its ID.
    pub fn create_post(
        &self,
        channel_id: &str,
        text: &str,
        timing: &Timing,
    ) -> Result<String, Error> {
        if channel_id.is_empty() {
            return Err(other("choose a channel"));
        }
        if text.trim().is_empty() {
            return Err(other("the post is empty"));
        }
        // As Go: the input inline, strings quoted as JSON (GraphQL's escapes
        // are a subset of JSON's), enum values bare.
        let quote = |v: &str| Value::from(v).to_string();
        let mut input = format!(
            "text: {}, channelId: {}, schedulingType: automatic",
            quote(text),
            quote(channel_id)
        );
        match timing {
            Timing::Queue => input += ", mode: addToQueue",
            Timing::Draft => input += ", mode: addToQueue, saveToDraft: true",
            Timing::Schedule(t) => {
                if *t <= Timestamp::now() {
                    return Err(other("pick a time in the future"));
                }
                input += &format!(
                    ", mode: customScheduled, dueAt: {}",
                    quote(&buffer_time(*t))
                );
            }
        }
        let d = self.query(
            &format!("mutation {{ createPost(input: {{ {input} }}) {{ ... on PostActionSuccess {{ post {{ id }} }} ... on MutationError {{ message }} }} }}"),
            Value::Null,
        )?;
        let r = &d["createPost"];
        let id = r.get("post").map(|p| s(p, "id")).unwrap_or_default();
        if id.is_empty() {
            (self.log)(
                "warn",
                &format!("post refused for channel {channel_id} ({})", timing.name()),
            );
            return Err(refusal(&s(r, "message"), "Buffer didn't confirm the post"));
        }
        (self.log)(
            "info",
            &format!(
                "post {id} created on {channel_id} ({}, {} chars)",
                timing.name(),
                text.chars().count()
            ),
        );
        Ok(id)
    }

    /// One page of an organization's posts.
    pub fn posts(
        &self,
        org: &str,
        statuses: &[String],
        channels: &[String],
        after: &str,
    ) -> Result<Value, Error> {
        if org.is_empty() {
            return Err(other("choose a Buffer organization"));
        }
        if let Some(bad) = statuses
            .iter()
            .find(|s| !POST_STATUSES.contains(&s.as_str()))
        {
            return Err(other(format!("unknown post status {bad:?}")));
        }
        let mut filter = json!({});
        if !statuses.is_empty() {
            filter["status"] = json!(statuses);
        }
        if !channels.is_empty() {
            filter["channelIds"] = json!(channels);
        }
        let mut vars = json!({"first": PAGE_SIZE, "input": {"organizationId": org, "filter": filter, "sort": post_sort(statuses)}});
        if !after.is_empty() {
            vars["after"] = json!(after);
        }
        let q = format!(
            "query Posts($input: PostsInput!, $first: Int, $after: String) {{ posts(input: $input, first: $first, after: $after) {{ edges {{ node {{ {POST_FIELDS} }} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let d = self.query(&q, vars)?;
        let posts: Vec<Value> = arr(&d["posts"], "edges")
            .iter()
            .map(|e| post(&e["node"]))
            .collect();
        let info = &d["posts"]["pageInfo"];
        (self.log)("debug", &format!("{} posts loaded", posts.len()));
        Ok(
            json!({"posts": posts, "cursor": s(info, "endCursor"), "more": info.get("hasNextPage").and_then(Value::as_bool).unwrap_or(false)}),
        )
    }

    /// One post; None when Buffer no longer has it.
    pub fn post(&self, id: &str) -> Result<Option<Value>, Error> {
        if id.is_empty() {
            return Err(other("no post to load"));
        }
        let q =
            format!("query Post($input: PostInput!) {{ post(input: $input) {{ {POST_FIELDS} }} }}");
        match self.query(&q, json!({"input": {"id": id}})) {
            Err(e) if e.to_string().to_lowercase().contains("not found") => Ok(None),
            Err(e) => Err(e),
            Ok(d) => Ok(d.get("post").filter(|p| !p.is_null()).map(post)),
        }
    }

    pub fn delete_post(&self, id: &str) -> Result<(), Error> {
        if id.is_empty() {
            return Err(other("no post to delete"));
        }
        let d = self.query(
            "mutation DeletePost($input: DeletePostInput!) { deletePost(input: $input) { ... on DeletePostSuccess { id } ... on VoidMutationError { message } } }",
            json!({"input": {"id": id}}),
        )?;
        if s(&d["deletePost"], "id").is_empty() {
            return Err(refusal(
                &s(&d["deletePost"], "message"),
                "Buffer didn't confirm the delete",
            ));
        }
        (self.log)("info", &format!("post {id} deleted"));
        Ok(())
    }

    /// Changes a post's text and, with `due`, its time; returns it as Buffer has it.
    pub fn edit_post(&self, id: &str, text: &str, due: Option<Timestamp>) -> Result<Value, Error> {
        if id.is_empty() {
            return Err(other("no post to edit"));
        }
        if text.trim().is_empty() {
            return Err(other("the post is empty"));
        }
        let mut input = json!({"id": id, "text": text});
        if let Some(t) = due {
            if t <= Timestamp::now() {
                return Err(other("pick a time in the future"));
            }
            input["mode"] = json!("customScheduled");
            input["schedulingType"] = json!("automatic");
            input["dueAt"] = json!(buffer_time(t));
        }
        let q = format!(
            "mutation EditPost($input: EditPostInput!) {{ editPost(input: $input) {{ ... on PostActionSuccess {{ post {{ {POST_FIELDS} }} }} ... on MutationError {{ message }} }} }}"
        );
        let d = self.query(&q, json!({"input": input}))?;
        let r = &d["editPost"];
        match r.get("post").filter(|p| !p.is_null()) {
            Some(p) => {
                (self.log)(
                    "info",
                    &format!(
                        "post {id} edited ({} chars, rescheduled: {})",
                        text.chars().count(),
                        due.is_some()
                    ),
                );
                Ok(post(p))
            }
            None => Err(refusal(&s(r, "message"), "Buffer didn't confirm the edit")),
        }
    }

    /// A page of ideas, with the idea groups on the first page.
    pub fn ideas(&self, org: &str, after: &str) -> Result<Value, Error> {
        if org.is_empty() {
            return Err(other("choose a Buffer organization"));
        }
        let mut vars = json!({"first": PAGE_SIZE, "input": {"organizationId": org}});
        let mut decl = "$input: IdeasInput!, $first: Int, $after: String".to_string();
        let mut groups = "";
        if after.is_empty() {
            groups = " ideaGroups(input: { organizationId: $org }) { id name isLocked }";
            vars["org"] = json!(org);
            decl += ", $org: ID!";
        } else {
            vars["after"] = json!(after);
        }
        let q = format!(
            "query Ideas({decl}) {{ ideas(input: $input, first: $first, after: $after) {{ edges {{ node {{ id groupId createdAt content {{ title text services }} }} }} pageInfo {{ hasNextPage endCursor }} }}{groups} }}"
        );
        let d = self.query(&q, vars)?;
        let ideas: Vec<Value> = arr(&d["ideas"], "edges")
            .iter()
            .map(|e| idea(&e["node"]))
            .collect();
        let info = &d["ideas"]["pageInfo"];
        Ok(json!({
            "ideas": ideas, "groups": arr(&d, "ideaGroups"), "cursor": s(info, "endCursor"),
            "more": info.get("hasNextPage").and_then(Value::as_bool).unwrap_or(false),
        }))
    }

    /// Saves an idea (NewIdea JSON) and returns it.
    pub fn create_idea(&self, n: &Value) -> Result<Value, Error> {
        let org = s(n, "organizationId");
        if org.is_empty() {
            return Err(other("choose a Buffer organization"));
        }
        let (title, text) = (
            s(n, "title").trim().to_string(),
            s(n, "text").trim().to_string(),
        );
        if title.is_empty() && text.is_empty() {
            return Err(other("the idea is empty"));
        }
        let mut content = json!({"text": text});
        if !title.is_empty() {
            content["title"] = json!(title);
        }
        let mut input = json!({"organizationId": org, "content": content});
        if !s(n, "groupId").is_empty() {
            input["group"] = json!({"groupId": s(n, "groupId")});
        }
        const F: &str = "id groupId createdAt content { title text services }";
        let q = format!(
            "mutation CreateIdea($input: CreateIdeaInput!) {{ createIdea(input: $input) {{ ... on Idea {{ {F} }} ... on IdeaResponse {{ idea {{ {F} }} }} ... on MutationError {{ message }} }} }}"
        );
        let d = self.query(&q, json!({"input": input}))?;
        let r = &d["createIdea"];
        let got = r.get("idea").filter(|i| !i.is_null()).unwrap_or(r);
        if s(got, "id").is_empty() {
            return Err(refusal(&s(r, "message"), "Buffer didn't confirm the idea"));
        }
        (self.log)("info", &format!("idea {} created", s(got, "id")));
        Ok(idea(got))
    }
}

/// How many posts one `post_metrics` call asks about.
pub const MAX_METRICS_POSTS: usize = 50;

/// Buffer refused metrics to this sign-in: only a personal key gets them.
pub const ERR_NO_INSIGHTS: &str = "Buffer doesn't share post metrics with this sign-in";

/// Whether an error means the sign-in may not read metrics.
pub fn refused_insights(e: &Error) -> bool {
    if matches!(e, Error::RateLimited(_) | Error::NotConnected) {
        return false;
    }
    let m = e.to_string().to_lowercase();
    [
        "scope",
        "insight",
        "permission",
        "forbidden",
        "not authorized",
        "unauthorized",
        "access",
        "http 403",
    ]
    .iter()
    .any(|w| m.contains(w))
}

impl Client {
    /// Metrics of every post in `ids`, by Buffer ID (PostMetrics JSON),
    /// asking about [`MAX_METRICS_POSTS`] per query. `key` is the personal
    /// API key, or empty for the sign-in.
    pub fn post_metrics(
        &self,
        key: &str,
        ids: &[String],
    ) -> Result<serde_json::Map<String, Value>, Error> {
        let mut out = serde_json::Map::new();
        for batch in ids.chunks(MAX_METRICS_POSTS) {
            out.extend(self.post_metrics_batch(key, batch)?);
        }
        Ok(out)
    }

    /// Metrics of up to [`MAX_METRICS_POSTS`] posts in one query.
    fn post_metrics_batch(
        &self,
        key: &str,
        ids: &[String],
    ) -> Result<serde_json::Map<String, Value>, Error> {
        let mut out = serde_json::Map::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let decl: Vec<String> = (0..ids.len())
            .map(|i| format!("$in{i}: PostInput!"))
            .collect();
        let body: String = (0..ids.len()).map(|i| format!(" p{i}: post(input: $in{i}) {{ id metrics {{ type name value unit }} metricsUpdatedAt }}")).collect();
        let q = format!("query Metrics({}) {{{body} }}", decl.join(", "));
        let vars: serde_json::Map<String, Value> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (format!("in{i}"), json!({"id": id})))
            .collect();
        let r = if key.is_empty() {
            self.query(&q, Value::Object(vars))
        } else {
            self.query_with_key(key, &q, Value::Object(vars))
        };
        let data = match r {
            Ok(d) => d,
            Err(e) if e.only_not_found() => match e {
                Error::Query { data, .. } => data,
                _ => unreachable!(),
            },
            Err(e) if key.is_empty() && refused_insights(&e) => {
                return Err(Error::Other(ERR_NO_INSIGHTS.into()));
            }
            Err(e) => return Err(e),
        };
        for (i, id) in ids.iter().enumerate() {
            let row = data.get(format!("p{i}")).filter(|r| !r.is_null());
            out.insert(
                id.clone(),
                match row {
                    None => json!({"metrics": null, "updatedAt": null, "found": false}),
                    Some(r) => json!({"metrics": r.get("metrics").cloned().unwrap_or(Value::Null), "updatedAt": r.get("metricsUpdatedAt").cloned().unwrap_or(Value::Null), "found": true}),
                },
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posts_flatten_like_go() {
        let raw = json!({"id": "p", "text": "t", "allowedActions": null, "error": {"message": "boom", "supportUrl": "u"},
            "assets": [{"thumbnail": "a.png"}, {"thumbnail": ""}], "author": {"name": "Me"}, "tags": [{"name": "n", "color": "c"}]});
        let p = post(&raw);
        assert_eq!(p["error"], "boom");
        assert_eq!(p["errorHelp"], "u");
        assert_eq!(p["images"], json!(["a.png"]));
        assert_eq!(p["actions"], json!([]));
        assert_eq!(p["author"], "Me");
        assert_eq!(post(&json!({"error": null}))["error"], "");
    }

    #[test]
    fn sorts_and_times() {
        assert_eq!(post_sort(&["scheduled".into()])[0]["direction"], "asc");
        assert_eq!(
            post_sort(&["draft".into(), "sent".into()])[0]["field"],
            "createdAt"
        );
        assert_eq!(post_sort(&[]).as_array().unwrap().len(), 2);
        assert_eq!(
            buffer_time("2026-12-13T10:00:00.5Z".parse().unwrap()),
            "2026-12-13T10:00:00.500Z"
        );
        assert_eq!(
            Timing::parse("schedule", None).unwrap_err(),
            "pick a time in the future"
        );
    }
}
