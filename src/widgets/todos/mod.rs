//! The todos widget: a calm, glanceable task list from a local file or
//! Todoist. The resting tile only lists; completing, adding, editing,
//! deleting and reclassifying happen on demand (a click on a task opens its
//! detail sheet; the matrix also takes drags).
//!
//! Settings slice `widgets.todos`:
//!
//! | Field | Meaning |
//! |---|---|
//! | `provider` | `"local"` (default) or `"todoist"` |
//! | `apiToken` | Todoist API token, a secret reference |
//! | `filter` | Optional Todoist filter query (e.g. `"today \| overdue"`); all active tasks when absent |
//! | `hideDone` | Hide completed local tasks (default false) |
//! | `sort` | Order of undated tasks: `"manual"` (default), `"newest"`, `"oldest"`, `"alphabetical"` |
//!
//! Tile options: `variant` only (`list`, `focus`, `matrix`).
//!
//! Files in the data directory: `todos-local.json` (the local list) and
//! `todos-todoist.json` (the last Todoist list and its sync token, shown at
//! once on the next launch and while offline).
//!
//! Keeping Todoist current: Todoist documents no push channel a desktop app
//! can use, so while the dashboard is open the widget asks the Sync API what
//! changed every `SYNC_EVERY`. With nothing changed that answer is ~200
//! bytes. With a `filter`, the filtered list is fetched again only when the
//! sync reports a change, the day turns, or the list is `RELIST_AFTER` old.
//!
//! Deleting: the row stays struck through with Undo for `DELETE_WINDOW`.
//! The local file loses the task at once (Undo writes it back). Todoist has
//! no undelete, so the request is only sent when the window has passed, by
//! a timer thread that runs whether or not the dashboard is still open.
//! Quitting Dwell inside the window cancels the delete: the task stays.

pub mod local;
pub mod markup;
mod model;
mod todoist;
mod view;

