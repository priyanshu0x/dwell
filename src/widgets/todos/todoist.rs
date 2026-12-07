//! Todoist, through its unified API v1 (`https://api.todoist.com/api/v1`,
//! bearer token). Used endpoints:
//!
//! - `GET /tasks` or `GET /tasks/filter?query=...`: active tasks, paginated
//!   as `{results, next_cursor}` with up to 200 per page.
//! - `POST /tasks/quick {text}`: add a task, parsing dates and `p1`..`p4`
//!   from the text the way Todoist's own quick add does.
//! - `POST /tasks/{id}/close` and `/reopen`: complete and undo (204).
//!
//! The REST v2 API is gone (HTTP 410). HTTP goes through the `Http` trait so
//! every request and failure path is testable without the network.

use super::model::{clamp_priority, Due, Task};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use serde::Deserialize;
use std::time::Duration;

const BASE: &str = "https://api.todoist.com/api/v1";
const PAGE_LIMIT: u32 = 200;
/// Five full pages: far more than a dashboard tile shows.
const MAX_PAGES: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(10);

/// One HTTP exchange: `(status, body)`, or a transport error message.
pub trait Http: Send + Sync {
    fn send(&self, method: &str, url: &str, token: &str, body: Option<&str>) -> Result<(u16, String), String>;
}

/// Why a request failed, in the terms the widget shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// 401/403: only a new token fixes it.
    Token,
    /// 400 on a filtered list: the filter query is wrong.
    Filter(String),
    /// Network down, timeouts, 5xx, 429, or an unreadable reply. Retrying helps.
    Offline(String),
    /// Anything else (the task is gone, the API moved). Retrying won't help.
    Refused(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::Token => "Todoist rejected the API token".to_string(),
            Failure::Filter(message) | Failure::Offline(message) | Failure::Refused(message) => message.clone(),
        }
    }
}

fn classify(status: u16, body: &str, filtered: bool) -> Failure {
    match status {
        401 | 403 => Failure::Token,
        400 if filtered => Failure::Filter(error_text(body).unwrap_or_else(|| "Todoist didn't accept the filter".to_string())),
        404 => Failure::Refused("Todoist no longer has that task".to_string()),
        410 => Failure::Refused("This Todoist API was retired; update Dwell".to_string()),
        429 => Failure::Offline("Todoist is rate-limiting requests".to_string()),
        500..=599 => Failure::Offline(format!("Todoist is having trouble (HTTP {status})")),
        _ => Failure::Refused(format!("Todoist answered HTTP {status}")),
    }
}

/// Todoist errors are JSON with an `error` string; show it when present.
fn error_text(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value.get("error").and_then(|error| error.as_str()).map(str::to_string)
}

/// ureq with the system TLS stack, as the weather widget uses.
pub struct Ureq {
    agent: ureq::Agent,
}

impl Ureq {
    pub fn new() -> Ureq {
        let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into();
        Ureq { agent }
    }
}

impl Http for Ureq {
    fn send(&self, method: &str, url: &str, token: &str, body: Option<&str>) -> Result<(u16, String), String> {
        let auth = format!("Bearer {token}");
        let response = match (method, body) {
            ("GET", _) => self.agent.get(url).header("Authorization", &auth).call(),
            ("POST", Some(body)) => self
                .agent
                .post(url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json")
                .send(body),
            ("POST", None) => self.agent.post(url).header("Authorization", &auth).send_empty(),
            _ => return Err(format!("unsupported method {method}")),
        };
        // Never include the request in the message: it carries the token.
        let mut response = response.map_err(|error| match error {
            ureq::Error::Timeout(_) => "Todoist didn't answer in time".to_string(),
            _ => "Can't reach Todoist".to_string(),
        })?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        Ok((status, text))
    }
}

/// All active tasks, or those matching a Todoist filter query.
pub fn list(http: &dyn Http, token: &str, filter: Option<&str>) -> Result<Vec<Task>, Failure> {
    let mut tasks = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut url = match filter {
            Some(query) => format!("{BASE}/tasks/filter?query={}&limit={PAGE_LIMIT}", encode(query)),
            None => format!("{BASE}/tasks?limit={PAGE_LIMIT}"),
        };
        if let Some(cursor) = &cursor {
            url.push_str(&format!("&cursor={}", encode(cursor)));
        }
        let (status, body) = http.send("GET", &url, token, None).map_err(Failure::Offline)?;
        if !(200..300).contains(&status) {
            return Err(classify(status, &body, filter.is_some()));
        }
        let page = parse_page(&body).map_err(Failure::Offline)?;
        tasks.extend(page.0);
        cursor = page.1;
        if cursor.is_none() {
            break;
        }
    }
    Ok(tasks)
}

