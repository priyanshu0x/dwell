//! Todoist, through its unified API v1 (`https://api.todoist.com/api/v1`,
//! bearer token). Used endpoints:
//!
//! - `POST /sync` with `sync_token` and `resource_types=["items","projects"]`:
//!   the whole active list once (`sync_token=*`), then only what changed
//!   since the last token. This is how the list stays current: Todoist
//!   documents no push channel a desktop client can use (webhooks need a
//!   public HTTPS endpoint and an OAuth app; the user object's
//!   `websocket_url` has no documented protocol).
//! - `GET /tasks/filter?query=...`: the tasks matching a filter query, which
//!   only the server can evaluate. Paginated as `{results, next_cursor}`.
//! - `POST /tasks/quick {text}`: add a task, parsing dates and `p1`..`p4`.
//! - `POST /tasks/{id}/close` and `/reopen`: complete and undo (204).
//! - `POST /sync` with an `item_update` command: edit title, description,
//!   priority and due date (the documented way to clear a date, `due: null`).
//! - `DELETE /tasks/{id}`: delete (204). Todoist has no undelete, so the
//!   widget delays this until its Undo window has passed.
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
const TIMEOUT: Duration = Duration::from_secs(15);

/// A request body and how it is encoded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Body<'a> {
    Json(&'a str),
    /// `application/x-www-form-urlencoded`, already encoded.
    Form(&'a str),
}

/// One HTTP exchange: `(status, body)`, or a transport error message.
pub trait Http: Send + Sync {
    fn send(&self, method: &str, url: &str, token: &str, body: Option<Body>) -> Result<(u16, String), String>;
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
        _ => Failure::Refused(error_text(body).unwrap_or_else(|| format!("Todoist answered HTTP {status}"))),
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
    fn send(&self, method: &str, url: &str, token: &str, body: Option<Body>) -> Result<(u16, String), String> {
        let auth = format!("Bearer {token}");
        let response = match (method, body) {
            ("GET", _) => self.agent.get(url).header("Authorization", &auth).call(),
            ("DELETE", _) => self.agent.delete(url).header("Authorization", &auth).call(),
            ("POST", Some(Body::Json(body))) => {
                self.agent.post(url).header("Authorization", &auth).header("Content-Type", "application/json").send(body)
            }
            ("POST", Some(Body::Form(body))) => self
                .agent
                .post(url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/x-www-form-urlencoded")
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
        let text = response.body_mut().with_config().limit(32 * 1024 * 1024).read_to_string().unwrap_or_default();
        Ok((status, text))
    }
}

/// The tasks matching a Todoist filter query.
pub fn list(http: &dyn Http, token: &str, filter: &str) -> Result<Vec<Task>, Failure> {
    let mut tasks = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut url = format!("{BASE}/tasks/filter?query={}&limit={PAGE_LIMIT}", encode(filter));
        if let Some(cursor) = &cursor {
            url.push_str(&format!("&cursor={}", encode(cursor)));
        }
        let (status, body) = http.send("GET", &url, token, None).map_err(Failure::Offline)?;
        if !(200..300).contains(&status) {
            return Err(classify(status, &body, true));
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

/// A project as far as ordering goes.
#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub order: i64,
    #[serde(default)]
    pub inbox: bool,
}

/// One answer of the Sync API.
#[derive(Debug, Default)]
pub struct Delta {
    /// The whole active list (first sync, or the server chose to resend it).
    pub full: bool,
    pub token: String,
    /// Open tasks, new or changed.
    pub tasks: Vec<Task>,
    /// Tasks completed or deleted since the last token.
    pub gone: Vec<String>,
    pub projects: Vec<Project>,
    pub projects_gone: Vec<String>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        !self.full && self.tasks.is_empty() && self.gone.is_empty() && self.projects.is_empty() && self.projects_gone.is_empty()
    }
}

/// Reads what changed since `sync_token` (`"*"` for everything).
pub fn sync(http: &dyn Http, token: &str, sync_token: &str) -> Result<Delta, Failure> {
    let form = format!("sync_token={}&resource_types={}", encode(sync_token), encode(r#"["items","projects"]"#));
    let (status, body) = http.send("POST", &format!("{BASE}/sync"), token, Some(Body::Form(&form))).map_err(Failure::Offline)?;
    if !(200..300).contains(&status) {
        return Err(classify(status, &body, false));
    }
    parse_sync(&body).map_err(Failure::Offline)
}

pub fn parse_sync(body: &str) -> Result<Delta, String> {
    #[derive(Deserialize)]
    struct Reply {
        sync_token: String,
        #[serde(default)]
        full_sync: bool,
        #[serde(default)]
        items: Vec<Wire>,
        #[serde(default)]
        projects: Vec<WireProject>,
    }
    #[derive(Deserialize)]
    struct WireProject {
        id: String,
        #[serde(default)]
        parent_id: Option<String>,
        #[serde(default)]
        child_order: i64,
        #[serde(default)]
        inbox_project: bool,
        #[serde(default)]
        is_deleted: bool,
        #[serde(default)]
        is_archived: bool,
    }
    let reply: Reply = serde_json::from_str(body).map_err(|_| "Todoist sent an unreadable task list".to_string())?;
    let mut delta = Delta { full: reply.full_sync, token: reply.sync_token, ..Delta::default() };
    for item in reply.items {
        if item.checked || item.is_deleted {
            delta.gone.push(item.id);
        } else {
            delta.tasks.push(item.into_task());
        }
    }
    for project in reply.projects {
        if project.is_deleted || project.is_archived {
            delta.projects_gone.push(project.id);
        } else {
            delta.projects.push(Project {
                id: project.id,
                parent_id: project.parent_id,
                order: project.child_order,
                inbox: project.inbox_project,
            });
        }
    }
    Ok(delta)
}

/// Sidebar position of every project: the inbox first, then the tree in
/// order, children right after their parent.
pub fn project_ranks(projects: &[Project]) -> std::collections::HashMap<String, i64> {
    let mut ranks = std::collections::HashMap::new();
    let known = |id: &Option<String>| id.as_ref().is_some_and(|id| projects.iter().any(|project| project.id == *id));
    fn visit(
        parent: Option<&str>,
        projects: &[Project],
        roots: &[&Project],
        ranks: &mut std::collections::HashMap<String, i64>,
    ) {
        let mut children: Vec<&Project> = match parent {
            None => roots.to_vec(),
            Some(parent) => projects.iter().filter(|project| project.parent_id.as_deref() == Some(parent)).collect(),
        };
        children.sort_by_key(|project| (!project.inbox, project.order));
        for project in children {
            // A malformed parent cycle can't loop forever: each id is ranked once.
            if ranks.contains_key(&project.id) {
                continue;
            }
            ranks.insert(project.id.clone(), ranks.len() as i64 + 1);
            visit(Some(&project.id), projects, roots, ranks);
        }
    }
    let roots: Vec<&Project> = projects.iter().filter(|project| !known(&project.parent_id)).collect();
    visit(None, projects, &roots, &mut ranks);
    ranks
}

pub fn quick_add(http: &dyn Http, token: &str, text: &str) -> Result<Task, Failure> {
    let body = serde_json::json!({ "text": text }).to_string();
    let (status, reply) =
        http.send("POST", &format!("{BASE}/tasks/quick"), token, Some(Body::Json(&body))).map_err(Failure::Offline)?;
    if !(200..300).contains(&status) {
        return Err(classify(status, &reply, false));
    }
    let wire: Wire = serde_json::from_str(&reply).map_err(|_| Failure::Offline("Todoist sent an unreadable reply".to_string()))?;
    Ok(wire.into_task())
}

pub fn close(http: &dyn Http, token: &str, id: &str) -> Result<(), Failure> {
    task_action(http, token, id, "POST", "/close")
}

pub fn reopen(http: &dyn Http, token: &str, id: &str) -> Result<(), Failure> {
    task_action(http, token, id, "POST", "/reopen")
}

/// Deletes for good: Todoist has no undelete. Its subtasks go with it.
pub fn delete(http: &dyn Http, token: &str, id: &str) -> Result<(), Failure> {
    task_action(http, token, id, "DELETE", "")
}

/// Ids come from Todoist; anything else would be a path injection.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn task_action(http: &dyn Http, token: &str, id: &str, method: &str, action: &str) -> Result<(), Failure> {
    if !valid_id(id) {
        return Err(Failure::Refused("not a Todoist task id".to_string()));
    }
    let (status, body) = http.send(method, &format!("{BASE}/tasks/{id}{action}"), token, None).map_err(Failure::Offline)?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(classify(status, &body, false))
    }
}

/// Fields to change; `None` leaves a field as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    /// Raw content, Markdown and the "* " note prefix included.
    pub content: Option<String>,
    pub description: Option<String>,
    pub priority: Option<u8>,
    /// `Some(None)` removes the due date.
    pub due: Option<Option<Due>>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        *self == Changes::default()
    }
}

/// Edits a task with the Sync API's `item_update` command.
pub fn update(http: &dyn Http, token: &str, id: &str, changes: &Changes) -> Result<(), Failure> {
    if !valid_id(id) {
        return Err(Failure::Refused("not a Todoist task id".to_string()));
    }
    let mut args = serde_json::Map::new();
    args.insert("id".into(), id.into());
    if let Some(content) = &changes.content {
        args.insert("content".into(), content.as_str().into());
    }
    if let Some(description) = &changes.description {
        args.insert("description".into(), description.as_str().into());
    }
    if let Some(priority) = changes.priority {
        args.insert("priority".into(), priority.into());
    }
    if let Some(due) = changes.due {
        // A date object makes a full-day or floating date (local wall time).
        let value = match due {
            None => serde_json::Value::Null,
            Some(Due { date, time: None }) => serde_json::json!({ "date": date.format("%Y-%m-%d").to_string() }),
            Some(Due { date, time: Some(time) }) => serde_json::json!({ "date": date.and_time(time).format("%Y-%m-%dT%H:%M:%S").to_string() }),
        };
        args.insert("due".into(), value);
    }
    let uuid = command_uuid();
    let commands = serde_json::json!([{ "type": "item_update", "uuid": uuid, "args": args }]).to_string();
    let form = format!("commands={}", encode(&commands));
    let (status, body) = http.send("POST", &format!("{BASE}/sync"), token, Some(Body::Form(&form))).map_err(Failure::Offline)?;
    if !(200..300).contains(&status) {
        return Err(classify(status, &body, false));
    }
    command_result(&body, &uuid)
}

/// A command's outcome is in `sync_status[uuid]`: `"ok"` or an error object
/// with its own `http_code`.
fn command_result(body: &str, uuid: &str) -> Result<(), Failure> {
    let reply: serde_json::Value =
        serde_json::from_str(body).map_err(|_| Failure::Offline("Todoist sent an unreadable reply".to_string()))?;
    match reply.get("sync_status").and_then(|status| status.get(uuid)) {
        Some(serde_json::Value::String(ok)) if ok == "ok" => Ok(()),
        Some(error) => {
            let code = error.get("http_code").and_then(serde_json::Value::as_u64).unwrap_or(400) as u16;
            let text = error.get("error").and_then(serde_json::Value::as_str).unwrap_or("Todoist refused the change");
            Err(classify(code, &serde_json::json!({ "error": text }).to_string(), false))
        }
        None => Err(Failure::Offline("Todoist didn't confirm the change".to_string())),
    }
}

/// A random version-4 UUID, as Sync commands need one each. Seeded from the
/// standard library's per-process random hasher keys and the clock.
fn command_uuid() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut words = [0u64; 2];
    for (index, word) in words.iter_mut().enumerate() {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_nanos()));
        hasher.write_usize(index);
        *word = hasher.finish();
    }
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
    let hex: String = bytes
        .iter()
        .enumerate()
        .map(|(at, byte)| match at {
            6 => 0x40 | (byte & 0x0F),
            8 => 0x80 | (byte & 0x3F),
            _ => *byte,
        })
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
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
    #[serde(default)]
    content: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    priority: Option<i64>,
    #[serde(default)]
    due: Option<WireDue>,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    child_order: i64,
    #[serde(default)]
    checked: bool,
    #[serde(default)]
    is_deleted: bool,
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
    #[serde(default)]
    is_recurring: bool,
    #[serde(default)]
    string: Option<String>,
}