use super::{Env, FieldKind, SettingField, TileUse, VariantSpec, Wake, Widget, WidgetSpec};
use crate::{Dashboard, TodoCell, TodoNotice, TodoRow, TodosView};
use model::{Quadrant, Sort, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const SPEC: WidgetSpec = WidgetSpec {
    id: "todos",
    name: "Todos",
    available: true,
    // All three are fluid. The minimums keep a few whole rows (list, focus)
    // or two readable rows per quadrant (matrix) at the smallest stage scale.
    variants: &[
        VariantSpec { id: "list", min_cols: 7, min_rows: 6 },
        VariantSpec { id: "focus", min_cols: 7, min_rows: 6 },
        VariantSpec { id: "matrix", min_cols: 10, min_rows: 8 },
    ],
    secret_fields: &["apiToken"],
    validate: super::accept_any,
    settings: &[
        SettingField {
            key: "provider",
            label: "Tasks from",
            kind: FieldKind::Choice(&[("local", "THIS PC"), ("todoist", "TODOIST")]),
            placeholder: "",
            help: "",
            check: super::any_text,
        },
        SettingField {
            key: "apiToken",
            label: "Todoist token",
            kind: FieldKind::Secret,
            placeholder: "Paste the API token",
            help: "Todoist › Settings › Integrations › Developer. Used when tasks come from Todoist.",
            check: super::any_text,
        },
        SettingField {
            key: "filter",
            label: "Todoist filter",
            kind: FieldKind::Text,
            placeholder: "today | overdue",
            help: "Optional. Shows only the tasks a Todoist filter matches; empty shows all.",
            check: super::any_text,
        },
    ],
};

/// How often Todoist is asked what changed while the dashboard is open:
/// 60 requests per 15 minutes, 6% of the 1000 partial syncs Todoist allows.
const SYNC_EVERY: Duration = Duration::from_secs(15);
/// A filtered list is fetched again at least this often.
const RELIST_AFTER: Duration = Duration::from_secs(10 * 60);
/// Back-off after a failed refresh.
const RETRY: Duration = Duration::from_secs(60);
/// How long a completed task stays on screen with Undo.
const UNDO_WINDOW: Duration = Duration::from_secs(6);
/// How long a deleted task stays on screen with Undo before it is gone.
const DELETE_WINDOW: Duration = Duration::from_secs(8);
const CACHE_FILE: &str = "todos-todoist.json";
/// Rows prepared for views that can't scroll; the tile shows what fits.
const FOCUS_THEN: usize = 6;
const CELL_ROWS: usize = 8;

const ACTION_RETRY: i32 = 1;
const ACTION_SETTINGS: i32 = 2;

#[derive(Clone, Debug, PartialEq)]
enum Provider {
    Local,
    Todoist,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Options {
    provider: Provider,
    hide_done: bool,
    sort: Sort,
    filter: Option<String>,
}

impl Options {
    /// Reads the names the Kotlin import wrote; anything unexpected falls
    /// back to a default rather than failing the whole widget.
    fn parse(slice: &Map<String, Value>) -> Options {
        let text = |key: &str| slice.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        Options {
            provider: match text("provider") {
                None | Some("local") => Provider::Local,
                Some("todoist") => Provider::Todoist,
                Some(other) => Provider::Unknown(other.to_string()),
            },
            hide_done: slice.get("hideDone").and_then(Value::as_bool).unwrap_or(false),
            sort: text("sort").and_then(Sort::parse).unwrap_or_default(),
            filter: text("filter").map(str::to_string),
        }
    }
}

/// A state that replaces the list with an explanation and a way out.
#[derive(Clone, Debug, PartialEq)]
enum Blocker {
    NoToken { dev: bool },
    TokenUnreadable(String),
    UnknownProvider(String),
    TokenRejected,
    FilterRejected(String),
    LocalBroken(String),
    /// Offline with nothing to show yet.
    Unreachable(String),
}

enum Source {
    Local(PathBuf),
    Todoist(String),
    None,
}

enum Event {
    Synced { epoch: u64, result: Result<todoist::Delta, todoist::Failure> },
    Listed { epoch: u64, result: Result<Vec<Task>, todoist::Failure> },
    Closed { id: String, result: Result<(), todoist::Failure> },
    Reopened { id: String, result: Result<(), todoist::Failure> },
    Added { result: Result<Task, todoist::Failure> },
    /// `before` is set for changes shown before Todoist confirmed them.
    Updated { id: String, changes: todoist::Changes, before: Option<Task>, result: Result<(), todoist::Failure> },
    Deleted { id: String, result: Result<(), todoist::Failure> },
}

/// What the detail sheet's fields hold.
#[derive(Clone, Debug, Default, PartialEq)]
struct Form {
    title: String,
    priority: u8,
    date: String,
    time: String,
    notes: String,
}

/// Clicks and key presses from the tile, queued by the Slint callbacks.
enum Action {
    Complete(String),
    Undo(String),
    OpenAdd(i32),
    CancelAdd,
    Submit(String),
    Retry,
    Open { id: String, matrix: bool },
    Close,
    Save(Form),
    /// A quadrant chip in the sheet, with the sheet's priority and date.
    Pick { quadrant: Quadrant, form: Form },
    MarkDone,
    Delete,
    Drop { id: String, quadrant: Quadrant },
}

/// The open detail sheet.
#[derive(Debug)]
struct Detail {
    id: String,
    matrix: bool,
    saving: bool,
    error: String,
    hint: String,
    /// Values for the sheet's fields, pushed once at the next render (after
    /// that the fields belong to the user).
    push: Option<Form>,
    /// Only priority, date and time (a quadrant chip): typing elsewhere stays.
    push_schedule_only: bool,
}

/// A Todoist delete waiting for its Undo window to pass. The timer thread
/// and Undo agree through `state`, so a delete is either sent or cancelled,
/// never both.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DeleteState {
    Waiting,
    Cancelled,
    Sent,
}

struct Deleting {
    since: Instant,
    /// The row as it was, put back if the delete fails.
    task: Task,
    state: Option<Arc<Mutex<DeleteState>>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    #[serde(default)]
    filter: Option<String>,
    fetched_at: SystemTime,
    tasks: Vec<Task>,
    /// The Sync API token the tasks are current to; the next launch asks
    /// only for what changed since.
    #[serde(default)]
    sync_token: Option<String>,
    #[serde(default)]
    projects: Vec<todoist::Project>,
}

pub struct Todos {
    /// The settings slice the current state was built from.
    seen: Option<Map<String, Value>>,
    options: Options,
    source: Source,
    blocker: Option<Blocker>,
    tasks: Vec<Task>,
    /// A list is on screen (fresh, cached or local).
    loaded: bool,
    fetched_at: Option<SystemTime>,
    next_fetch: Option<Instant>,
    fetching: bool,
    sync_token: Option<String>,
    projects: Vec<todoist::Project>,
    /// Filter mode: when and for which day the filtered list was fetched.
    listed: Option<(Instant, chrono::NaiveDate)>,
    /// Bumped by every write, when it starts and when it ends; a list or
    /// sync begun before then is discarded so a just-completed task doesn't
    /// reappear.
    epoch: u64,
    /// Writes other than close/reopen in flight (edits, adds, deletes).
    writing: usize,
    /// The last refresh failed; the list on screen is older.
    stale: Option<String>,
    write_error: Option<String>,
    /// Completed in the undo window, with when.
    recent: Vec<(String, Instant)>,
    deleting: HashMap<String, Deleting>,
    /// Close/reopen requests in flight, by task id.
    busy: HashSet<String>,
    /// Undo pressed while the close request was still in flight.
    undo_after_close: HashSet<String>,
    adding_slot: i32,
    draft_error: String,
    draft_busy: bool,
    clear_draft: bool,
    detail: Option<Detail>,
    /// The sheet was on screen at the last render.
    sheet_shown: bool,
    undo_window: Duration,
    delete_window: Duration,
    actions: Rc<RefCell<Vec<Action>>>,
    inbox: Arc<Mutex<Vec<Event>>>,
    http: Arc<dyn todoist::Http>,
    /// Bumped whenever the rows may have changed.
    generation: u64,
    rendered: Option<(u64, chrono::NaiveDate, bool)>,
}

impl Todos {
    pub fn new() -> Todos {
        Todos::with_http(Arc::new(todoist::Ureq::new()))
    }

    fn with_http(http: Arc<dyn todoist::Http>) -> Todos {
        Todos {
            seen: None,
            options: Options::parse(&Map::new()),
            source: Source::None,
            blocker: None,
            tasks: Vec::new(),
            loaded: false,
            fetched_at: None,
            next_fetch: None,
            fetching: false,
            sync_token: None,
            projects: Vec::new(),
            listed: None,
            epoch: 0,
            writing: 0,
            stale: None,
            write_error: None,
            recent: Vec::new(),
            deleting: HashMap::new(),
            busy: HashSet::new(),
            undo_after_close: HashSet::new(),
            adding_slot: -1,
            draft_error: String::new(),
            draft_busy: false,
            clear_draft: false,
            detail: None,
            sheet_shown: false,
            undo_window: UNDO_WINDOW,
            delete_window: DELETE_WINDOW,
            actions: Rc::new(RefCell::new(Vec::new())),
            inbox: Arc::new(Mutex::new(Vec::new())),
            http,
            generation: 0,
            rendered: None,
        }
    }

    fn changed(&mut self) {
        self.generation += 1;
    }

    /// Starts over from the settings slice: provider, token, list.
    fn configure(&mut self, env: &Env) {
        self.seen = Some(env.options.clone());
        self.options = Options::parse(env.options);
        self.source = Source::None;
        self.blocker = None;
        self.tasks.clear();
        self.loaded = false;
        self.fetched_at = None;
        self.next_fetch = None;
        self.sync_token = None;
        self.projects.clear();
        self.listed = None;
        self.stale = None;
        self.write_error = None;
        self.recent.clear();
        // A new source means the old one's pending deletes are cancelled.
        for pending in self.deleting.values() {
            if let Some(state) = &pending.state {
                if let Ok(mut state) = state.lock() {
                    if *state == DeleteState::Waiting {
                        *state = DeleteState::Cancelled;
                    }
                }
            }
        }
        self.deleting.clear();
        self.busy.clear();
        self.undo_after_close.clear();
        self.detail = None;
        // Results of requests for the old configuration are ignored.
        self.epoch += 1;
        self.changed();
        match self.options.provider.clone() {
            Provider::Unknown(name) => self.blocker = Some(Blocker::UnknownProvider(name)),
            Provider::Local => {
                let path = env.data_dir.join(local::FILE);
                match local::load(&path) {
                    Ok(tasks) => {
                        self.tasks = tasks.unwrap_or_default();
                        self.loaded = true;
                        self.source = Source::Local(path);
                    }
                    // No source: nothing may write over the user's file.
                    Err(problem) => self.blocker = Some(Blocker::LocalBroken(problem)),
                }
            }
            Provider::Todoist => self.connect_todoist(env),
        }
    }

    fn connect_todoist(&mut self, env: &Env) {
        let token = match env.options.get("apiToken") {
            None => Ok(None),
            Some(value) => crate::secrets::resolve(env.secrets, value),
        };
        match token {
            Ok(Some(token)) if !token.trim().is_empty() => {
                self.source = Source::Todoist(token.trim().to_string());
                self.blocker = None;
                if !self.loaded {
                    self.restore_cache(env.data_dir);
                }
            }
            Ok(_) => self.blocker = Some(Blocker::NoToken { dev: !env.persist }),
            Err(error) => self.blocker = Some(Blocker::TokenUnreadable(error)),
        }
    }

    fn restore_cache(&mut self, data_dir: &Path) {
        let Ok(text) = std::fs::read_to_string(data_dir.join(CACHE_FILE)) else {
            return;
        };
        let Ok(cache) = serde_json::from_str::<Cache>(&text) else {
            return;
        };
        if cache.filter == self.options.filter {
            self.tasks = cache.tasks;
            self.fetched_at = Some(cache.fetched_at);
            self.sync_token = cache.sync_token;
            self.projects = cache.projects;
            self.loaded = true;
            self.changed();
        }
    }

    /// Written only right after a sync or list, when no write is in flight:
    /// the file then holds Todoist's state as of its sync token, so a write
    /// cut short by quitting can't leave the cache out of step with Todoist.
    fn save_cache(&self, env: &Env) {
        if !env.persist {
            return;
        }
        let cache = Cache {
            filter: self.options.filter.clone(),
            fetched_at: self.fetched_at.unwrap_or_else(SystemTime::now),
            tasks: self.tasks.iter().filter(|task| !task.done).cloned().collect(),
            sync_token: self.sync_token.clone(),
            projects: self.projects.clone(),
        };
        // Best effort: losing it only costs a loading state next launch.
        if let Ok(text) = serde_json::to_string(&cache) {
            let _ = crate::settings::store::write_atomic(&env.data_dir.join(CACHE_FILE), &text);
        }
    }

    /// Tasks being deleted are left out of the file at once.
    fn save_local(&mut self, env: &Env) {
        let Source::Local(path) = &self.source else {
            return;
        };
        if !env.persist {
            return;
        }
        let kept: Vec<Task> = self.tasks.iter().filter(|task| !self.deleting.contains_key(&task.id)).cloned().collect();
        if let Err(error) = local::save(path, &kept) {
            self.write_error = Some(format!("Couldn't save {}: {error}", local::FILE));
        }
    }

    fn spawn(&self, wake: &Wake, work: impl FnOnce() -> Event + Send + 'static) {
        let inbox = self.inbox.clone();
        let wake = wake.clone();
        std::thread::spawn(move || {
            let event = work();
            if let Ok(mut events) = inbox.lock() {
                events.push(event);
            }
            wake.wake();
        });
    }

    /// Asks Todoist what changed (the whole list the first time).
    fn sync(&mut self, env: &Env) {
        let Source::Todoist(token) = &self.source else {
            return;
        };
        self.fetching = true;
        let (http, token, epoch) = (self.http.clone(), token.clone(), self.epoch);
        let since = self.sync_token.clone().unwrap_or_else(|| "*".to_string());
        self.spawn(env.wake, move || Event::Synced { epoch, result: todoist::sync(http.as_ref(), &token, &since) });
    }

    fn list_filtered(&mut self, env: &Env) {
        let (Source::Todoist(token), Some(filter)) = (&self.source, &self.options.filter) else {
            return;
        };
        self.fetching = true;
        let (http, token, filter, epoch) = (self.http.clone(), token.clone(), filter.clone(), self.epoch);
        self.spawn(env.wake, move || Event::Listed { epoch, result: todoist::list(http.as_ref(), &token, &filter) });
    }

    fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    fn title_of(&self, id: &str) -> String {
        self.task(id)
            .or_else(|| self.deleting.get(id).map(|pending| &pending.task))
            .map(|task| model::plain_title(&task.title))
            .unwrap_or_default()
    }

    fn act(&mut self, action: Action, env: &Env) {
        match action {
            Action::Complete(id) => self.complete(&id, env),
            Action::Undo(id) => self.undo(&id, env),
            Action::OpenAdd(slot) => {
                self.adding_slot = if self.adding_slot == slot { -1 } else { slot };
                self.draft_error.clear();
            }
            Action::CancelAdd => {
                self.adding_slot = -1;
                self.draft_error.clear();
            }
            Action::Submit(text) => self.add(&text, env),
            Action::Retry => self.retry(env),
            Action::Open { id, matrix } => self.open_detail(&id, matrix),
            Action::Close => self.detail = None,
            Action::Save(form) => self.save_detail(form, env),
            Action::Pick { quadrant, form } => self.pick(quadrant, form),
            Action::MarkDone => {
                if let Some(detail) = self.detail.take() {
                    match self.task(&detail.id) {
                        Some(task) if task.done && matches!(self.source, Source::Local(_)) => self.reopen_local(&detail.id, env),
                        Some(_) => self.complete(&detail.id, env),
                        None => {}
                    }
                }
            }
            Action::Delete => {
                if let Some(detail) = self.detail.take() {
                    self.delete(&detail.id, env);
                }
            }
            Action::Drop { id, quadrant } => self.drop_into(&id, quadrant, env),
        }
    }

    /// Ctrl+R and the Retry buttons. Todoist keeps the list on screen while
    /// the token is read again and a fresh list is fetched; the local file is
    /// simply read again.
    fn retry(&mut self, env: &Env) {
        if self.options.provider == Provider::Todoist {
            self.blocker = None;
            self.stale = None;
            self.connect_todoist(env);
            self.next_fetch = None;
            self.listed = None;
            self.changed();
        } else if self.deleting.is_empty() && self.detail.as_ref().is_none_or(|detail| !detail.saving) {
            self.configure(env);
        }
    }

    fn complete(&mut self, id: &str, env: &Env) {
        let Some(task) = self.tasks.iter_mut().find(|task| task.id == id && !task.done && !task.note) else {
            return;
        };
        task.done = true;
        task.done_ms = Some(now_ms());
        self.recent.retain(|(other, _)| other != id);
        self.recent.push((id.to_string(), Instant::now()));
        self.write_error = None;
        self.epoch += 1;
        self.changed();
        match &self.source {
            Source::Local(_) => self.save_local(env),
            Source::Todoist(token) => {
                self.busy.insert(id.to_string());
                let (http, token, id) = (self.http.clone(), token.clone(), id.to_string());
                self.spawn(env.wake, move || Event::Closed { result: todoist::close(http.as_ref(), &token, &id), id });
            }
            Source::None => {}
        }
    }

    /// A completed local task opened from DONE and marked open again.
    fn reopen_local(&mut self, id: &str, env: &Env) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            task.done = false;
            task.done_ms = None;
            self.save_local(env);
            self.changed();
        }
    }

    fn undo(&mut self, id: &str, env: &Env) {
        if self.deleting.contains_key(id) {
            self.undo_delete(id, env);
            return;
        }
        let before = self.recent.len();
        self.recent.retain(|(other, _)| other != id);
        if self.recent.len() == before {
            return;
        }
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            task.done = false;
            task.done_ms = None;
        }
        self.epoch += 1;
        self.changed();
        match &self.source {
            Source::Local(_) => self.save_local(env),
            Source::Todoist(token) => {
                if self.busy.contains(id) {
                    self.undo_after_close.insert(id.to_string());
                } else {
                    self.busy.insert(id.to_string());
                    let (http, token, id) = (self.http.clone(), token.clone(), id.to_string());
                    self.spawn(env.wake, move || Event::Reopened { result: todoist::reopen(http.as_ref(), &token, &id), id });
                }
            }
            Source::None => {}
        }
    }

    /// Starts the Undo window of a delete. Notes can be deleted too.
    fn delete(&mut self, id: &str, env: &Env) {
        let Some(task) = self.task(id).cloned() else {
            return;
        };
        if self.deleting.contains_key(id) {
            return;
        }
        self.write_error = None;
        self.changed();
        match &self.source {
            Source::Local(_) => {
                self.deleting.insert(id.to_string(), Deleting { since: Instant::now(), task, state: None });
                self.save_local(env);
            }
            Source::Todoist(token) => {
                let state = Arc::new(Mutex::new(DeleteState::Waiting));
                self.deleting.insert(id.to_string(), Deleting { since: Instant::now(), task, state: Some(state.clone()) });
                let (http, token, id, window) = (self.http.clone(), token.clone(), id.to_string(), self.delete_window);
                let (inbox, wake) = (self.inbox.clone(), env.wake.clone());
                // Runs on its own clock so a hidden dashboard (no `update`)
                // still deletes on time.
                std::thread::spawn(move || {
                    let until = Instant::now() + window;
                    loop {
                        let now = Instant::now();
                        if now >= until {
                            break;
                        }
                        std::thread::sleep((until - now).min(Duration::from_millis(100)));
                        if state.lock().map(|state| *state == DeleteState::Cancelled).unwrap_or(true) {
                            return;
                        }
                    }
                    {
                        let Ok(mut state) = state.lock() else { return };
                        if *state != DeleteState::Waiting {
                            return;
                        }
                        *state = DeleteState::Sent;
                    }
                    let result = todoist::delete(http.as_ref(), &token, &id);
                    if let Ok(mut events) = inbox.lock() {
                        events.push(Event::Deleted { id, result });
                    }
                    wake.wake();
                });
            }
            Source::None => {}
        }
    }

    fn undo_delete(&mut self, id: &str, env: &Env) {
        let Some(pending) = self.deleting.get(id) else {
            return;
        };
        if let Some(state) = &pending.state {
            let Ok(mut state) = state.lock() else { return };
            if *state == DeleteState::Sent {
                self.write_error = Some(format!("Too late to undo: \u{201c}{}\u{201d} was already deleted in Todoist", self.title_of(id)));
                return;
            }
            *state = DeleteState::Cancelled;
        }
        let pending = self.deleting.remove(id).expect("checked above");
        if self.task(id).is_none() {
            self.tasks.push(pending.task);
        }
        self.save_local(env);
        self.changed();
    }

    fn add(&mut self, text: &str, env: &Env) {
        if self.draft_busy {
            return;
        }
        let today = chrono::Local::now().date_naive();
        let text = text.trim();
        if text.is_empty() {
            self.draft_error = "Type a task first, then press Enter or Add.".to_string();
            return;
        }
        match &self.source {
            Source::Local(_) => {
                let quick = model::parse_quick(text, today);
                if quick.title.is_empty() {
                    self.draft_error = "That only sets a priority or date; add what the task is.".to_string();
                    return;
                }
                let created = now_ms();
                let order = self.tasks.iter().map(|task| task.order).max().unwrap_or(0) + 1;
                self.tasks.push(Task {
                    id: format!("local-{created}-{order}"),
                    title: quick.title,
                    priority: quick.priority,
                    due: quick.due.map(|date| model::Due { date, time: None }),
                    parent_id: None,
                    done: false,
                    order,
                    created_ms: created,
                    done_ms: None,
                    note: false,
                    description: String::new(),
                    repeat: None,
                    project_id: None,
                    project_order: 0,
                });
                self.save_local(env);
                self.draft_error.clear();
                self.clear_draft = true;
                self.changed();
            }
            Source::Todoist(token) => {
                self.draft_busy = true;
                self.draft_error.clear();
                self.writing += 1;
                self.epoch += 1;
                let (http, token, text) = (self.http.clone(), token.clone(), text.to_string());
                self.spawn(env.wake, move || Event::Added { result: todoist::quick_add(http.as_ref(), &token, &text) });
            }
            Source::None => self.draft_error = "Fix the problem above first; tasks can't be added yet.".to_string(),
        }
    }

    // ── the detail sheet ────────────────────────────────────────────────

    fn form_of(task: &Task) -> Form {
        let (date, time) = model::due_fields(task.due);
        Form { title: task.title.clone(), priority: task.priority, date, time, notes: task.description.clone() }
    }

    fn open_detail(&mut self, id: &str, matrix: bool) {
        let Some(task) = self.task(id) else {
            return;
        };
        // A row in its Undo window is on its way out; Undo is the action.
        // Already open: keep what the user typed.
        if self.deleting.contains_key(id)
            || self.recent.iter().any(|(other, _)| other == id)
            || self.detail.as_ref().is_some_and(|detail| detail.id == id)
        {
            return;
        }
        let form = Todos::form_of(task);
        self.detail = Some(Detail {
            id: id.to_string(),
            matrix,
            saving: false,
            error: String::new(),
            hint: String::new(),
            push: Some(form),
            push_schedule_only: false,
        });
        self.adding_slot = -1;
    }

    /// What the form changes, or the message that says how to fix it.
    fn changes(task: &Task, form: &Form, today: chrono::NaiveDate) -> Result<todoist::Changes, String> {
        let title = form.title.trim();
        if title.is_empty() {
            return Err("Give the task a title, then press Save.".to_string());
        }
        let mut changes = todoist::Changes::default();
        if title != task.title.trim() {
            changes.content = Some(if task.note { format!("* {title}") } else { title.to_string() });
        }
        let notes = form.notes.trim_end();
        if notes != task.description.trim_end() {
            changes.description = Some(notes.to_string());
        }
        if (1..=4).contains(&form.priority) && form.priority != task.priority {
            changes.priority = Some(form.priority);
        }
        // A recurring date is never rewritten: a plain date would end the
        // recurrence. The sheet doesn't offer the fields for one.
        if task.repeat.is_none() {
            let due = model::parse_due(&form.date, &form.time, today)?;
            if due != task.due {
                changes.due = Some(due);
            }
        }
        Ok(changes)
    }

    fn apply(task: &mut Task, changes: &todoist::Changes) {
        if let Some(content) = &changes.content {
            task.title = content.strip_prefix("* ").filter(|_| task.note).unwrap_or(content).to_string();
        }
        if let Some(description) = &changes.description {
            task.description = description.clone();
        }
        if let Some(priority) = changes.priority {
            task.priority = priority;
        }
        if let Some(due) = changes.due {
            task.due = due;
        }
    }

    fn save_detail(&mut self, form: Form, env: &Env) {
        let today = chrono::Local::now().date_naive();
        let Some(detail) = &self.detail else {
            return;
        };
        if detail.saving {
            return;
        }
        let id = detail.id.clone();
        let Some(task) = self.task(&id).cloned() else {
            self.detail = None;
            self.write_error = Some("That task is gone; it was completed or deleted elsewhere".to_string());
            return;
        };
        let changes = match Todos::changes(&task, &form, today) {
            Ok(changes) => changes,
            Err(problem) => {
                if let Some(detail) = &mut self.detail {
                    detail.error = problem;
                }
                return;
            }
        };
        if changes.is_empty() {
            self.detail = None;
            return;
        }
        match &self.source {
            Source::Local(_) => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                    Todos::apply(task, &changes);
                }
                self.save_local(env);
                self.detail = None;
                self.changed();
            }
            Source::Todoist(token) => {
                if let Some(detail) = &mut self.detail {
                    detail.saving = true;
                    detail.error.clear();
                }
                self.start_update(token.clone(), id, changes, None, env);
            }
            Source::None => {}
        }
    }

    fn start_update(&mut self, token: String, id: String, changes: todoist::Changes, before: Option<Task>, env: &Env) {
        self.writing += 1;
        self.epoch += 1;
        let http = self.http.clone();
        self.spawn(env.wake, move || {
            let result = todoist::update(http.as_ref(), &token, &id, &changes);
            Event::Updated { id, changes, before, result }
        });
    }

    /// A quadrant chip: fills priority and date the way a drag would; Save
    /// applies them.
    fn pick(&mut self, quadrant: Quadrant, form: Form) {
        let today = chrono::Local::now().date_naive();
        let Some(detail) = &self.detail else {
            return;
        };
        let Some(task) = self.task(&detail.id) else {
            return;
        };
        let mut probe = task.clone();
        probe.priority = form.priority;
        if let Ok(due) = model::parse_due(&form.date, &form.time, today) {
            if task.repeat.is_none() {
                probe.due = due;
            }
        }
        let moved = model::move_to(&probe, quadrant, today);
        let mut next = form;
        next.priority = moved.priority;
        let repeating = task.repeat.is_some();
        if let (Some(date), false) = (moved.due, repeating) {
            next.date = date.format("%Y-%m-%d").to_string();
            next.time.clear();
        }
        let hint = move_hint(quadrant, moved.due.is_some() && repeating);
        if let Some(detail) = &mut self.detail {
            detail.hint = hint;
            detail.error.clear();
            detail.push = Some(next);
            detail.push_schedule_only = true;
        }
    }

    /// A drag in the matrix. A priority-only move applies at once (shown
    /// before Todoist confirms, put back if it refuses); a move that needs a
    /// new date opens the sheet with the date suggested, as the Kotlin
    /// widget asked for it.
    fn drop_into(&mut self, id: &str, quadrant: Quadrant, env: &Env) {
        let today = chrono::Local::now().date_naive();
        let Some(task) = self.task(id).cloned() else {
            return;
        };
        if task.done || task.note || self.deleting.contains_key(id) {
            return;
        }
        let moved = model::move_to(&task, quadrant, today);
        if moved.due.is_some() {
            self.open_detail(id, true);
            let mut form = Todos::form_of(&task);
            form.priority = moved.priority;
            let repeating = task.repeat.is_some();
            if let (Some(date), false) = (moved.due, repeating) {
                form.date = date.format("%Y-%m-%d").to_string();
                form.time.clear();
            }
            if let Some(detail) = &mut self.detail {
                detail.hint = move_hint(quadrant, repeating);
                detail.push = Some(form);
            }
            return;
        }
        if moved.priority == task.priority {
            return;
        }
        let changes = todoist::Changes { priority: Some(moved.priority), ..todoist::Changes::default() };
        if let Some(target) = self.tasks.iter_mut().find(|task| task.id == id) {
            Todos::apply(target, &changes);
        }
        self.write_error = None;
        self.changed();
        match &self.source {
            Source::Local(_) => self.save_local(env),
            Source::Todoist(token) => self.start_update(token.clone(), id.to_string(), changes, Some(task), env),
            Source::None => {}
        }
    }

    // ── answers from Todoist ────────────────────────────────────────────

    fn collect(&mut self, env: &Env) {
        let events: Vec<Event> = self.inbox.lock().map(|mut events| events.drain(..).collect()).unwrap_or_default();
        for event in events {
            match event {
                Event::Synced { epoch, result } => self.synced(epoch, result, env),
                Event::Listed { epoch, result } => self.listed(epoch, result, env),
                Event::Closed { id, result } => {
                    self.busy.remove(&id);
                    self.epoch += 1;
                    match result {
                        Ok(()) if self.undo_after_close.remove(&id) => {
                            let Source::Todoist(token) = &self.source else { continue };
                            self.busy.insert(id.clone());
                            let (http, token) = (self.http.clone(), token.clone());
                            self.spawn(env.wake, move || Event::Reopened { result: todoist::reopen(http.as_ref(), &token, &id), id });
                        }
                        Ok(()) => {}
                        Err(failure) => {
                            self.undo_after_close.remove(&id);
                            self.recent.retain(|(other, _)| *other != id);
                            if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                                task.done = false;
                                task.done_ms = None;
                            }
                            self.write_failed(&failure, format!("Couldn't complete \u{201c}{}\u{201d}", self.title_of(&id)));
                        }
                    }
                    self.changed();
                }
                Event::Reopened { id, result } => {
                    self.busy.remove(&id);
                    self.epoch += 1;
                    if let Err(failure) = result {
                        // It stays completed in Todoist; say so and drop the row.
                        self.tasks.retain(|task| task.id != id);
                        self.write_failed(&failure, "Couldn't undo; reopen it in Todoist".to_string());
                    }
                    self.changed();
                }
                Event::Added { result } => {
                    self.draft_busy = false;
                    self.writing = self.writing.saturating_sub(1);
                    self.epoch += 1;
                    match result {
                        Ok(mut task) => {
                            task.project_order = self.project_rank(task.project_id.as_deref());
                            self.tasks.push(task);
                            self.clear_draft = true;
                            self.draft_error.clear();
                            self.changed();
                        }
                        Err(todoist::Failure::Token) => {
                            self.blocker = Some(Blocker::TokenRejected);
                            self.adding_slot = -1;
                            self.changed();
                        }
                        Err(failure) => {
                            self.draft_error = format!("Couldn't add it: {}. Your text is kept; press Add to try again.", failure.message());
                        }
                    }
                }
                Event::Updated { id, changes, before, result } => {
                    self.writing = self.writing.saturating_sub(1);
                    self.epoch += 1;
                    let sheet = self.detail.as_ref().is_some_and(|detail| detail.id == id && detail.saving);
                    match result {
                        Ok(()) => {
                            if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                                Todos::apply(task, &changes);
                            }
                            if sheet {
                                self.detail = None;
                            }
                        }
                        Err(failure) => {
                            if let Some(before) = before {
                                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
                                    *task = before;
                                }
                            }
                            let title = self.title_of(&id);
                            match (&failure, sheet) {
                                (todoist::Failure::Token, _) => {
                                    self.detail = None;
                                    self.blocker = Some(Blocker::TokenRejected);
                                }
                                (_, true) => {
                                    if let Some(detail) = &mut self.detail {
                                        detail.saving = false;
                                        detail.error =
                                            format!("Couldn't save: {}. Your changes are kept; press Save to try again.", failure.message());
                                    }
                                }
                                (_, false) => self.write_failed(&failure, format!("Couldn't change \u{201c}{title}\u{201d}")),
                            }
                        }
                    }
                    self.changed();
                }
                Event::Deleted { id, result } => {
                    self.epoch += 1;
                    let Some(pending) = self.deleting.remove(&id) else { continue };
                    match result {
                        // Already gone in Todoist is what was asked for.
                        Ok(()) | Err(todoist::Failure::Refused(_)) => self.drop_with_subtasks(&id),
                        Err(failure) => {
                            if self.task(&id).is_none() {
                                self.tasks.push(pending.task);
                            }
                            let title = self.title_of(&id);
                            self.write_failed(&failure, format!("Couldn't delete \u{201c}{title}\u{201d}; it's still in Todoist"));
                        }
                    }
                    self.changed();
                }
            }
        }
    }

    /// Todoist deletes a task's subtasks with it.
    fn drop_with_subtasks(&mut self, id: &str) {
        let mut gone: HashSet<String> = [id.to_string()].into();
        loop {
            let more: Vec<String> = self
                .tasks
                .iter()
                .filter(|task| task.parent_id.as_ref().is_some_and(|parent| gone.contains(parent)) && !gone.contains(&task.id))
                .map(|task| task.id.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            gone.extend(more);
        }
        self.tasks.retain(|task| !gone.contains(&task.id));
    }

    fn write_failed(&mut self, failure: &todoist::Failure, what: String) {
        if *failure == todoist::Failure::Token {
            self.blocker = Some(Blocker::TokenRejected);
        } else {
            self.write_error = Some(format!("{what}: {}", failure.message()));
        }
    }

    fn project_rank(&self, project: Option<&str>) -> i64 {
        let ranks = todoist::project_ranks(&self.projects);
        project.and_then(|id| ranks.get(id)).copied().unwrap_or(0)
    }

    fn rank_tasks(&mut self) {
        let ranks = todoist::project_ranks(&self.projects);
        for task in &mut self.tasks {
            task.project_order = task.project_id.as_deref().and_then(|id| ranks.get(id)).copied().unwrap_or(0);
        }
    }

    /// A delete whose Undo window has passed and whose answer hasn't come:
    /// its row is gone and no list may bring it back.
    fn leaving(&self, id: &str) -> bool {
        self.deleting.contains_key(id) && self.task(id).is_none()
    }

    /// Keeps rows the user is looking at (completed or deleted inside their
    /// Undo windows) when a fresh list replaces the old one.
    fn keep_overlays(&self, mut fresh: Vec<Task>) -> Vec<Task> {
        fresh.retain(|task| !self.leaving(&task.id));
        for (id, _) in &self.recent {
            if let Some(task) = self.task(id) {
                fresh.retain(|other| other.id != *id);
                fresh.push(task.clone());
            }
        }
        for id in self.deleting.keys() {
            if !fresh.iter().any(|task| task.id == *id) {
                if let Some(task) = self.task(id) {
                    fresh.push(task.clone());
                }
            }
        }
        fresh
    }

    fn failed_refresh(&mut self, failure: todoist::Failure) {
        self.next_fetch = Some(Instant::now() + RETRY);
        match failure {
            todoist::Failure::Token => self.blocker = Some(Blocker::TokenRejected),
            todoist::Failure::Filter(message) => self.blocker = Some(Blocker::FilterRejected(message)),
            other if self.loaded => self.stale = Some(other.message()),
            other => self.blocker = Some(Blocker::Unreachable(other.message())),
        }
        self.changed();
    }

    fn fresh(&mut self) {
        self.loaded = true;
        self.stale = None;
        self.write_error = None;
        self.blocker = None;
        self.fetched_at = Some(SystemTime::now());
        self.next_fetch = Some(Instant::now() + SYNC_EVERY);
        self.changed();
    }

    fn synced(&mut self, epoch: u64, result: Result<todoist::Delta, todoist::Failure>, env: &Env) {
        self.fetching = false;
        if epoch != self.epoch {
            // Begun before a write: its token is not adopted, so the next sync
            // asks again from the old one and sees the write.
            self.next_fetch = None;
            return;
        }
        let delta = match result {
            Ok(delta) => delta,
            Err(failure) => return self.failed_refresh(failure),
        };
        let changed = !delta.is_empty();
        if delta.full {
            self.projects = delta.projects;
        } else {
            self.projects.retain(|project| !delta.projects_gone.contains(&project.id) && !delta.projects.iter().any(|new| new.id == project.id));
            self.projects.extend(delta.projects);
        }
        self.sync_token = Some(delta.token);
        if self.options.filter.is_some() {
            // The filter is evaluated by Todoist; only re-list when needed.
            let today = chrono::Local::now().date_naive();
            let due = self.listed.is_none_or(|(at, day)| day != today || at.elapsed() >= RELIST_AFTER);
            if changed || due {
                self.list_filtered(env);
                return;
            }
            self.fresh();
            return;
        }
        if delta.full {
            self.tasks = self.keep_overlays(delta.tasks);
        } else {
            let recent: HashSet<&String> = self.recent.iter().map(|(id, _)| id).collect();
            // A task completed here stays as its struck-through row until Undo ends.
            let gone: HashSet<&String> = delta.gone.iter().filter(|id| !recent.contains(id)).collect();
            self.tasks.retain(|task| !gone.contains(&task.id));
            for task in delta.tasks {
                if recent.contains(&task.id) || self.leaving(&task.id) {
                    continue;
                }
                match self.tasks.iter_mut().find(|other| other.id == task.id) {
                    Some(slot) => *slot = task,
                    None => self.tasks.push(task),
                }
            }
        }
        self.rank_tasks();
        self.fresh();
        self.save_cache(env);
    }

    fn listed(&mut self, epoch: u64, result: Result<Vec<Task>, todoist::Failure>, env: &Env) {
        self.fetching = false;
        if epoch != self.epoch {
            // Fetched before a write (or a settings change): ask again.
            self.next_fetch = None;
            return;
        }
        match result {
            Ok(tasks) => {
                self.tasks = self.keep_overlays(tasks);
                self.rank_tasks();
                self.listed = Some((Instant::now(), chrono::Local::now().date_naive()));
                self.fresh();
                self.save_cache(env);
            }
            Err(failure) => self.failed_refresh(failure),
        }
    }

    /// Ends Undo windows. A Todoist task closed for good leaves the list
    /// (Todoist only lists open tasks); a local one moves to DONE. A deleted
    /// row disappears; a Todoist delete stays pending until its answer.
    fn expire_recent(&mut self) {
        let window = self.undo_window;
        let expired: Vec<String> = self.recent.iter().filter(|(_, at)| at.elapsed() >= window).map(|(id, _)| id.clone()).collect();
        let deleted: Vec<String> = self
            .deleting
            .iter()
            .filter(|(id, pending)| pending.since.elapsed() >= self.delete_window && self.tasks.iter().any(|task| task.id == **id))
            .map(|(id, _)| id.clone())
            .collect();
        if expired.is_empty() && deleted.is_empty() {
            return;
        }
        self.recent.retain(|(id, _)| !expired.contains(id));
        if matches!(self.source, Source::Todoist(_)) {
            let busy = &self.busy;
            self.tasks.retain(|task| !(expired.contains(&task.id) && task.done && !busy.contains(&task.id)));
            // Still in flight: keep it as a recent row until the answer comes.
            for id in expired.iter().filter(|id| busy.contains(*id)) {
                self.recent.push((id.clone(), Instant::now()));
            }
        }
        for id in &deleted {
            self.tasks.retain(|task| task.id != *id);
            if matches!(self.source, Source::Local(_)) {
                self.deleting.remove(id);
            }
        }
        self.changed();
    }
}