pub fn quick_add(http: &dyn Http, token: &str, text: &str) -> Result<Task, Failure> {
    let body = serde_json::json!({ "text": text }).to_string();
    let (status, reply) = http.send("POST", &format!("{BASE}/tasks/quick"), token, Some(&body)).map_err(Failure::Offline)?;
    if !(200..300).contains(&status) {
        return Err(classify(status, &reply, false));
    }
    let wire: Wire = serde_json::from_str(&reply).map_err(|_| Failure::Offline("Todoist sent an unreadable reply".to_string()))?;
    Ok(wire.into_task())
}

pub fn close(http: &dyn Http, token: &str, id: &str) -> Result<(), Failure> {
    task_action(http, token, id, "close")
}

pub fn reopen(http: &dyn Http, token: &str, id: &str) -> Result<(), Failure> {
    task_action(http, token, id, "reopen")
}

fn task_action(http: &dyn Http, token: &str, id: &str, action: &str) -> Result<(), Failure> {
    // Ids come from Todoist; anything else would be a path injection.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(Failure::Refused("not a Todoist task id".to_string()));
    }
    let (status, body) = http.send("POST", &format!("{BASE}/tasks/{id}/{action}"), token, None).map_err(Failure::Offline)?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(classify(status, &body, false))
    }
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    results: Vec<Wire>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Wire {
    id: String,
    content: String,
    #[serde(default)]
    priority: Option<i64>,
    #[serde(default)]
    due: Option<WireDue>,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    child_order: i64,
    #[serde(default)]
    checked: bool,
    #[serde(default)]
    added_at: Option<String>,
}

/// `date` is `YYYY-MM-DD`, or a date-time for timed tasks: floating
/// (`2026-12-07T14:00:00`) or fixed to UTC (`...Z`). Older payloads put the
/// time in a separate `datetime`.
#[derive(Deserialize)]
struct WireDue {
    date: String,
    #[serde(default)]
    datetime: Option<String>,
}

impl WireDue {
    fn parse(&self) -> Option<Due> {
        let raw = self.datetime.as_deref().unwrap_or(&self.date);
        if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            return Some(Due { date, time: None });
        }
        let local = DateTime::parse_from_rfc3339(raw)
            .map(|at| at.with_timezone(&Local).naive_local())
            .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S"))
            .ok();
        match local {
            Some(at) => Some(Due { date: at.date(), time: Some(at.time()) }),
            // A malformed time still leaves the date.
            None => NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok().map(|date| Due { date, time: None }),
        }
    }
}

impl Wire {
    fn into_task(self) -> Task {
        // Todoist's convention for a task that can't be completed.
        let (title, note) = match self.content.strip_prefix("* ") {
            Some(rest) => (rest.to_string(), true),
            None => (self.content, false),
        };
        Task {
            due: self.due.as_ref().and_then(WireDue::parse),
            created_ms: self
                .added_at
                .as_deref()
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map_or(0, |at| at.timestamp_millis()),
            id: self.id,
            title,
            note,
            priority: clamp_priority(self.priority.unwrap_or(1)),
            parent_id: self.parent_id,
            done: self.checked,
            order: self.child_order,
            done_ms: None,
        }
    }
}

