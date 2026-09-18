//! Shortcut backend, talking to the REST API v3.
//!
//! Endpoint choices are driven by what the published API can actually do:
//!
//! * Listing uses `POST /stories/search` ("Query Stories"), whose filters are
//!   all attribute-based, so a whole listing is one request. It answers with
//!   `StorySlim`, which carries everything a listing shows and omits comment
//!   bodies — exactly the right shape.
//! * Showing one issue uses `GET /stories/{id}`, which returns the full story
//!   *with its comments inline*, so a detail view is also one request.
//!
//! There is deliberately no batch fetch by id: the API has no such filter, and
//! the one command that would want it (annotating every locally-linked item at
//! once) isn't implemented.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::backend::{Backend, ListFilter, RemoteComment, RemoteTicket, TicketStatus};
use crate::backend::token_of;
use crate::config::BackendConfig;

const API_ROOT: &str = "https://api.app.shortcut.com/api/v3";
const TIMEOUT: Duration = Duration::from_secs(30);

pub struct Shortcut {
    token: String,
    agent: ureq::Agent,
}

impl Shortcut {
    pub fn new(alias: &str, cfg: &BackendConfig) -> Result<Shortcut, String> {
        let token = token_of(alias, cfg)?;
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .build()
            .into();
        Ok(Shortcut { token, agent })
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let mut res = self
            .agent
            .get(&format!("{API_ROOT}{path}"))
            .header("Shortcut-Token", &self.token)
            .call()
            .map_err(|e| explain(e, path))?;
        res.body_mut()
            .read_json()
            .map_err(|e| format!("could not read the response from {path}: {e}"))
    }

    fn post<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T, String> {
        let mut res = self
            .agent
            .post(&format!("{API_ROOT}{path}"))
            .header("Shortcut-Token", &self.token)
            .send_json(body)
            .map_err(|e| explain(e, path))?;
        res.body_mut()
            .read_json()
            .map_err(|e| format!("could not read the response from {path}: {e}"))
    }

    /// Display names for comment authors, which the story reports only as
    /// member UUIDs.
    ///
    /// Fetched as one `GET /members` rather than one request per author, and
    /// only when a story actually has comments — an unattributed thread is
    /// worth a request, but an empty one isn't.
    fn member_names(&self) -> HashMap<String, String> {
        let members: Vec<Member> = match self.get("/members") {
            Ok(m) => m,
            // Names are a nicety; a story is still worth showing without them.
            Err(_) => return HashMap::new(),
        };
        members
            .into_iter()
            .map(|m| (m.id, m.profile.name.unwrap_or_default()))
            .filter(|(_, name)| !name.is_empty())
            .collect()
    }
}

impl Backend for Shortcut {
    fn list(&self, filter: &ListFilter) -> Result<Vec<RemoteTicket>, String> {
        let mut body = serde_json::Map::new();
        if !filter.states.is_empty() {
            body.insert("workflow_state_types".into(), filter.states.clone().into());
        }
        if let Some(kind) = &filter.kind {
            body.insert("story_type".into(), kind.clone().into());
        }
        if let Some(label) = &filter.label {
            body.insert("label_name".into(), label.clone().into());
        }

        let stories: Vec<Story> = self.post("/stories/search", body.into())?;
        Ok(stories.into_iter().map(Story::into_ticket).collect())
    }

    fn show(&self, id: &str) -> Result<RemoteTicket, String> {
        // Reject non-numeric ids here rather than sending a URL that can only
        // 404, so the error names the real problem.
        if id.parse::<u64>().is_err() {
            return Err(format!("'{id}' is not a Shortcut story id (expected a number)"));
        }
        let story: Story = self.get(&format!("/stories/{id}"))?;
        let mut ticket = story.into_ticket();
        if !ticket.comments.is_empty() {
            let names = self.member_names();
            for c in &mut ticket.comments {
                c.author = c.author.as_ref().and_then(|id| names.get(id).cloned());
            }
        }
        Ok(ticket)
    }
}

/// Turn a transport or status error into something that names the fix.
fn explain(e: ureq::Error, path: &str) -> String {
    match e {
        ureq::Error::StatusCode(401) | ureq::Error::StatusCode(403) => {
            "Shortcut rejected the API token (401/403). Check the value of the \
             environment variable named by `bugs config backend list`."
                .to_string()
        }
        ureq::Error::StatusCode(404) => format!("Shortcut has no resource at {path} (404)"),
        ureq::Error::StatusCode(429) => {
            "Shortcut rate limit exceeded (429); the API allows 200 requests per minute"
                .to_string()
        }
        ureq::Error::StatusCode(code) => format!("Shortcut returned HTTP {code} for {path}"),
        other => format!("could not reach Shortcut ({path}): {other}"),
    }
}