fn move_hint(quadrant: Quadrant, repeating: bool) -> String {
    let rule = match quadrant {
        Quadrant::Do => "p1 or p2, due today or earlier",
        Quadrant::Schedule => "p1 or p2, due after today or undated",
        Quadrant::Delegate => "p3 or p4, due today or earlier",
        Quadrant::Drop => "p3 or p4, due after today or undated",
    };
    if repeating {
        format!("{} is {rule}. This task repeats, so its date stays; Save applies the priority.", quadrant.label())
    } else {
        format!("{} is {rule}. Check the date, then Save.", quadrant.label())
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |age| age.as_millis() as i64)
}

impl Widget for Todos {
    fn spec(&self) -> &'static WidgetSpec {
        &SPEC
    }

    fn attach(&mut self, ui: &Dashboard, wake: &Wake) {
        let view = ui.global::<TodosView>();
        let queue = |actions: &Rc<RefCell<Vec<Action>>>, wake: &Wake| {
            let (actions, wake) = (actions.clone(), wake.clone());
            move |action: Action| {
                actions.borrow_mut().push(action);
                wake.wake();
            }
        };
        let send = queue(&self.actions, wake);
        // The sheet's fields are read when its buttons are pressed.
        let form = {
            let ui = ui.as_weak();
            move || {
                ui.upgrade()
                    .map(|ui| {
                        let view = ui.global::<TodosView>();
                        Form {
                            title: view.get_d_title().to_string(),
                            priority: view.get_d_priority().clamp(1, 4) as u8,
                            date: view.get_d_date().to_string(),
                            time: view.get_d_time().to_string(),
                            notes: view.get_d_notes().to_string(),
                        }
                    })
                    .unwrap_or_default()
            }
        };
        view.on_complete({
            let send = send.clone();
            move |id: SharedString| send(Action::Complete(id.to_string()))
        });
        view.on_undo({
            let send = send.clone();
            move |id: SharedString| send(Action::Undo(id.to_string()))
        });
        view.on_open_add({
            let send = send.clone();
            move |slot| send(Action::OpenAdd(slot))
        });
        view.on_cancel_add({
            let send = send.clone();
            move || send(Action::CancelAdd)
        });
        view.on_submit_add({
            let send = send.clone();
            move |text: SharedString| send(Action::Submit(text.to_string()))
        });
        view.on_open_detail({
            let send = send.clone();
            move |id: SharedString, matrix| send(Action::Open { id: id.to_string(), matrix })
        });
        view.on_close_detail({
            let send = send.clone();
            move || send(Action::Close)
        });
        view.on_save_detail({
            let (send, form) = (send.clone(), form.clone());
            move || send(Action::Save(form()))
        });
        view.on_pick_quadrant({
            let (send, form) = (send.clone(), form.clone());
            move |index| {
                if let Some(quadrant) = Quadrant::from_index(index as i64) {
                    send(Action::Pick { quadrant, form: form() });
                }
            }
        });
        view.on_mark_done({
            let send = send.clone();
            move || send(Action::MarkDone)
        });
        view.on_delete_detail({
            let send = send.clone();
            move || send(Action::Delete)
        });
        view.on_drop_task({
            let send = send.clone();
            move |id: SharedString, index| {
                if let Some(quadrant) = Quadrant::from_index(index as i64) {
                    send(Action::Drop { id: id.to_string(), quadrant });
                }
            }
        });
        view.on_act(move |action| {
            if action == ACTION_RETRY {
                send(Action::Retry);
            }
        });
    }

    fn secrets_changed(&mut self) {
        // Forces `update` to read the secret again.
        self.seen = None;
    }

    fn update(&mut self, env: &Env, _tiles: &[TileUse], force: bool) {
        if self.seen.as_ref() != Some(env.options) {
            self.configure(env);
        } else if force {
            self.retry(env);
        }
        self.collect(env);
        let actions: Vec<Action> = self.actions.borrow_mut().drain(..).collect();
        for action in actions {
            self.act(action, env);
            self.changed();
        }
        self.expire_recent();

        let blocked = matches!(
            self.blocker,
            Some(Blocker::NoToken { .. } | Blocker::TokenUnreadable(_) | Blocker::UnknownProvider(_) | Blocker::TokenRejected)
        );
        let due = self.next_fetch.is_none_or(|at| Instant::now() >= at);
        // Never while a write is in flight: its answer bumps the epoch and
        // the sync would be thrown away anyway.
        let deleting_now = self.deleting.values().any(|pending| {
            pending.state.as_ref().is_some_and(|state| state.lock().is_ok_and(|state| *state == DeleteState::Sent))
        });
        let quiet = self.busy.is_empty() && self.writing == 0 && !deleting_now;
        if matches!(self.source, Source::Todoist(_)) && !self.fetching && !blocked && due && quiet {
            self.sync(env);
        }
    }

    fn render(&mut self, ui: &Dashboard, env: &Env, tiles: &[TileUse], full: bool) {
        let out = ui.global::<TodosView>();
        if full {
            // Every show starts calm: no half-typed task or open sheet.
            self.adding_slot = -1;
            self.draft_error.clear();
            out.set_draft(SharedString::new());
            if self.detail.as_ref().is_some_and(|detail| !detail.saving) {
                self.detail = None;
            }
        }
        if self.clear_draft {
            self.clear_draft = false;
            out.set_draft(SharedString::new());
        }
        out.set_adding_slot(self.adding_slot);
        out.set_draft_error(self.draft_error.as_str().into());
        out.set_draft_busy(self.draft_busy);
        let todoist = matches!(self.options.provider, Provider::Todoist);
        out.set_eyebrow(if todoist { "TODOS · TODOIST" } else { "TODOS" }.into());
        out.set_draft_hint(
            if todoist { "Add a task · e.g. Call Sam tomorrow p2" } else { "Add a task · p1–p4, today, tomorrow" }.into(),
        );

        let today = chrono::Local::now().date_naive();
        let deleting: HashSet<String> = self.deleting.keys().cloned().collect();
        let counts = view::counts(&self.tasks, today, &deleting);
        let (state, notice) = match &self.blocker {
            Some(blocker) => (STATE_NOTICE, notice(blocker)),
            None if !self.loaded => (STATE_LOADING, TodoNotice::default()),
            None if counts.open == 0 && self.recent.is_empty() && deleting.is_empty() && !self.has_visible_done() => {
                (STATE_CLEAR, TodoNotice::default())
            }
            None => (STATE_TASKS, TodoNotice::default()),
        };
        out.set_state(state);
        out.set_open_count(counts.open as i32);
        out.set_late_count(counts.late as i32);
        out.set_notice(notice);
        out.set_subtitle(match state {
            STATE_NOTICE => "NEEDS ATTENTION".into(),
            STATE_LOADING => "LOADING".into(),
            _ => view::subtitle(&counts).into(),
        });
        out.set_dot(match (&self.blocker, &self.stale) {
            (Some(_), _) => 2,
            (None, Some(_)) => 1,
            _ => 0,
        });
        out.set_empty_title("All clear".into());
        out.set_empty_body(match &self.options.filter {
            Some(_) => "Nothing matches your Todoist filter. Press + to add a task.".into(),
            None => "Nothing open. Press + to add a task.".into(),
        });
        let (status, status_action) = match (&self.write_error, &self.stale) {
            (Some(error), _) => (error.clone(), 0),
            (None, Some(reason)) => {
                let age = self.fetched_at.and_then(|at| at.elapsed().ok());
                (view::stale_status(reason, age), ACTION_RETRY)
            }
            _ => (String::new(), 0),
        };
        out.set_status(status.into());
        out.set_status_action(status_action);
        let shown = self.render_sheet(&out, today, state);
        if self.sheet_shown && !shown {
            // The sheet held the keyboard; give it back to the window keys.
            ui.global::<crate::HostApi>().invoke_return_focus();
        }
        self.sheet_shown = shown;

        // Rows only change with the data, the date (labels) or the clock format.
        let key = (self.generation, today, env.settings.clock.hour24);
        if !full && self.rendered == Some(key) {
            return;
        }
        self.rendered = Some(key);
        let recent: HashSet<String> = self.recent.iter().map(|(id, _)| id.clone()).collect();
        let cx = view::Context {
            today,
            hour24: env.settings.clock.hour24,
            hide_done: self.options.hide_done,
            sort: self.options.sort,
            recent: &recent,
            deleting: &deleting,
            busy: &self.busy,
        };
        if let Some(detail) = &self.detail {
            let subtasks: Vec<Task> = self.tasks.iter().filter(|task| task.parent_id.as_deref() == Some(detail.id.as_str())).cloned().collect();
            let rows = view::list_rows(&subtasks, &view::Context { hide_done: false, ..cx });
            let rows: Vec<view::Row> = rows.into_iter().filter(|row| row.kind == view::Kind::Task).collect();
            out.set_d_subtasks(rows_model(rows));
        }
        let wants = |id: &str| tiles.iter().any(|tile| tile.variant.id == id);
        if wants("list") {
            if ui.global::<crate::Desktop>().get_playful() {
                let list = view::playful_list(&self.tasks, &cx);
                out.set_rows(rows_model(list.open));
                out.set_completed(rows_model(list.done));
                out.set_done_count(list.done_count as i32);
            } else {
                out.set_rows(rows_model(view::list_rows(&self.tasks, &cx)));
            }
        }
        if wants("focus") {
            let (next, then) = view::focus_rows(&self.tasks, &cx, FOCUS_THEN);
            out.set_has_next(next.is_some());
            out.set_next(next.map(slint_row).unwrap_or_default());
            out.set_then(rows_model(then));
        }
        if wants("matrix") {
            let cells: Vec<TodoCell> = view::matrix_cells(&self.tasks, &cx, CELL_ROWS)
                .into_iter()
                .map(|cell| TodoCell {
                    label: cell.quadrant.label().into(),
                    tone: cell.quadrant.index() as i32,
                    count: cell.count as i32,
                    rows: rows_model(cell.rows),
                })
                .collect();
            out.set_cells(ModelRc::new(VecModel::from(cells)));
        }
    }
}