impl WireDue {
    fn parse(&self) -> Option<Due> {
        let raw = self.datetime.as_deref().unwrap_or(&self.date);
        if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            return Some(Due { date, time: None });
        }
        let local = DateTime::parse_from_rfc3339(raw)
            .map(|at| at.with_timezone(&Local).naive_local())
            .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f"))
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
        let repeat = self.due.as_ref().filter(|due| due.is_recurring).map(|due| due.string.clone().unwrap_or_else(|| "repeats".to_string()));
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
            description: self.description.unwrap_or_default(),
            repeat,
            project_id: self.project_id,
            project_order: 0,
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

    /// Replays canned replies in order and records every request as
    /// `(method, url, body)`.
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
        fn send(&self, method: &str, url: &str, token: &str, body: Option<Body>) -> Result<(u16, String), String> {
            assert_eq!(token, "made-up-token");
            let body = body.map(|body| match body {
                Body::Json(text) => text.to_string(),
                Body::Form(text) => format!("form:{text}"),
            });
            self.requests.lock().unwrap().push((method.to_string(), url.to_string(), body));
            self.replies.lock().unwrap().pop().expect("an unexpected extra request")
        }
    }

    const TOKEN: &str = "made-up-token";

    /// Decodes a form body the way a server would, for assertions.
    pub fn form_field(body: &str, name: &str) -> Option<String> {
        let body = body.strip_prefix("form:")?;
        body.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| {
                let bytes = value.as_bytes();
                let mut out = Vec::new();
                let mut at = 0;
                while at < bytes.len() {
                    if bytes[at] == b'%' {
                        out.push(u8::from_str_radix(std::str::from_utf8(&bytes[at + 1..at + 3]).unwrap(), 16).unwrap());
                        at += 3;
                    } else {
                        out.push(bytes[at]);
                        at += 1;
                    }
                }
                String::from_utf8(out).unwrap()
            })
        })
    }

    /// Shaped like a real `GET /tasks/filter` page (fields as observed live,
    /// values made up), including fields the widget ignores.
    pub const PAGE: &str = r#"{
      "results": [
        { "id": "6X7rM8997g3RQmvh", "user_id": "1", "project_id": "6Jf8VQXxpwv56VQ7", "section_id": null,
          "parent_id": null, "added_by_uid": "1", "assigned_by_uid": null, "responsible_uid": null,
          "labels": ["home"], "deadline": null, "duration": null, "checked": false, "is_deleted": false,
          "added_at": "2026-11-30T08:15:00.123456Z", "completed_at": null, "completed_by_uid": null,
          "updated_at": "2026-12-01T10:00:00Z", "due": { "date": "2026-12-07", "timezone": null,
          "string": "today", "lang": "en", "is_recurring": false },
          "priority": 4, "child_order": 3, "content": "Renew the [library card](https://example.com/card)",
          "description": "Bring the old one", "note_count": 0, "day_order": -1, "is_collapsed": false, "order_key": "a0",
          "completed_count": 0, "postponed_count": 0 },
        { "id": "6X7rfFVPjhvv84XG", "parent_id": "6X7rM8997g3RQmvh", "content": "Find the old card",
          "priority": 1, "child_order": 1, "checked": false, "due": null, "added_at": null }
      ],
      "next_cursor": "abc.def"
    }"#;

    /// A first sync, shaped like the live reply to
    /// `resource_types=["items","projects"]` (keys as observed, values made up).
    pub const FULL_SYNC: &str = r#"{
      "full_sync": true, "full_sync_date_utc": "2026-12-07T09:00:00Z", "sync_status": {}, "temp_id_mapping": {},
      "sync_token": "token-1",
      "items": [
        { "id": "t1", "project_id": "p2", "content": "Water the ferns", "description": "", "priority": 1,
          "child_order": 2, "checked": false, "is_deleted": false, "parent_id": null, "due": null,
          "added_at": "2026-12-01T08:00:00Z", "labels": [], "section_id": null, "day_order": -1 },
        { "id": "t2", "project_id": "p1", "content": "Pay rent", "description": "Transfer before noon",
          "priority": 4, "child_order": 5, "checked": false, "is_deleted": false, "parent_id": null,
          "due": { "date": "2026-12-07", "timezone": null, "string": "every 7th", "lang": "en", "is_recurring": true } }
      ],
      "projects": [
        { "id": "p1", "name": "Inbox", "child_order": 0, "inbox_project": true, "parent_id": null, "is_deleted": false, "is_archived": false },
        { "id": "p2", "name": "Home", "child_order": 1, "parent_id": null, "is_deleted": false, "is_archived": false }
      ]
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
        assert_eq!(first.description, "Bring the old one");
        assert_eq!(first.project_id.as_deref(), Some("6Jf8VQXxpwv56VQ7"));
        assert_eq!(first.repeat, None);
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
        let due = |date: &str, datetime: Option<&str>| {
            WireDue { date: date.into(), datetime: datetime.map(Into::into), is_recurring: false, string: None }.parse()
        };
        let floating = due("2026-12-07T14:30:00", None).unwrap();
        assert_eq!(floating.time, chrono::NaiveTime::from_hms_opt(14, 30, 0));
        // The Sync API writes microseconds.
        assert_eq!(due("2026-12-07T14:30:00.000000", None).unwrap().time, chrono::NaiveTime::from_hms_opt(14, 30, 0));
        let fixed = due("2026-12-07T14:30:00Z", None).unwrap();
        let expected = DateTime::parse_from_rfc3339("2026-12-07T14:30:00Z").unwrap().with_timezone(&Local).naive_local();
        assert_eq!((fixed.date, fixed.time), (expected.date(), Some(expected.time())));
        assert_eq!(due("2026-12-07", Some("2026-12-07T09:00:00")).unwrap().time, chrono::NaiveTime::from_hms_opt(9, 0, 0));
        assert_eq!(due("2026-12-07Tgarbage", None).unwrap().time, None);
        assert_eq!(due("never", None), None);
    }

    #[test]
    fn filtered_listing_encodes_the_query_and_follows_cursors() {
        let second = r#"{ "results": [ { "id": "z", "content": "Last one" } ], "next_cursor": null }"#;
        let http = Script::new(vec![Ok((200, PAGE)), Ok((200, second))]);
        let tasks = list(&http, TOKEN, "today | overdue").unwrap();
        assert_eq!(tasks.len(), 3);
        let sent = http.sent();
        assert_eq!(sent[0].1, "https://api.todoist.com/api/v1/tasks/filter?query=today%20%7C%20overdue&limit=200");
        assert_eq!(sent[1].1, "https://api.todoist.com/api/v1/tasks/filter?query=today%20%7C%20overdue&limit=200&cursor=abc.def");
        assert!(sent.iter().all(|(method, _, body)| method == "GET" && body.is_none()));
    }

    #[test]
    fn failures_are_classified() {
        let run = |reply: Result<(u16, &str), &str>| list(&Script::new(vec![reply]), TOKEN, "#Home").unwrap_err();
        assert_eq!(run(Ok((401, ""))), Failure::Token);
        assert_eq!(run(Ok((403, ""))), Failure::Token);
        assert_eq!(run(Ok((400, r#"{"error":"Invalid filter"}"#))), Failure::Filter("Invalid filter".into()));
        assert!(matches!(run(Ok((503, ""))), Failure::Offline(m) if m.contains("503")));
        assert!(matches!(run(Ok((429, ""))), Failure::Offline(_)));
        assert!(matches!(run(Ok((410, ""))), Failure::Refused(m) if m.contains("retired")));
        assert!(matches!(run(Err("Can't reach Todoist")), Failure::Offline(m) if m == "Can't reach Todoist"));
        assert!(matches!(run(Ok((200, "<html>"))), Failure::Offline(m) if m.contains("unreadable")));
        // Sync failures use the same terms.
        assert_eq!(sync(&Script::new(vec![Ok((401, ""))]), TOKEN, "*").unwrap_err(), Failure::Token);
        assert!(matches!(sync(&Script::new(vec![Err("Can't reach Todoist")]), TOKEN, "*"), Err(Failure::Offline(_))));
    }

    #[test]
    fn a_first_sync_reads_tasks_and_projects() {
        let http = Script::new(vec![Ok((200, FULL_SYNC))]);
        let delta = sync(&http, TOKEN, "*").unwrap();
        let (method, url, body) = http.sent().remove(0);
        assert_eq!((method.as_str(), url.as_str()), ("POST", "https://api.todoist.com/api/v1/sync"));
        let body = body.unwrap();
        assert_eq!(form_field(&body, "sync_token").as_deref(), Some("*"));
        assert_eq!(form_field(&body, "resource_types").as_deref(), Some(r#"["items","projects"]"#));
        assert!(delta.full && !delta.is_empty());
        assert_eq!(delta.token, "token-1");
        assert_eq!(delta.tasks.len(), 2);
        assert_eq!(delta.tasks[1].repeat.as_deref(), Some("every 7th"));
        assert_eq!(delta.tasks[1].description, "Transfer before noon");
        let ranks = project_ranks(&delta.projects);
        assert!(ranks["p1"] < ranks["p2"], "the inbox comes first");
    }

    #[test]
    fn an_incremental_sync_reports_completed_and_deleted_tasks_as_gone() {
        let reply = r#"{ "full_sync": false, "sync_token": "token-2", "items": [
            { "id": "t1", "content": "Water the ferns", "checked": true, "is_deleted": false },
            { "id": "t3", "content": "Gone", "checked": false, "is_deleted": true },
            { "id": "t4", "content": "Edited elsewhere", "checked": false, "is_deleted": false, "priority": 3 } ],
            "projects": [ { "id": "p2", "is_archived": true } ] }"#;
        let delta = sync(&Script::new(vec![Ok((200, reply))]), TOKEN, "token-1").unwrap();
        assert!(!delta.full);
        assert_eq!(delta.gone, vec!["t1", "t3"]);
        assert_eq!(delta.tasks.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), vec!["t4"]);
        assert_eq!(delta.projects_gone, vec!["p2"]);
        // Nothing changed: the cheap answer a dashboard gets most of the time.
        let quiet = parse_sync(r#"{"full_sync":false,"items":[],"projects":[],"sync_status":{},"sync_token":"token-3","temp_id_mapping":{}}"#).unwrap();
        assert!(quiet.is_empty());
    }

    #[test]
    fn nested_projects_rank_under_their_parent() {
        let project = |id: &str, parent: Option<&str>, order: i64| Project { id: id.into(), parent_id: parent.map(Into::into), order, inbox: false };
        let ranks = project_ranks(&[project("b", None, 2), project("a", None, 1), project("a1", Some("a"), 1), project("loop", Some("loop"), 0)]);
        assert!(ranks["a"] < ranks["a1"] && ranks["a1"] < ranks["b"], "{ranks:?}");
        assert!(!ranks.contains_key("loop") || ranks.len() == 4);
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
    fn close_reopen_and_delete_hit_their_endpoints() {
        let http = Script::new(vec![Ok((204, "")), Ok((204, "")), Ok((204, ""))]);
        close(&http, TOKEN, "6X7rM8997g3RQmvh").unwrap();
        reopen(&http, TOKEN, "6X7rM8997g3RQmvh").unwrap();
        delete(&http, TOKEN, "6X7rM8997g3RQmvh").unwrap();
        let sent = http.sent();
        assert_eq!(sent[0], ("POST".into(), "https://api.todoist.com/api/v1/tasks/6X7rM8997g3RQmvh/close".into(), None));
        assert_eq!(sent[1].1, "https://api.todoist.com/api/v1/tasks/6X7rM8997g3RQmvh/reopen");
        assert_eq!(sent[2], ("DELETE".into(), "https://api.todoist.com/api/v1/tasks/6X7rM8997g3RQmvh".into(), None));
        assert!(matches!(close(&Script::new(vec![Ok((404, ""))]), TOKEN, "gone"), Err(Failure::Refused(_))));
        assert!(matches!(delete(&Script::new(vec![Ok((404, ""))]), TOKEN, "gone"), Err(Failure::Refused(_))));
        // Never sent: not an id Todoist would issue.
        assert!(close(&Script::new(vec![]), TOKEN, "../projects").is_err());
        assert!(delete(&Script::new(vec![]), TOKEN, "../projects").is_err());
    }

    /// Replies `{"sync_status": {<uuid of the request>: status}}`.
    struct Confirm(Mutex<Vec<(String, String)>>, serde_json::Value);

    impl Http for Confirm {
        fn send(&self, _method: &str, url: &str, _token: &str, body: Option<Body>) -> Result<(u16, String), String> {
            let Some(Body::Form(form)) = body else { panic!("item_update must be a form post") };
            let commands = form_field(&format!("form:{form}"), "commands").unwrap();
            self.0.lock().unwrap().push((url.to_string(), commands.clone()));
            let parsed: serde_json::Value = serde_json::from_str(&commands).unwrap();
            let uuid = parsed[0]["uuid"].as_str().unwrap().to_string();
            Ok((200, serde_json::json!({ "sync_status": { uuid: self.1.clone() }, "temp_id_mapping": {} }).to_string()))
        }
    }

    #[test]
    fn update_sends_only_the_changed_fields_as_an_item_update() {
        let http = Confirm(Mutex::default(), "ok".into());
        let date = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let changes = Changes {
            content: Some("Wrap presents".into()),
            priority: Some(3),
            due: Some(Some(Due { date, time: chrono::NaiveTime::from_hms_opt(18, 30, 0) })),
            ..Changes::default()
        };
        update(&http, TOKEN, "t9", &changes).unwrap();
        let (url, commands) = http.0.lock().unwrap()[0].clone();
        assert_eq!(url, "https://api.todoist.com/api/v1/sync");
        let command: serde_json::Value = serde_json::from_str(&commands).unwrap();
        assert_eq!(command[0]["type"], "item_update");
        let uuid = command[0]["uuid"].as_str().unwrap();
        assert_eq!((uuid.len(), &uuid[14..15]), (36, "4"));
        assert_eq!(
            command[0]["args"],
            serde_json::json!({ "id": "t9", "content": "Wrap presents", "priority": 3, "due": { "date": "2026-12-24T18:30:00" } })
        );

        // Removing a date sends null; a date alone stays a full-day date.
        let clear = Confirm(Mutex::default(), "ok".into());
        update(&clear, TOKEN, "t9", &Changes { due: Some(None), description: Some(String::new()), ..Changes::default() }).unwrap();
        let command: serde_json::Value = serde_json::from_str(&clear.0.lock().unwrap()[0].1).unwrap();
        assert_eq!(command[0]["args"], serde_json::json!({ "id": "t9", "description": "", "due": null }));
        let day = Confirm(Mutex::default(), "ok".into());
        update(&day, TOKEN, "t9", &Changes { due: Some(Some(Due { date, time: None })), ..Changes::default() }).unwrap();
        let command: serde_json::Value = serde_json::from_str(&day.0.lock().unwrap()[0].1).unwrap();
        assert_eq!(command[0]["args"]["due"], serde_json::json!({ "date": "2026-12-24" }));
    }

    #[test]
    fn a_refused_command_is_a_failure_with_its_reason() {
        let gone = Confirm(Mutex::default(), serde_json::json!({ "error": "Item not found", "error_code": 22, "http_code": 404 }));
        assert!(matches!(update(&gone, TOKEN, "t9", &Changes { priority: Some(4), ..Changes::default() }), Err(Failure::Refused(_))));
        let revoked = Confirm(Mutex::default(), serde_json::json!({ "error": "Forbidden", "http_code": 403 }));
        assert_eq!(update(&revoked, TOKEN, "t9", &Changes { priority: Some(4), ..Changes::default() }), Err(Failure::Token));
        let odd = Confirm(Mutex::default(), serde_json::json!({ "error": "Invalid argument value", "http_code": 400 }));
        assert_eq!(
            update(&odd, TOKEN, "t9", &Changes { priority: Some(4), ..Changes::default() }),
            Err(Failure::Refused("Invalid argument value".into()))
        );
        // A reply without our command's status didn't apply it.
        assert!(matches!(command_result(r#"{"sync_status":{}}"#, "x"), Err(Failure::Offline(_))));
        assert!(update(&Script::new(vec![]), TOKEN, "../x", &Changes::default()).is_err());
    }
}