// ---------------------------------------------------------------------------
// Wire types. Only the fields we display are named; everything else in the
// (large) story payload is ignored, so new API fields can't break parsing.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Story {
    id: u64,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    story_type: Option<String>,
    #[serde(default)]
    app_url: Option<String>,
    #[serde(default)]
    started: bool,
    #[serde(default)]
    completed: bool,
    #[serde(default)]
    labels: Vec<Label>,
    /// Present on `GET /stories/{id}`, absent from listing results.
    #[serde(default)]
    comments: Vec<Comment>,
}

impl Story {
    fn into_ticket(self) -> RemoteTicket {
        // `completed` and `started` are derived by Shortcut from the story's
        // workflow state, which is why this mapping needs no workspace
        // configuration — unlike setting a state, which would.
        let status = match (self.completed, self.started) {
            (true, _) => TicketStatus::Done,
            (false, true) => TicketStatus::Started,
            (false, false) => TicketStatus::Unstarted,
        };
        RemoteTicket {
            id: self.id.to_string(),
            title: self.name,
            description: self.description.unwrap_or_default(),
            status,
            kind: self.story_type,
            url: self.app_url,
            labels: self.labels.into_iter().map(|l| l.name).collect(),
            comments: self
                .comments
                .into_iter()
                .filter(|c| !c.deleted)
                .map(Comment::into_remote)
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
struct Comment {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    author_id: Option<String>,
    #[serde(default)]
    created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    deleted: bool,
}

impl Comment {
    fn into_remote(self) -> RemoteComment {
        RemoteComment {
            // Carries the raw member id; `show` swaps it for a display name.
            author: self.author_id,
            timestamp: self.created_at,
            body: self.text.unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
struct Member {
    id: String,
    profile: Profile,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(default)]
    name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn story(json: &str) -> RemoteTicket {
        serde_json::from_str::<Story>(json).unwrap().into_ticket()
    }

    /// The whole reason status is readable without configuration: Shortcut
    /// derives these two booleans from the workspace's own workflow states.
    #[test]
    fn status_comes_from_the_derived_booleans() {
        let base = r#"{"id":1,"name":"x","started":%s,"completed":%s}"#;
        let cases = [
            ("false", "false", TicketStatus::Unstarted),
            ("true", "false", TicketStatus::Started),
            ("true", "true", TicketStatus::Done),
            // Completed without started still reads as done.
            ("false", "true", TicketStatus::Done),
        ];
        for (started, completed, want) in cases {
            let json = base.replacen("%s", started, 1).replacen("%s", completed, 1);
            assert_eq!(story(&json).status, want, "started={started} completed={completed}");
        }
    }

    /// Listing results have no `comments` key at all; a detail fetch does.
    /// Both must parse, since the same struct reads both shapes.
    #[test]
    fn parses_listing_and_detail_shapes() {
        let slim = story(r#"{"id":4821,"name":"Loader drops a frame","app_url":"https://x/story/4821"}"#);
        assert_eq!(slim.id, "4821");
        assert_eq!(slim.url.as_deref(), Some("https://x/story/4821"));
        assert!(slim.comments.is_empty(), "a listing carries no thread");

        let full = story(
            r#"{"id":4821,"name":"n","description":"d","story_type":"bug",
                "labels":[{"name":"sev0"},{"name":"loader"}],
                "comments":[{"text":"hello","author_id":"abc","created_at":"2026-01-02T03:04:05Z"}]}"#,
        );
        assert_eq!(full.kind.as_deref(), Some("bug"));
        assert_eq!(full.labels, ["sev0", "loader"]);
        assert_eq!(full.comments.len(), 1);
        assert_eq!(full.comments[0].body, "hello");
        assert_eq!(full.comments[0].author.as_deref(), Some("abc"));
    }

    /// Deleted comments come back in the payload as tombstones; showing them
    /// as blank entries would be worse than leaving them out.
    #[test]
    fn deleted_comments_are_dropped() {
        let t = story(
            r#"{"id":1,"name":"n","comments":[
                 {"text":"kept"},
                 {"text":null,"deleted":true}]}"#,
        );
        assert_eq!(t.comments.len(), 1);
        assert_eq!(t.comments[0].body, "kept");
    }

    /// The payload is large and grows; unknown fields must not break parsing.
    #[test]
    fn unknown_fields_are_ignored() {
        let t = story(
            r#"{"id":7,"name":"n","some_new_field":{"nested":true},
                "estimate":3,"owner_ids":["a"],"custom_fields":[]}"#,
        );
        assert_eq!(t.id, "7");
    }
}