impl Todos {
    fn has_visible_done(&self) -> bool {
        !self.options.hide_done && self.tasks.iter().any(|task| task.done)
    }

    /// Fills the sheet; false when it is closed.
    fn render_sheet(&mut self, out: &TodosView, today: chrono::NaiveDate, state: i32) -> bool {
        // A notice (token rejected, file broken) replaces everything.
        if state == STATE_NOTICE {
            self.detail = None;
        }
        // The task may have been completed or deleted elsewhere meanwhile.
        if let Some(detail) = &self.detail {
            if !detail.saving && self.task(&detail.id).is_none() {
                self.detail = None;
                self.write_error = Some("That task was completed or deleted elsewhere".to_string());
            }
        }
        let local = matches!(self.source, Source::Local(_));
        let task = self.detail.as_ref().and_then(|detail| self.task(&detail.id)).cloned();
        let (Some(detail), Some(task)) = (&mut self.detail, task) else {
            out.set_sheet_open(false);
            return false;
        };
        if let Some(form) = detail.push.take() {
            if !detail.push_schedule_only {
                out.set_d_title(form.title.into());
                out.set_d_notes(form.notes.into());
            }
            out.set_d_priority(form.priority as i32);
            out.set_d_date(form.date.into());
            out.set_d_time(form.time.into());
            detail.push_schedule_only = false;
        }
        out.set_d_source(if local { "TASK · LOCAL" } else { "TASK · TODOIST" }.into());
        out.set_d_matrix(detail.matrix);
        out.set_d_quadrant(model::quadrant(&task, today).index() as i32);
        out.set_d_repeat(task.repeat.clone().unwrap_or_default().into());
        out.set_d_note_task(task.note);
        out.set_d_done(task.done);
        out.set_d_saving(detail.saving);
        out.set_d_error(detail.error.as_str().into());
        out.set_d_hint(detail.hint.as_str().into());
        // The fields edit the Markdown as stored; under them it is drawn,
        // with links that open (bare addresses included).
        let title = markup::title(&task.title, true);
        out.set_d_title_saved(task.title.as_str().into());
        out.set_d_title_rich(title.rich);
        out.set_d_title_styled(title.styled);
        let notes = markup::notes(&task.description);
        out.set_d_notes_saved(task.description.as_str().into());
        out.set_d_notes_rich(notes.is_some());
        out.set_d_notes_styled(notes.unwrap_or_default());
        let subtasks = self.tasks.iter().filter(|other| other.parent_id.as_deref() == Some(task.id.as_str()) && !other.done).count();
        out.set_d_delete_note(
            match (local, subtasks) {
                (true, _) => "Deleting keeps it on screen with Undo for a few seconds.".to_string(),
                (false, 0) => "Todoist can't undelete: Dwell waits a few seconds, with Undo, before it deletes.".to_string(),
                (false, 1) => "Also deletes its subtask. Dwell waits a few seconds, with Undo, before it deletes.".to_string(),
                (false, n) => format!("Also deletes its {n} subtasks. Dwell waits a few seconds, with Undo, before it deletes."),
            }
            .into(),
        );
        let format = |date: chrono::NaiveDate| date.format("%Y-%m-%d").to_string();
        out.set_d_today(format(today).into());
        out.set_d_tomorrow(format(today + chrono::Days::new(1)).into());
        out.set_d_next_week(format(today + chrono::Days::new(7)).into());
        out.set_sheet_open(true);
        true
    }
}

