//! The todos widget: a calm, glanceable task list from a local file or
//! Todoist, with completing (and undoing) and adding tasks.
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
//! `todos-todoist.json` (the last Todoist list, shown at once on the next
//! launch and while offline).

pub mod local;
mod model;
mod todoist;
mod view;

use super::{Env, TileUse, VariantSpec, Wake, Widget, WidgetSpec};
use crate::{Dashboard, TodoCell, TodoNotice, TodoRow, TodosView};
use model::{Sort, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashSet;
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
};

/// Todoist is re-read this often while the dashboard is open.
const REFRESH: Duration = Duration::from_secs(2 * 60);
/// Back-off after a failed refresh.
const RETRY: Duration = Duration::from_secs(60);
/// How long a completed task stays on screen with Undo.
const UNDO_WINDOW: Duration = Duration::from_secs(6);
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
    Listed { epoch: u64, result: Result<Vec<Task>, todoist::Failure> },
    Closed { id: String, result: Result<(), todoist::Failure> },
    Reopened { id: String, result: Result<(), todoist::Failure> },
    Added { result: Result<Task, todoist::Failure> },
}

/// Clicks and key presses from the tile, queued by the Slint callbacks.
enum Action {
    Complete(String),
    Undo(String),
    OpenAdd(i32),
    CancelAdd,
    Submit(String),
    Retry,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    #[serde(default)]
    filter: Option<String>,
    fetched_at: SystemTime,
    tasks: Vec<Task>,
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
    /// Bumped by every write; a list fetched before the latest write is
    /// discarded so a just-completed task doesn't reappear.
    epoch: u64,
    /// The last refresh failed; the list on screen is older.
    stale: Option<String>,
    write_error: Option<String>,
    /// Completed in the undo window, with when.
    recent: Vec<(String, Instant)>,
    /// Requests in flight, by task id.
    busy: HashSet<String>,
    /// Undo pressed while the close request was still in flight.
    undo_after_close: HashSet<String>,
    adding_slot: i32,
    draft_error: String,
    draft_busy: bool,
    clear_draft: bool,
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
            epoch: 0,
            stale: None,
            write_error: None,
            recent: Vec::new(),
            busy: HashSet::new(),
            undo_after_close: HashSet::new(),
            adding_slot: -1,
            draft_error: String::new(),
            draft_busy: false,
            clear_draft: false,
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
        self.stale = None;
        self.write_error = None;
        self.recent.clear();
        self.busy.clear();
        self.undo_after_close.clear();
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
            self.loaded = true;
            self.changed();
        }
    }

    fn save_cache(&self, env: &Env) {
        if !env.persist {
            return;
        }
        let cache = Cache {
            filter: self.options.filter.clone(),
            fetched_at: self.fetched_at.unwrap_or_else(SystemTime::now),
            tasks: self.tasks.clone(),
        };
        // Best effort: losing it only costs a loading state next launch.
        if let Ok(text) = serde_json::to_string(&cache) {
            let _ = crate::settings::store::write_atomic(&env.data_dir.join(CACHE_FILE), &text);
        }
    }

    fn save_local(&mut self, env: &Env) {
        let Source::Local(path) = &self.source else {
            return;
        };
        if !env.persist {
            return;
        }
        if let Err(error) = local::save(path, &self.tasks, now_ms()) {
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

    fn fetch(&mut self, env: &Env) {
        let Source::Todoist(token) = &self.source else {
            return;
        };
        self.fetching = true;
        let (http, token, filter, epoch) = (self.http.clone(), token.clone(), self.options.filter.clone(), self.epoch);
        self.spawn(env.wake, move || Event::Listed { epoch, result: todoist::list(http.as_ref(), &token, filter.as_deref()) });
    }

    fn title_of(&self, id: &str) -> String {
        self.tasks.iter().find(|task| task.id == id).map(|task| model::plain_title(&task.title)).unwrap_or_default()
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
            self.changed();
        } else {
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

    fn undo(&mut self, id: &str, env: &Env) {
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
                });
                self.save_local(env);
                self.draft_error.clear();
                self.clear_draft = true;
                self.changed();
            }
            Source::Todoist(token) => {
                self.draft_busy = true;
                self.draft_error.clear();
                let (http, token, text) = (self.http.clone(), token.clone(), text.to_string());
                self.spawn(env.wake, move || Event::Added { result: todoist::quick_add(http.as_ref(), &token, &text) });
            }
            Source::None => self.draft_error = "Fix the problem above first; tasks can't be added yet.".to_string(),
        }
    }

    fn collect(&mut self, env: &Env) {
        let events: Vec<Event> = self.inbox.lock().map(|mut events| events.drain(..).collect()).unwrap_or_default();
        for event in events {
            match event {
                Event::Listed { epoch, result } => self.listed(epoch, result, env),
                Event::Closed { id, result } => {
                    self.busy.remove(&id);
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
                    if let Err(failure) = result {
                        // It stays completed in Todoist; say so and drop the row.
                        self.tasks.retain(|task| task.id != id);
                        self.write_failed(&failure, "Couldn't undo; reopen it in Todoist".to_string());
                    }
                    self.changed();
                }
                Event::Added { result } => {
                    self.draft_busy = false;
                    match result {
                        Ok(task) => {
                            self.tasks.push(task);
                            self.epoch += 1;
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
            }
        }
    }

    fn write_failed(&mut self, failure: &todoist::Failure, what: String) {
        if *failure == todoist::Failure::Token {
            self.blocker = Some(Blocker::TokenRejected);
        } else {
            self.write_error = Some(format!("{what}: {}", failure.message()));
        }
    }

    fn listed(&mut self, epoch: u64, result: Result<Vec<Task>, todoist::Failure>, env: &Env) {
        self.fetching = false;
        if epoch != self.epoch {
            // Fetched before a write (or a settings change): ask again.
            self.next_fetch = None;
            return;
        }
        match result {
            Ok(mut tasks) => {
                // Keep just-completed rows on screen until their Undo expires.
                for (id, _) in &self.recent {
                    if let Some(task) = self.tasks.iter().find(|task| task.id == *id) {
                        if !tasks.iter().any(|fresh| fresh.id == *id) {
                            tasks.push(task.clone());
                        }
                    }
                }
                self.tasks = tasks;
                self.loaded = true;
                self.stale = None;
                self.write_error = None;
                self.blocker = None;
                self.fetched_at = Some(SystemTime::now());
                self.next_fetch = Some(Instant::now() + REFRESH);
                self.save_cache(env);
            }
            Err(failure) => {
                self.next_fetch = Some(Instant::now() + RETRY);
                match failure {
                    todoist::Failure::Token => self.blocker = Some(Blocker::TokenRejected),
                    todoist::Failure::Filter(message) => self.blocker = Some(Blocker::FilterRejected(message)),
                    other if self.loaded => self.stale = Some(other.message()),
                    other => self.blocker = Some(Blocker::Unreachable(other.message())),
                }
            }
        }
        self.changed();
    }

    /// Ends Undo windows. A Todoist task closed for good leaves the list
    /// (Todoist only lists open tasks); a local one moves to DONE.
    fn expire_recent(&mut self) {
        let expired: Vec<String> =
            self.recent.iter().filter(|(_, at)| at.elapsed() >= UNDO_WINDOW).map(|(id, _)| id.clone()).collect();
        if expired.is_empty() {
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
        self.changed();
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
        view.on_act(move |action| {
            if action == ACTION_RETRY {
                send(Action::Retry);
            }
        });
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
        if matches!(self.source, Source::Todoist(_)) && !self.fetching && !blocked && due {
            self.fetch(env);
        }
    }

    fn render(&mut self, ui: &Dashboard, env: &Env, tiles: &[TileUse], full: bool) {
        let out = ui.global::<TodosView>();
        if full {
            // Every show starts calm: no half-typed task left open.
            self.adding_slot = -1;
            self.draft_error.clear();
            out.set_draft(SharedString::new());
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
        let counts = view::counts(&self.tasks, today);
        let (state, notice) = match &self.blocker {
            Some(blocker) => (STATE_NOTICE, notice(blocker)),
            None if !self.loaded => (STATE_LOADING, TodoNotice::default()),
            None if counts.open == 0 && self.recent.is_empty() && !self.has_visible_done() => (STATE_CLEAR, TodoNotice::default()),
            None => (STATE_TASKS, TodoNotice::default()),
        };
        out.set_state(state);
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
            busy: &self.busy,
        };
        let wants = |id: &str| tiles.iter().any(|tile| tile.variant.id == id);
        if wants("list") {
            out.set_rows(rows_model(view::list_rows(&self.tasks, &cx)));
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
                    tone: model::Quadrant::ALL.iter().position(|q| *q == cell.quadrant).unwrap_or(3) as i32,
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
}

const STATE_TASKS: i32 = 0;
const STATE_LOADING: i32 = 1;
const STATE_NOTICE: i32 = 2;
const STATE_CLEAR: i32 = 3;

fn notice(blocker: &Blocker) -> TodoNotice {
    let settings = "Open settings.json";
    let (title, body, action, action_id, second, second_id) = match blocker {
        Blocker::NoToken { dev: false } => (
            "Connect Todoist",
            "Paste your API token (Todoist › Settings › Integrations › Developer) into \"widgets\" › \"todos\" › \"apiToken\" in settings.json. Dwell moves it into Windows Credential Manager when you save."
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
            format!("Windows Credential Manager said: {error}. Paste the token into settings.json again."),
            settings,
            ACTION_SETTINGS,
            "Retry",
            ACTION_RETRY,
        ),
        Blocker::UnknownProvider(name) => (
            "Unknown task source",
            format!("\"provider\" is \"{name}\". Use \"local\" for a list kept on this PC, or \"todoist\"."),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::TokenRejected => (
            "Todoist rejected the token",
            "It may have been revoked or mistyped. Copy a fresh one from Todoist › Settings › Integrations › Developer into \"apiToken\" in settings.json."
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
        meta: row.meta.into(),
        tone: row.tone as i32,
        priority: row.priority as i32,
        subtasks: row.subtasks as i32,
        done: row.done,
        undoable: row.undoable,
        busy: row.busy,
        note: row.note,
    }
}

fn rows_model(rows: Vec<view::Row>) -> ModelRc<TodoRow> {
    ModelRc::new(VecModel::from(rows.into_iter().map(slint_row).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::model::tests::task;
    use super::todoist::tests::Script;
    use super::*;
    use crate::secrets::MemoryStore;
    use crate::settings::Settings;
    use serde_json::json;

    struct Harness {
        settings: Settings,
        options: Map<String, Value>,
        secrets: MemoryStore,
        dir: PathBuf,
        persist: bool,
        wake: Wake,
    }

    impl Harness {
        fn new(name: &str, options: Value) -> Harness {
            let dir = std::env::temp_dir().join(format!("dwell-todos-widget-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Harness {
                settings: Settings::default(),
                options: options.as_object().unwrap().clone(),
                secrets: MemoryStore::default(),
                dir,
                persist: true,
                wake: Wake::new(|| {}),
            }
        }

        fn env(&self) -> Env<'_> {
            Env {
                settings: &self.settings,
                options: &self.options,
                secrets: &self.secrets,
                data_dir: &self.dir,
                persist: self.persist,
                daemon: true,
                wake: &self.wake,
            }
        }

        /// Runs `update` until background requests have answered.
        fn settle(&self, widget: &mut Todos) {
            for _ in 0..200 {
                widget.update(&self.env(), &[], false);
                let idle = !widget.fetching && widget.busy.is_empty() && !widget.draft_busy;
                if idle && widget.inbox.lock().unwrap().is_empty() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("requests never finished");
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn todoist(name: &str) -> Harness {
        let harness = Harness::new(name, json!({ "provider": "todoist", "apiToken": { "secret": "todos.apiToken" } }));
        crate::secrets::SecretStore::set(&harness.secrets, "todos.apiToken", "made-up-token").unwrap();
        harness
    }

    fn scripted(replies: Vec<Result<(u16, &str), &str>>) -> (Todos, Arc<Script>) {
        let script = Arc::new(Script::new(replies));
        (Todos::with_http(script.clone()), script)
    }

    #[test]
    fn options_read_the_imported_kotlin_names() {
        let options = Options::parse(json!({ "provider": "todoist", "hideDone": true, "sort": "newest" }).as_object().unwrap());
        assert_eq!(options, Options { provider: Provider::Todoist, hide_done: true, sort: Sort::Newest, filter: None });
        let fallback = Options::parse(json!({ "sort": "random", "filter": "  " }).as_object().unwrap());
        assert_eq!((fallback.provider, fallback.sort, fallback.filter), (Provider::Local, Sort::Manual, None));
        assert_eq!(Options::parse(json!({ "provider": "jira" }).as_object().unwrap()).provider, Provider::Unknown("jira".into()));
    }

    #[test]
    fn todoist_without_a_token_asks_for_one_and_never_falls_back_to_local() {
        let harness = Harness::new("no-token", json!({ "provider": "todoist" }));
        let (mut widget, script) = scripted(vec![]);
        harness.settle(&mut widget);
        assert_eq!(widget.blocker, Some(Blocker::NoToken { dev: false }));
        assert!(script.sent().is_empty());
        widget.act(Action::Submit("Buy milk".into()), &harness.env());
        assert!(!widget.draft_error.is_empty());
        assert!(!harness.dir.join(local::FILE).exists());
    }

    #[test]
    fn todoist_lists_and_caches() {
        let harness = todoist("list");
        let (mut widget, script) = scripted(vec![Ok((200, r#"{"results":[{"id":"t1","content":"Made-up task"}],"next_cursor":null}"#))]);
        harness.settle(&mut widget);
        assert_eq!(script.sent().len(), 1);
        assert!(widget.loaded && widget.blocker.is_none());
        assert_eq!(widget.tasks[0].title, "Made-up task");
        let cache: Cache = serde_json::from_str(&std::fs::read_to_string(harness.dir.join(CACHE_FILE)).unwrap()).unwrap();
        assert_eq!(cache.tasks.len(), 1);

        // A new widget shows the cached list before its own fetch answers.
        let (mut again, _) = scripted(vec![Err("Can't reach Todoist")]);
        again.configure(&harness.env());
        assert!(again.loaded);
        harness.settle(&mut again);
        assert_eq!(again.tasks.len(), 1);
        assert_eq!(again.stale.as_deref(), Some("Can't reach Todoist"));
        assert!(again.blocker.is_none());
    }

    #[test]
    fn dev_runs_write_no_cache() {
        let mut harness = todoist("dev-cache");
        harness.persist = false;
        let (mut widget, _) = scripted(vec![Ok((200, r#"{"results":[],"next_cursor":null}"#))]);
        harness.settle(&mut widget);
        assert!(widget.loaded);
        assert!(!harness.dir.join(CACHE_FILE).exists());
    }

    #[test]
    fn rejected_token_and_unreachable_without_data_block_the_list() {
        let harness = todoist("blocked");
        let (mut widget, _) = scripted(vec![Ok((401, ""))]);
        harness.settle(&mut widget);
        assert_eq!(widget.blocker, Some(Blocker::TokenRejected));
        // No more requests while the token is known bad.
        widget.next_fetch = None;
        harness.settle(&mut widget);

        let (mut offline, _) = scripted(vec![Err("Can't reach Todoist")]);
        harness.settle(&mut offline);
        assert_eq!(offline.blocker, Some(Blocker::Unreachable("Can't reach Todoist".into())));
    }

    #[test]
    fn completing_closes_in_todoist_and_undo_reopens() {
        let harness = todoist("complete");
        let page = r#"{"results":[{"id":"t1","content":"Made-up"},{"id":"t2","content":"Other"}],"next_cursor":null}"#;
        let (mut widget, script) = scripted(vec![Ok((200, page)), Ok((204, "")), Ok((204, ""))]);
        harness.settle(&mut widget);
        widget.act(Action::Complete("t1".into()), &harness.env());
        assert!(widget.tasks[0].done && widget.busy.contains("t1"));
        harness.settle(&mut widget);
        widget.act(Action::Undo("t1".into()), &harness.env());
        harness.settle(&mut widget);
        assert!(!widget.tasks[0].done);
        let urls: Vec<String> = script.sent().into_iter().map(|(_, url, _)| url).collect();
        assert!(urls[1].ends_with("/tasks/t1/close"), "{urls:?}");
        assert!(urls[2].ends_with("/tasks/t1/reopen"), "{urls:?}");
    }

    #[test]
    fn undo_pressed_before_the_close_answers_reopens_afterwards() {
        let harness = todoist("undo-race");
        let page = r#"{"results":[{"id":"t1","content":"Made-up"}],"next_cursor":null}"#;
        let (mut widget, script) = scripted(vec![Ok((200, page)), Ok((204, "")), Ok((204, ""))]);
        harness.settle(&mut widget);
        widget.act(Action::Complete("t1".into()), &harness.env());
        widget.act(Action::Undo("t1".into()), &harness.env());
        harness.settle(&mut widget);
        assert!(!widget.tasks[0].done);
        assert_eq!(script.sent().len(), 3);
    }

    #[test]
    fn a_failed_close_puts_the_task_back_and_says_so() {
        let harness = todoist("close-fails");
        let page = r#"{"results":[{"id":"t1","content":"Made-up"}],"next_cursor":null}"#;
        let (mut widget, _) = scripted(vec![Ok((200, page)), Ok((503, ""))]);
        harness.settle(&mut widget);
        widget.act(Action::Complete("t1".into()), &harness.env());
        harness.settle(&mut widget);
        assert!(!widget.tasks[0].done);
        assert!(widget.recent.is_empty());
        let error = widget.write_error.clone().unwrap();
        assert!(error.contains("Made-up") && error.contains("503"), "{error}");
    }

    #[test]
    fn a_list_fetched_before_a_write_is_discarded() {
        let harness = todoist("epoch");
        let (mut widget, _) = scripted(vec![Ok((204, ""))]);
        widget.configure(&harness.env());
        widget.tasks = vec![task("t1", "Made-up", 1, None)];
        widget.loaded = true;
        let stale_epoch = widget.epoch;
        widget.complete("t1", &harness.env());
        widget.listed(stale_epoch, Ok(vec![task("t1", "Made-up", 1, None)]), &harness.env());
        assert!(widget.tasks[0].done, "a pre-close list must not reopen the task");
        assert_eq!(widget.next_fetch, None);
    }

    #[test]
    fn quick_add_failures_keep_the_text_and_explain() {
        let harness = todoist("add");
        let (mut widget, _) = scripted(vec![Ok((200, r#"{"results":[],"next_cursor":null}"#)), Err("Can't reach Todoist")]);
        harness.settle(&mut widget);
        widget.act(Action::Submit("   ".into()), &harness.env());
        assert!(widget.draft_error.starts_with("Type a task first"));
        widget.act(Action::Submit("Call Sam tomorrow".into()), &harness.env());
        harness.settle(&mut widget);
        assert!(widget.draft_error.contains("Your text is kept"), "{}", widget.draft_error);
        assert!(!widget.clear_draft);
    }

    #[test]
    fn local_list_adds_completes_and_persists() {
        let harness = Harness::new("local", json!({}));
        let (mut widget, script) = scripted(vec![]);
        harness.settle(&mut widget);
        assert!(widget.loaded && widget.tasks.is_empty());
        widget.act(Action::Submit("Water the ferns tomorrow p1".into()), &harness.env());
        assert!(widget.clear_draft);
        let added = widget.tasks[0].clone();
        assert_eq!((added.title.as_str(), added.priority), ("Water the ferns", 4));
        assert!(added.due.is_some());
        widget.act(Action::Complete(added.id.clone()), &harness.env());
        let saved = local::load(&harness.dir.join(local::FILE)).unwrap().unwrap();
        assert!(saved[0].done);
        widget.act(Action::Undo(added.id), &harness.env());
        assert!(!local::load(&harness.dir.join(local::FILE)).unwrap().unwrap()[0].done);
        assert!(script.sent().is_empty());
    }

    #[test]
    fn a_broken_local_file_is_never_overwritten() {
        let harness = Harness::new("local-broken", json!({ "provider": "local" }));
        let path = harness.dir.join(local::FILE);
        std::fs::write(&path, "{ not json").unwrap();
        let (mut widget, _) = scripted(vec![]);
        harness.settle(&mut widget);
        assert!(matches!(widget.blocker, Some(Blocker::LocalBroken(_))));
        widget.act(Action::Submit("New task".into()), &harness.env());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn expired_undo_drops_closed_todoist_tasks() {
        let harness = todoist("expire");
        let (mut widget, _) = scripted(vec![]);
        widget.configure(&harness.env());
        let mut done = task("t1", "Made-up", 1, None);
        done.done = true;
        widget.tasks = vec![done, task("t2", "Other", 1, None)];
        widget.recent = vec![("t1".into(), Instant::now() - UNDO_WINDOW)];
        widget.expire_recent();
        assert_eq!(widget.tasks.len(), 1);
        assert!(widget.recent.is_empty());
    }

    #[test]
    fn notices_name_the_fix() {
        let no_token = notice(&Blocker::NoToken { dev: false });
        assert!(no_token.body.contains("apiToken"));
        assert_eq!(no_token.action_id, ACTION_SETTINGS);
        assert!(notice(&Blocker::NoToken { dev: true }).body.contains("--dev"));
        assert_eq!(notice(&Blocker::Unreachable("x".into())).action_id, ACTION_RETRY);
    }
}