pub fn parse_page(body: &str) -> Result<(Vec<Task>, Option<String>), String> {
    let page: Page = serde_json::from_str(body).map_err(|_| "Todoist sent an unreadable task list".to_string())?;
    let cursor = page.next_cursor.filter(|cursor| !cursor.is_empty());
    Ok((page.results.into_iter().map(Wire::into_task).collect(), cursor))
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Replays canned replies in order and records every request.
    #[derive(Default)]
    pub struct Script {
        pub replies: Mutex<Vec<Result<(u16, String), String>>>,
        pub requests: Mutex<Vec<(String, String, Option<String>)>>,
    }

    impl Script {
        pub fn new(replies: Vec<Result<(u16, &str), &str>>) -> Script {
            let replies = replies
                .into_iter()
                .rev()
                .map(|reply| reply.map(|(status, body)| (status, body.to_string())).map_err(str::to_string))
                .collect();
            Script { replies: Mutex::new(replies), requests: Mutex::default() }
        }

        pub fn sent(&self) -> Vec<(String, String, Option<String>)> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Http for Script {
        fn send(&self, method: &str, url: &str, token: &str, body: Option<&str>) -> Result<(u16, String), String> {
            assert_eq!(token, "made-up-token");
            self.requests.lock().unwrap().push((method.to_string(), url.to_string(), body.map(str::to_string)));
            self.replies.lock().unwrap().pop().expect("an unexpected extra request")
        }
    }

    const TOKEN: &str = "made-up-token";

    /// Shaped like a real `GET /tasks` page (fields as observed live, values
    /// made up), including fields the widget ignores.
    pub const PAGE: &str = r#"{
      "results": [
        { "id": "6X7rM8997g3RQmvh", "user_id": "1", "project_id": "6Jf8VQXxpwv56VQ7", "section_id": null,
          "parent_id": null, "added_by_uid": "1", "assigned_by_uid": null, "responsible_uid": null,
          "labels": ["home"], "deadline": null, "duration": null, "checked": false, "is_deleted": false,
          "added_at": "2026-11-30T08:15:00.123456Z", "completed_at": null, "completed_by_uid": null,
          "updated_at": "2026-12-01T10:00:00Z", "due": { "date": "2026-12-07", "timezone": null,
          "string": "today", "lang": "en", "is_recurring": false },
          "priority": 4, "child_order": 3, "content": "Renew the [library card](https://example.com/card)",
          "description": "", "note_count": 0, "day_order": -1, "is_collapsed": false, "order_key": "a0",
          "completed_count": 0, "postponed_count": 0 },
        { "id": "6X7rfFVPjhvv84XG", "parent_id": "6X7rM8997g3RQmvh", "content": "Find the old card",
          "priority": 1, "child_order": 1, "checked": false, "due": null, "added_at": null }
      ],
      "next_cursor": "abc.def"
    }"#;

    #[test]
    fn a_page_parses_into_tasks() {
        let (tasks, cursor) = parse_page(PAGE).unwrap();
        assert_eq!(cursor.as_deref(), Some("abc.def"));
        assert_eq!(tasks.len(), 2);
        let first = &tasks[0];
        assert_eq!((first.id.as_str(), first.priority, first.order), ("6X7rM8997g3RQmvh", 4, 3));
        assert_eq!(first.due, Some(Due { date: NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(), time: None }));
        assert_eq!(first.created_ms, 1_796_026_500_123);
        assert_eq!(tasks[1].parent_id.as_deref(), Some("6X7rM8997g3RQmvh"));
        assert_eq!((tasks[1].due, tasks[1].created_ms), (None, 0));
    }

    #[test]
    fn star_prefixed_content_is_an_uncompletable_note() {
        let (tasks, _) = parse_page(r#"{"results":[{"id":"n","content":"* Heading for the list"},{"id":"t","content":"*bold* start"}]}"#).unwrap();
        assert_eq!((tasks[0].title.as_str(), tasks[0].note), ("Heading for the list", true));
        assert_eq!((tasks[1].title.as_str(), tasks[1].note), ("*bold* start", false));
    }

    #[test]
    fn timed_due_dates() {
        let due = |date: &str, datetime: Option<&str>| WireDue { date: date.into(), datetime: datetime.map(Into::into) }.parse();
        let floating = due("2026-12-07T14:30:00", None).unwrap();
        assert_eq!(floating.time, chrono::NaiveTime::from_hms_opt(14, 30, 0));
        let fixed = due("2026-12-07T14:30:00Z", None).unwrap();
        let expected = DateTime::parse_from_rfc3339("2026-12-07T14:30:00Z").unwrap().with_timezone(&Local).naive_local();
        assert_eq!((fixed.date, fixed.time), (expected.date(), Some(expected.time())));
        assert_eq!(due("2026-12-07", Some("2026-12-07T09:00:00")).unwrap().time, chrono::NaiveTime::from_hms_opt(9, 0, 0));
        assert_eq!(due("2026-12-07Tgarbage", None).unwrap().time, None);
        assert_eq!(due("never", None), None);
    }

    #[test]
    fn listing_follows_cursors() {
        let second = r#"{ "results": [ { "id": "z", "content": "Last one" } ], "next_cursor": null }"#;
        let http = Script::new(vec![Ok((200, PAGE)), Ok((200, second))]);
        let tasks = list(&http, TOKEN, None).unwrap();
        assert_eq!(tasks.len(), 3);
        let sent = http.sent();
        assert_eq!(sent[0].1, "https://api.todoist.com/api/v1/tasks?limit=200");
        assert_eq!(sent[1].1, "https://api.todoist.com/api/v1/tasks?limit=200&cursor=abc.def");
        assert!(sent.iter().all(|(method, _, body)| method == "GET" && body.is_none()));
    }

    #[test]
    fn filtered_listing_encodes_the_query() {
        let http = Script::new(vec![Ok((200, r#"{"results":[],"next_cursor":null}"#))]);
        list(&http, TOKEN, Some("today | overdue")).unwrap();
        assert_eq!(http.sent()[0].1, "https://api.todoist.com/api/v1/tasks/filter?query=today%20%7C%20overdue&limit=200");
    }

    #[test]
    fn failures_are_classified() {
        let run = |reply: Result<(u16, &str), &str>, filter: Option<&str>| list(&Script::new(vec![reply]), TOKEN, filter).unwrap_err();
        assert_eq!(run(Ok((401, "")), None), Failure::Token);
        assert_eq!(run(Ok((403, "")), None), Failure::Token);
        assert_eq!(run(Ok((400, r#"{"error":"Invalid filter"}"#)), Some("#")), Failure::Filter("Invalid filter".into()));
        assert!(matches!(run(Ok((503, "")), None), Failure::Offline(m) if m.contains("503")));
        assert!(matches!(run(Ok((429, "")), None), Failure::Offline(_)));
        assert!(matches!(run(Ok((410, "")), None), Failure::Refused(m) if m.contains("retired")));
        assert!(matches!(run(Err("Can't reach Todoist"), None), Failure::Offline(m) if m == "Can't reach Todoist"));
        assert!(matches!(run(Ok((200, "<html>")), None), Failure::Offline(m) if m.contains("unreadable")));
    }

    #[test]
    fn quick_add_posts_the_text_and_returns_the_task() {
        let reply = r#"{ "id": "n1", "content": "Call Sam", "priority": 3, "child_order": 9,
            "due": { "date": "2026-12-08", "string": "tomorrow", "lang": "en", "is_recurring": false } }"#;
        let http = Script::new(vec![Ok((200, reply))]);
        let task = quick_add(&http, TOKEN, "Call Sam tomorrow p2").unwrap();
        assert_eq!((task.id.as_str(), task.title.as_str(), task.priority), ("n1", "Call Sam", 3));
        let sent = http.sent();
        assert_eq!(sent[0].0, "POST");
        assert_eq!(sent[0].1, "https://api.todoist.com/api/v1/tasks/quick");
        let body: serde_json::Value = serde_json::from_str(sent[0].2.as_deref().unwrap()).unwrap();
        assert_eq!(body, serde_json::json!({ "text": "Call Sam tomorrow p2" }));
        assert_eq!(quick_add(&Script::new(vec![Ok((401, ""))]), TOKEN, "x").unwrap_err(), Failure::Token);
    }

    #[test]
    fn close_and_reopen_hit_their_endpoints() {
        let http = Script::new(vec![Ok((204, "")), Ok((204, ""))]);
        close(&http, TOKEN, "6X7rM8997g3RQmvh").unwrap();
        reopen(&http, TOKEN, "6X7rM8997g3RQmvh").unwrap();
        let sent = http.sent();
        assert_eq!(sent[0], ("POST".into(), "https://api.todoist.com/api/v1/tasks/6X7rM8997g3RQmvh/close".into(), None));
        assert_eq!(sent[1].1, "https://api.todoist.com/api/v1/tasks/6X7rM8997g3RQmvh/reopen");
        assert!(matches!(close(&Script::new(vec![Ok((404, ""))]), TOKEN, "gone"), Err(Failure::Refused(_))));
        // Never sent: not an id Todoist would issue.
        assert!(close(&Script::new(vec![]), TOKEN, "../projects").is_err());
    }
}