const STATE_TASKS: i32 = 0;
const STATE_LOADING: i32 = 1;
const STATE_NOTICE: i32 = 2;
const STATE_CLEAR: i32 = 3;

fn notice(blocker: &Blocker) -> TodoNotice {
    let settings = "Open settings";
    let (title, body, action, action_id, second, second_id) = match blocker {
        Blocker::NoToken { dev: false } => (
            "Connect Todoist",
            "Paste your API token (Todoist › Settings › Integrations › Developer) into Settings › Todoist token. Dwell keeps it in Windows Credential Manager, not in settings.json."
                .to_string(),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::NoToken { dev: true } => (
            "Connect Todoist",
            "--dev runs don't read Windows Credential Manager, so the Todoist token isn't available here. Run Dwell normally to see your tasks.".to_string(),
            "",
            0,
            "",
            0,
        ),
        Blocker::TokenUnreadable(error) => (
            "Can't read the Todoist token",
            format!("Windows Credential Manager said: {error}. Paste the token into Settings again."),
            settings,
            ACTION_SETTINGS,
            "Retry",
            ACTION_RETRY,
        ),
        Blocker::UnknownProvider(name) => (
            "Unknown task source",
            format!("\"provider\" is \"{name}\". Pick This PC or Todoist in Settings."),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::TokenRejected => (
            "Todoist rejected the token",
            "It may have been revoked or mistyped. Copy a fresh one from Todoist › Settings › Integrations › Developer into Settings › Todoist token."
                .to_string(),
            settings,
            ACTION_SETTINGS,
            "Retry",
            ACTION_RETRY,
        ),
        Blocker::FilterRejected(message) => (
            "Todoist didn't accept the filter",
            format!("{message}. Fix \"filter\" in settings.json, or remove it to show all tasks."),
            settings,
            ACTION_SETTINGS,
            "Retry",
            ACTION_RETRY,
        ),
        Blocker::LocalBroken(problem) => (
            "Your task list can't be read",
            format!("{problem}. Dwell won't change the file until it reads again; fix or remove {} in the Dwell folder.", local::FILE),
            "Retry",
            ACTION_RETRY,
            "",
            0,
        ),
        Blocker::Unreachable(message) => {
            (
                "Can't reach Todoist",
                format!("{message}. Dwell tries again every minute while the dashboard is open."),
                "Retry",
                ACTION_RETRY,
                "",
                0,
            )
        }
    };
    TodoNotice {
        title: title.into(),
        body: body.into(),
        action: action.into(),
        action_id,
        second: second.into(),
        second_id,
    }
}

fn slint_row(row: view::Row) -> TodoRow {
    TodoRow {
        kind: row.kind as i32,
        id: row.id.into(),
        title: row.title.into(),
        rich: row.rich,
        styled: row.styled,
        meta: row.meta.into(),
        tone: row.tone as i32,
        priority: row.priority as i32,
        subtasks: row.subtasks as i32,
        done: row.done,
        undoable: row.undoable,
        busy: row.busy,
        note: row.note,
        deleted: row.deleted,
    }
}

fn rows_model(rows: Vec<view::Row>) -> ModelRc<TodoRow> {
    ModelRc::new(VecModel::from(rows.into_iter().map(slint_row).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests;
