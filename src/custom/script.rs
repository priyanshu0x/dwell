//! Widget scripts: portable logic in Rhai (https://rhai.rs), run inside
//! Dwell's process. A script can't touch files, start programs, read
//! environment variables, open sockets or load code: the language has none
//! of that, `eval` is switched off, modules are compiled out, and the only
//! way out is the host API registered here, which is the same on every OS.
//!
//! Containment: each run gets its own engine on its own thread (with a
//! large stack), an operation budget, call-depth, expression-depth and
//! value-size limits, a wall-clock deadline checked between operations, a
//! cap on how much the process heap may grow while it runs, and HTTP
//! requests that can't outlive the deadline. What the sandbox can't do is
//! listed in docs/custom-widgets.md (Safety).

use super::extract::{self, Format};
use super::http::{self, Method};
use rhai::{Array, CallFnOptions, Dynamic, Engine, EvalAltResult, ImmutableString, Position, Scope, AST, FLOAT, INT};
use serde_json::{Map, Value as Json};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Limits of one run. Documented in docs/custom-widgets.md; keep in step.
pub const MAX_OPERATIONS: u64 = 5_000_000;
pub const MAX_CALL_LEVELS: usize = 32;
pub const MAX_STRING: usize = 4 * 1024 * 1024;
pub const MAX_ARRAY: usize = 20_000;
pub const MAX_MAP: usize = 20_000;
pub const MAX_VARIABLES: usize = 512;
pub const MAX_FUNCTIONS: usize = 256;
pub const MAX_MEMORY: usize = 128 * 1024 * 1024;
pub const MAX_REQUESTS: usize = 60;
pub const MAX_SCRIPT_BYTES: u64 = 256 * 1024;
pub const MAX_STORE: usize = 256 * 1024;
pub const MAX_TIMEOUT: u64 = 60;
const MAX_LOG_LINES: usize = 100;
const MAX_LOG_LINE: usize = 300;
const MAX_JSON_DEPTH: usize = 64;
/// Reserved, not committed: deep data and recursion stay far from it.
const STACK_SIZE: usize = 64 * 1024 * 1024;
/// How long past its deadline a run may take to notice before it is abandoned.
const GRACE: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: u64 = 15;

// ── heap accounting ─────────────────────────────────────────────────

/// Counts heap bytes so a script that hoards memory can be stopped (Rhai
/// limits each value's size, not how many values a script keeps). Each
/// running script claims a slot keyed by its OS thread id, and only that
/// thread's allocations count against it, so five widgets refreshing at
/// once don't stop each other. Without a thread id (systems other than
/// Windows, for now) the whole process's growth counts. Thread-locals
/// can't be used here: they may allocate on first use.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
const SLOTS: usize = 32;
static WATCHED: AtomicUsize = AtomicUsize::new(0);
static SLOT_THREADS: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static SLOT_BYTES: [AtomicIsize; SLOTS] = [const { AtomicIsize::new(0) }; SLOTS];

fn thread_id() -> u32 {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Threading::GetCurrentThreadId()
    }
    #[cfg(not(windows))]
    0
}

fn account(delta: isize) {
    if delta >= 0 {
        LIVE.fetch_add(delta as usize, Ordering::Relaxed);
    } else {
        LIVE.fetch_sub(delta.unsigned_abs(), Ordering::Relaxed);
    }
    if WATCHED.load(Ordering::Relaxed) == 0 {
        return;
    }
    let id = thread_id();
    if id == 0 {
        return;
    }
    for (thread, bytes) in SLOT_THREADS.iter().zip(&SLOT_BYTES) {
        if thread.load(Ordering::Relaxed) == id {
            bytes.fetch_add(delta, Ordering::Relaxed);
            return;
        }
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            account(layout.size() as isize);
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc_zeroed(layout);
        if !pointer.is_null() {
            account(layout.size() as isize);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
        account(-(layout.size() as isize));
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = System.realloc(pointer, layout, new_size);
        if !moved.is_null() {
            account(new_size as isize - layout.size() as isize);
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How much the heap grew for the script on the current thread.
struct Watch {
    slot: Option<usize>,
    base: usize,
}

impl Watch {
    fn start() -> Watch {
        let id = thread_id();
        let slot = (id != 0)
            .then(|| SLOT_THREADS.iter().position(|thread| thread.compare_exchange(0, id, Ordering::SeqCst, Ordering::SeqCst).is_ok()))
            .flatten();
        if let Some(slot) = slot {
            SLOT_BYTES[slot].store(0, Ordering::SeqCst);
            WATCHED.fetch_add(1, Ordering::SeqCst);
        }
        Watch { slot, base: LIVE.load(Ordering::Relaxed) }
    }

    fn grown(&self) -> usize {
        match self.slot {
            Some(slot) => SLOT_BYTES[slot].load(Ordering::Relaxed).max(0) as usize,
            None => LIVE.load(Ordering::Relaxed).saturating_sub(self.base),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            WATCHED.fetch_sub(1, Ordering::SeqCst);
            SLOT_THREADS[slot].store(0, Ordering::SeqCst);
        }
    }
}

// ── jobs and outcomes ───────────────────────────────────────────────

/// One run: the data script, or an action.
#[derive(Clone, Debug)]
pub struct Job {
    pub dir: PathBuf,
    /// Relative to `dir`.
    pub file: String,
    /// An action that names a function: called with the action's argument.
    pub function: Option<String>,
    /// (action name, argument) for actions; `arg` and `action` in the script.
    pub action: Option<(String, String)>,
    /// The manifest's `network`: the only hosts requests may go to.
    pub hosts: Vec<String>,
    /// Declared secrets and their values (None: not set).
    pub secrets: Vec<(String, Option<String>)>,
    pub options: Map<String, Json>,
    pub cache_dir: PathBuf,
    pub hour24: bool,
    pub timeout: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// `script.compile`, `script.runtime`, `script.timeout`, `script.limit`,
    /// `script.result`, `script.read`, `script.crash`.
    pub code: &'static str,
    pub message: String,
    pub fix: String,
    pub file: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl Failure {
    fn new(code: &'static str, file: &str, message: impl Into<String>, fix: impl Into<String>) -> Failure {
        Failure { code, message: message.into(), fix: fix.into(), file: file.to_string(), line: None, column: None }
    }

    fn at(mut self, position: Position) -> Failure {
        self.line = position.line();
        self.column = position.position();
        self
    }

    /// `data.rhai:12:5: message`, for a tile.
    pub fn short(&self) -> String {
        let mut place = self.file.clone();
        if let Some(line) = self.line {
            place.push_str(&format!(":{line}"));
            if let Some(column) = self.column {
                place.push_str(&format!(":{column}"));
            }
        }
        if place.is_empty() {
            self.message.clone()
        } else {
            format!("{place}: {}", self.message)
        }
    }

    pub fn to_problem(&self) -> super::problem::Problem {
        let problem = super::problem::Problem::error(self.code, &self.file, &self.message, &self.fix);
        match (self.line, self.column) {
            (Some(line), Some(column)) => problem.at(line, column),
            (Some(line), None) => problem.at(line, 1),
            _ => problem,
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    /// The data (an object) for a data run; `Json::Null` for an action.
    pub result: Result<Json, Failure>,
    pub log: Vec<String>,
    /// One line per request: method, address (secrets hidden), status, time, size.
    pub requests: Vec<String>,
    pub elapsed: Duration,
    pub operations: u64,
}

impl Outcome {
    fn failed(failure: Failure, elapsed: Duration) -> Outcome {
        Outcome { result: Err(failure), log: Vec::new(), requests: Vec::new(), elapsed, operations: 0 }
    }
}

/// Runs a script on its own thread and waits for it, at most its timeout
/// plus a grace period; a run that overstays is told to stop and abandoned.
/// Blocking: call it off the UI thread.
pub fn run(job: Job) -> Outcome {
    let started = Instant::now();
    let cancel = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = mpsc::channel();
    let wait = job.timeout + GRACE;
    let file = job.file.clone();
    let flag = cancel.clone();
    let spawned = std::thread::Builder::new().name("widget-script".into()).stack_size(STACK_SIZE).spawn(move || {
        let _ = sender.send(execute(job, flag));
    });
    if let Err(error) = spawned {
        return Outcome::failed(Failure::new("script.crash", &file, format!("couldn't start the script: {error}"), "Dwell tries again later."), started.elapsed());
    }
    match receiver.recv_timeout(wait) {
        Ok(outcome) => outcome,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            cancel.store(true, Ordering::SeqCst);
            Outcome::failed(
                Failure::new("script.timeout", &file, format!("the script didn't stop within {} s", wait.as_secs()), "It is probably waiting on something slow; make fewer requests or raise \"timeoutSeconds\" (at most 60)."),
                started.elapsed(),
            )
        }
        // The thread ended without an answer: it panicked (only possible
        // where panics unwind; release builds abort instead).
        Err(mpsc::RecvTimeoutError::Disconnected) => Outcome::failed(
            Failure::new("script.crash", &file, "the script made Dwell's script engine fail (an internal error)", "Report it with the script; meanwhile change the part of the script that triggers it."),
            started.elapsed(),
        ),
    }
}

/// Parses a script without running it: syntax and undeclared variables.
pub fn compile_only(dir: &Path, file: &str, action: bool) -> Result<AST, Failure> {
    let text = read_script(dir, file)?;
    let state = Rc::new(RefCell::new(State::empty()));
    let engine = engine(&state, Instant::now() + Duration::from_secs(5), Arc::new(AtomicBool::new(false)), Rc::new(std::cell::Cell::new(0)));
    let scope = base_scope(action.then(|| (String::new(), String::new())).as_ref());
    engine.compile_with_scope(&scope, &text).map_err(|error| parse_failure(file, &error))
}

/// The names (with parameter counts) of the functions a script defines.
pub fn functions(ast: &AST) -> Vec<(String, usize)> {
    ast.iter_functions().map(|function| (function.name.to_string(), function.params.len())).collect()
}

fn read_script(dir: &Path, file: &str) -> Result<String, Failure> {
    if !super::manifest::is_inside_relative(file) {
        return Err(Failure::new("script.read", file, format!("\"{file}\" isn't a file inside the widget folder"), "Use a relative path such as \"data.rhai\"."));
    }
    let path = dir.join(file);
    let inside = match (std::fs::canonicalize(&path), std::fs::canonicalize(dir)) {
        (Ok(path), Ok(dir)) => path.starts_with(dir),
        _ => false,
    };
    if !inside {
        return Err(Failure::new("script.read", file, format!("{file} doesn't exist in the widget folder"), "Create it, or fix the name in widget.json."));
    }
    match std::fs::metadata(&path) {
        Ok(meta) if meta.len() > MAX_SCRIPT_BYTES => {
            return Err(Failure::new("script.read", file, format!("{file} is larger than {} KB", MAX_SCRIPT_BYTES / 1024), "Scripts are small: keep data out of them (in the response, or the store)."))
        }
        _ => {}
    }
    let bytes = std::fs::read(&path).map_err(|error| Failure::new("script.read", file, format!("couldn't read {file}: {error}"), "Check the file."))?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes).to_vec();
    String::from_utf8(bytes).map_err(|_| Failure::new("script.read", file, format!("{file} is not UTF-8 text"), "Save it as UTF-8."))
}

fn base_scope(action: Option<&(String, String)>) -> Scope<'static> {
    let mut scope = Scope::new();
    if let Some((name, arg)) = action {
        scope.push_constant("action", name.clone());
        scope.push_constant("arg", arg.clone());
    }
    scope
}

fn execute(job: Job, cancel: Arc<AtomicBool>) -> Outcome {
    let started = Instant::now();
    let deadline = started + job.timeout;
    let state = Rc::new(RefCell::new(State::new(&job, deadline)));
    let operations = Rc::new(std::cell::Cell::new(0u64));
    let finish = |result: Result<Json, Failure>, state: &Rc<RefCell<State>>, operations: u64| {
        let mut state = state.borrow_mut();
        if state.log_dropped > 0 {
            let dropped = state.log_dropped;
            state.log.push(format!("({dropped} more log lines were dropped)"));
        }
        Outcome { result, log: std::mem::take(&mut state.log), requests: std::mem::take(&mut state.requests), elapsed: started.elapsed(), operations }
    };
    let text = match read_script(&job.dir, &job.file) {
        Ok(text) => text,
        Err(failure) => return finish(Err(failure), &state, 0),
    };
    let engine = engine(&state, deadline, cancel, operations.clone());
    let mut scope = base_scope(job.action.as_ref());
    let ast = match engine.compile_with_scope(&scope, &text) {
        Ok(ast) => ast,
        Err(error) => return finish(Err(parse_failure(&job.file, &error)), &state, 0),
    };
    let evaluated = match (&job.function, &job.action) {
        (Some(function), action) => {
            let arg = action.as_ref().map(|(_, arg)| arg.clone()).unwrap_or_default();
            engine.call_fn_with_options::<Dynamic>(CallFnOptions::new().eval_ast(false), &mut scope, &ast, function, (arg,))
        }
        (None, _) => engine.eval_ast_with_scope::<Dynamic>(&mut scope, &ast),
    };
    let result = match evaluated {
        Err(error) => {
            let fix = state.borrow_mut().last_fix.take();
            Err(eval_failure(&job.file, &error, fix, job.timeout, job.function.as_deref()))
        }
        Ok(_) if job.action.is_some() => Ok(Json::Null),
        Ok(value) => data_result(&job.file, &value),
    };
    drop(scope);
    drop(ast);
    drop(engine);
    finish(result, &state, operations.get())
}

fn data_result(file: &str, value: &Dynamic) -> Result<Json, Failure> {
    let fix = "End the script with a map of the properties: `#{ subtitle: \"3 open\", items: items }` (or `return #{ ... };`).";
    if value.is_unit() {
        return Err(Failure::new("script.result", file, "the script's result is () (nothing): its last statement isn't a value (a `let`, a loop, an `if` without `else`)", fix));
    }
    if !value.is_map() {
        return Err(Failure::new("script.result", file, format!("the script's result is {}, not a map", type_label(value)), fix));
    }
    to_json(value, "the result", 0).map_err(|why| Failure::new("script.result", file, why, "Put only text, numbers, true/false, (), arrays and maps in the result."))
}

// ── the engine ──────────────────────────────────────────────────────

/// What the host functions of one run share.
struct State {
    hosts: Vec<String>,
    secrets: Vec<(String, Option<String>)>,
    options: Map<String, Json>,
    cache_dir: PathBuf,
    hour24: bool,
    deadline: Instant,
    agent: Option<ureq::Agent>,
    requests: Vec<String>,
    log: Vec<String>,
    log_dropped: usize,
    /// The fix for the error a host function just raised.
    last_fix: Option<String>,
}

impl State {
    fn empty() -> State {
        State {
            hosts: Vec::new(),
            secrets: Vec::new(),
            options: Map::new(),
            cache_dir: PathBuf::new(),
            hour24: true,
            deadline: Instant::now(),
            agent: None,
            requests: Vec::new(),
            log: Vec::new(),
            log_dropped: 0,
            last_fix: None,
        }
    }

    fn new(job: &Job, deadline: Instant) -> State {
        State {
            hosts: job.hosts.iter().map(|host| host.trim().to_ascii_lowercase()).collect(),
            secrets: job.secrets.clone(),
            options: job.options.clone(),
            cache_dir: job.cache_dir.clone(),
            hour24: job.hour24,
            deadline,
            ..State::empty()
        }
    }

    fn secret_values(&self) -> Vec<String> {
        self.secrets.iter().filter_map(|(_, value)| value.clone()).filter(|value| !value.is_empty()).collect()
    }

    fn log(&mut self, text: &str) {
        if self.log.len() >= MAX_LOG_LINES {
            self.log_dropped += 1;
            return;
        }
        let text = http::redact(text, &self.secret_values());
        self.log.push(super::runner::clip(&text, MAX_LOG_LINE));
    }

    /// An error for the script, with the fix remembered for the report.
    fn fail(&mut self, message: impl Into<String>, fix: impl Into<String>) -> Box<EvalAltResult> {
        self.last_fix = Some(fix.into());
        EvalAltResult::ErrorRuntime(Dynamic::from(message.into()), Position::NONE).into()
    }
}

type Shared = Rc<RefCell<State>>;
type Fallible<T> = Result<T, Box<EvalAltResult>>;

fn engine(state: &Shared, deadline: Instant, cancel: Arc<AtomicBool>, operations: Rc<std::cell::Cell<u64>>) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_call_levels(MAX_CALL_LEVELS);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_string_size(MAX_STRING);
    engine.set_max_array_size(MAX_ARRAY);
    engine.set_max_map_size(MAX_MAP);
    engine.set_max_variables(MAX_VARIABLES);
    engine.set_max_functions(MAX_FUNCTIONS);
    // Undeclared variables are compile errors, found by `dwell widget check`.
    engine.set_strict_variables(true);
    engine.disable_symbol("eval");
    // Created on the thread that runs the script, which is the one it watches.
    let watch = Watch::start();
    engine.on_progress(move |count| {
        operations.set(count);
        if count % 256 == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Some(Dynamic::from("cancel"));
            }
            if Instant::now() >= deadline {
                return Some(Dynamic::from("time"));
            }
        }
        if watch.grown() > MAX_MEMORY {
            return Some(Dynamic::from("memory"));
        }
        None
    });
    let log = state.clone();
    engine.on_print(move |text| log.borrow_mut().log(text));
    let log = state.clone();
    engine.on_debug(move |text, _, _| log.borrow_mut().log(text));
    register(&mut engine, state);
    engine
}

fn register(engine: &mut Engine, state: &Shared) {
    let s = state.clone();
    engine.register_fn("log", move |value: Dynamic| s.borrow_mut().log(&display(&value)));

    // Options and settings.
    let s = state.clone();
    engine.register_fn("option", move |name: ImmutableString| option(&s, &name, Dynamic::UNIT));
    let s = state.clone();
    engine.register_fn("option", move |name: ImmutableString, default: Dynamic| option(&s, &name, default));
    let s = state.clone();
    engine.register_fn("options", move || -> Fallible<Dynamic> {
        let state = s.borrow();
        to_dynamic(&Json::Object(state.options.clone()), &mut Budget::default()).map_err(|why| EvalAltResult::ErrorRuntime(why.into(), Position::NONE).into())
    });
    let s = state.clone();
    engine.register_fn("hour24", move || s.borrow().hour24);

    // Time.
    engine.register_fn("now", || chrono::Utc::now().timestamp() as INT);
    let s = state.clone();
    engine.register_fn("parse_time", move |value: Dynamic| -> Fallible<INT> {
        let json = shallow_json(&value);
        match extract::as_time(&json) {
            Some(time) => Ok(time.timestamp() as INT),
            None => Err(s.borrow_mut().fail(
                format!("parse_time: {} is not a date", extract::describe(&json)),
                "Pass an ISO-8601 date (\"2026-12-07T08:30:00Z\", \"2026-12-07\") or a unix time in seconds or milliseconds.",
            )),
        }
    });
    for (name, format) in [
        ("format_bytes", Format::Bytes),
        ("format_ago", Format::Ago),
        ("format_age", Format::Age),
        ("format_date", Format::Date),
        ("format_time", Format::Time),
        ("format_datetime", Format::DateTime),
        ("format_number", Format::Number),
    ] {
        let s = state.clone();
        engine.register_fn(name, move |value: Dynamic| format_with(&s, name, format, &value, 0));
    }
    let s = state.clone();
    engine.register_fn("format_number", move |value: Dynamic, decimals: INT| format_with(&s, "format_number", Format::Number, &value, decimals.clamp(0, 6) as u32));
    let s = state.clone();
    engine.register_fn("strftime", move |value: Dynamic, pattern: ImmutableString| -> Fallible<String> {
        let json = shallow_json(&value);
        let bad_pattern = pattern.is_empty() || pattern.len() > 200 || chrono::format::StrftimeItems::new(&pattern).any(|item| matches!(item, chrono::format::Item::Error));
        let mut state = s.borrow_mut();
        if bad_pattern {
            return Err(state.fail(format!("strftime: \"{pattern}\" is not a valid date pattern"), "Use strftime codes, e.g. \"%a %d %b\" (Mon 07 Dec) or \"%H:%M\"."));
        }
        let Some(time) = extract::as_time(&json) else {
            return Err(state.fail(format!("strftime: {} is not a date", extract::describe(&json)), "Pass an ISO-8601 date or a unix time."));
        };
        use std::fmt::Write;
        let mut out = String::new();
        write!(out, "{}", time.format(&pattern)).map_err(|_| state.fail(format!("strftime: \"{pattern}\" can't format this date"), "Use simpler strftime codes."))?;
        Ok(out)
    });

    // JSON and text.
    let s = state.clone();
    engine.register_fn("parse_json", move |text: ImmutableString| -> Fallible<Dynamic> {
        let parsed: Json = serde_json::from_str(&text).map_err(|error| s.borrow_mut().fail(format!("parse_json: not valid JSON ({error})"), "Pass the text of a JSON document."))?;
        to_dynamic(&parsed, &mut Budget::default()).map_err(|why| s.borrow_mut().fail(format!("parse_json: {why}"), "Parse less data at once."))
    });
    let s = state.clone();
    engine.register_fn("to_json", move |value: Dynamic| -> Fallible<String> {
        let json = to_json(&value, "the value", 0).map_err(|why| s.borrow_mut().fail(format!("to_json: {why}"), "Pass only text, numbers, true/false, (), arrays and maps."))?;
        Ok(json.to_string())
    });
    engine.register_fn("join", |list: Array, separator: ImmutableString| -> Fallible<String> {
        let parts: Vec<String> = list.iter().map(display).collect();
        let length = parts.iter().map(String::len).sum::<usize>() + separator.len() * parts.len().saturating_sub(1);
        if length > MAX_STRING {
            return Err(too_large("the joined text"));
        }
        Ok(parts.join(&separator))
    });
    // Rhai's own replace builds the result before its size is checked, so
    // `s.replace("", big)` could ask for terabytes in one step. These
    // overrides (registered functions are found before the standard
    // library's) check first.
    engine.register_fn("replace", |text: &mut ImmutableString, find: ImmutableString, with: ImmutableString| -> Fallible<()> {
        if text.is_empty() {
            return Ok(());
        }
        let hits = if find.is_empty() { text.chars().count() + 1 } else { text.matches(find.as_str()).count() };
        if text.len().saturating_add(hits.saturating_mul(with.len())) > MAX_STRING {
            return Err(too_large("the replaced text"));
        }
        *text = text.replace(find.as_str(), &with).into();
        Ok(())
    });
    engine.register_fn("replace", |text: &mut ImmutableString, find: char, with: ImmutableString| -> Fallible<()> {
        let hits = text.matches(find).count();
        if text.len().saturating_add(hits.saturating_mul(with.len())) > MAX_STRING {
            return Err(too_large("the replaced text"));
        }
        *text = text.replace(find, &with).into();
        Ok(())
    });
    engine.register_fn("clip", |text: ImmutableString, max: INT| {
        let max = max.max(1) as usize;
        if text.chars().count() <= max {
            text.to_string()
        } else {
            text.chars().take(max - 1).chain(std::iter::once('…')).collect()
        }
    });
    engine.register_fn("url_encode", |text: ImmutableString| -> Fallible<String> {
        if text.len() > MAX_STRING / 3 {
            return Err(too_large("the text to encode"));
        }
        Ok(http::encode_component(&text))
    });
    engine.register_fn("take", |list: Array, count: INT| list.into_iter().take(count.max(0) as usize).collect::<Array>());
    engine.register_fn("sorted_by", |list: Array, field: ImmutableString| sorted(list, &field, false));
    engine.register_fn("sorted_by_desc", |list: Array, field: ImmutableString| sorted(list, &field, true));

    // HTTP.
    let s = state.clone();
    engine.register_fn("http_get", move |url: ImmutableString| request(&s, Method::Get, &url, None, None, false));
    let s = state.clone();
    engine.register_fn("http_get", move |url: ImmutableString, options: rhai::Map| request(&s, Method::Get, &url, None, Some(options), false));
    let s = state.clone();
    engine.register_fn("http_get_text", move |url: ImmutableString| request(&s, Method::Get, &url, None, None, true));
    let s = state.clone();
    engine.register_fn("http_get_text", move |url: ImmutableString, options: rhai::Map| request(&s, Method::Get, &url, None, Some(options), true));
    let s = state.clone();
    engine.register_fn("http_post", move |url: ImmutableString, body: Dynamic| request(&s, Method::Post, &url, Some(body), None, false));
    let s = state.clone();
    engine.register_fn("http_post", move |url: ImmutableString, body: Dynamic, options: rhai::Map| request(&s, Method::Post, &url, Some(body), Some(options), false));

    // The widget's store.
    let s = state.clone();
    engine.register_fn("store_get", move |key: ImmutableString| store_get(&s, &key, Dynamic::UNIT));
    let s = state.clone();
    engine.register_fn("store_get", move |key: ImmutableString, default: Dynamic| store_get(&s, &key, default));
    let s = state.clone();
    engine.register_fn("store_set", move |key: ImmutableString, value: Dynamic| store_set(&s, &key, Some(value)));
    let s = state.clone();
    engine.register_fn("store_remove", move |key: ImmutableString| store_set(&s, &key, None));
    let s = state.clone();
    engine.register_fn("store_keys", move || -> Fallible<Array> {
        let state = s.borrow();
        let _guard = STORE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(read_store(&state.cache_dir).keys().map(|key| Dynamic::from(key.clone())).collect())
    });

    // The machine, read-only.
    engine.register_fn("system_os", || super::sysinfo::os().to_string());
    engine.register_fn("system_disks", || -> Dynamic {
        match super::sysinfo::disks() {
            None => Dynamic::UNIT,
            Some(disks) => Dynamic::from_array(
                disks
                    .into_iter()
                    .map(|disk| {
                        let mut map = rhai::Map::new();
                        map.insert("mount".into(), disk.mount.into());
                        map.insert("label".into(), disk.label.into());
                        map.insert("total".into(), (disk.total as INT).into());
                        map.insert("free".into(), (disk.free as INT).into());
                        map.insert("used".into(), (disk.total.saturating_sub(disk.free) as INT).into());
                        map.insert("removable".into(), disk.removable.into());
                        Dynamic::from_map(map)
                    })
                    .collect(),
            ),
        }
    });
    engine.register_fn("system_memory", || -> Dynamic {
        match super::sysinfo::memory() {
            None => Dynamic::UNIT,
            Some(memory) => {
                let mut map = rhai::Map::new();
                map.insert("total".into(), (memory.total as INT).into());
                map.insert("available".into(), (memory.available as INT).into());
                map.insert("used".into(), (memory.total.saturating_sub(memory.available) as INT).into());
                Dynamic::from_map(map)
            }
        }
    });
    engine.register_fn("system_cpu", || -> Dynamic {
        let mut map = rhai::Map::new();
        map.insert("load".into(), super::sysinfo::cpu_load().map_or(Dynamic::UNIT, |load| (load as FLOAT).into()));
        map.insert("cores".into(), (super::sysinfo::cores() as INT).into());
        Dynamic::from_map(map)
    });
    engine.register_fn("system_battery", || -> Dynamic {
        match super::sysinfo::battery() {
            None => Dynamic::UNIT,
            Some(battery) => {
                let mut map = rhai::Map::new();
                map.insert("present".into(), battery.present.into());
                map.insert("percent".into(), battery.percent.map_or(Dynamic::UNIT, |percent| (percent as INT).into()));
                map.insert("charging".into(), battery.charging.into());
                map.insert("plugged".into(), battery.plugged.into());
                Dynamic::from_map(map)
            }
        }
    });
    engine.register_fn("system_uptime", || super::sysinfo::uptime_seconds().map_or(Dynamic::UNIT, |seconds| (seconds as INT).into()));
}

/// Every host function, for "did you mean" hints and the docs' check.
pub const HOST_FUNCTIONS: &[(&str, &str)] = &[
    ("log", "log(value)"),
    ("option", "option(name) or option(name, default)"),
    ("options", "options()"),
    ("hour24", "hour24()"),
    ("now", "now()"),
    ("parse_time", "parse_time(text or unix time)"),
    ("format_number", "format_number(n) or format_number(n, decimals)"),
    ("format_bytes", "format_bytes(n)"),
    ("format_ago", "format_ago(time)"),
    ("format_age", "format_age(time)"),
    ("format_date", "format_date(time)"),
    ("format_time", "format_time(time)"),
    ("format_datetime", "format_datetime(time)"),
    ("strftime", "strftime(time, pattern)"),
    ("parse_json", "parse_json(text)"),
    ("to_json", "to_json(value)"),
    ("join", "join(array, separator)"),
    ("clip", "clip(text, max_chars)"),
    ("url_encode", "url_encode(text)"),
    ("take", "take(array, n)"),
    ("sorted_by", "sorted_by(array_of_maps, field)"),
    ("sorted_by_desc", "sorted_by_desc(array_of_maps, field)"),
    ("http_get", "http_get(url) or http_get(url, #{ query: #{..}, headers: #{..}, timeout: s })"),
    ("http_get_text", "http_get_text(url) or http_get_text(url, options)"),
    ("http_post", "http_post(url, body) or http_post(url, body, options)"),
    ("store_get", "store_get(key) or store_get(key, default)"),
    ("store_set", "store_set(key, value)"),
    ("store_remove", "store_remove(key)"),
    ("store_keys", "store_keys()"),
    ("system_os", "system_os()"),
    ("system_disks", "system_disks()"),
    ("system_memory", "system_memory()"),
    ("system_cpu", "system_cpu()"),
    ("system_battery", "system_battery()"),
    ("system_uptime", "system_uptime()"),
];

fn too_large(what: &str) -> Box<EvalAltResult> {
    EvalAltResult::ErrorDataTooLarge(format!("{what} ({} MB at most)", MAX_STRING / 1024 / 1024), Position::NONE).into()
}

fn option(state: &Shared, name: &str, default: Dynamic) -> Fallible<Dynamic> {
    let state = state.borrow();
    match state.options.get(name).filter(|value| !value.is_null()) {
        Some(value) => to_dynamic(value, &mut Budget::default()).map_err(|why| EvalAltResult::ErrorRuntime(why.into(), Position::NONE).into()),
        None => Ok(default),
    }
}

fn format_with(state: &Shared, name: &str, format: Format, value: &Dynamic, decimals: u32) -> Fallible<String> {
    let json = shallow_json(value);
    let hour24 = state.borrow().hour24;
    let context = extract::Context::now(hour24);
    extract::format_value(format, &json, decimals, &context, &format!("{name}'s argument")).map_err(|(message, fix)| state.borrow_mut().fail(message.trim_start_matches("format: ").to_string(), fix))
}

fn sorted(mut list: Array, field: &str, descending: bool) -> Array {
    let key = |item: &Dynamic| -> Dynamic { item.read_lock::<rhai::Map>().and_then(|map| map.get(field).cloned()).unwrap_or(Dynamic::UNIT) };
    list.sort_by(|a, b| {
        let order = compare(&key(a), &key(b));
        if descending {
            order.reverse()
        } else {
            order
        }
    });
    list
}

/// Numbers by value, text alphabetically, () first, mixed kinds by kind.
fn compare(a: &Dynamic, b: &Dynamic) -> std::cmp::Ordering {
    let number = |value: &Dynamic| value.as_int().map(|n| n as f64).ok().or_else(|| value.as_float().ok());
    let rank = |value: &Dynamic| {
        if value.is_unit() {
            0
        } else if number(value).is_some() {
            1
        } else if value.is_string() {
            2
        } else if value.is_bool() {
            3
        } else {
            4
        }
    };
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ if a.is_string() && b.is_string() => display(a).cmp(&display(b)),
        _ if a.is_bool() && b.is_bool() => a.as_bool().unwrap_or(false).cmp(&b.as_bool().unwrap_or(false)),
        _ => rank(a).cmp(&rank(b)),
    }
}

// ── HTTP ────────────────────────────────────────────────────────────

fn request(state: &Shared, method: Method, url: &str, body: Option<Dynamic>, options: Option<rhai::Map>, text: bool) -> Fallible<Dynamic> {
    let name = match (method, text) {
        (Method::Post, _) => "http_post",
        (_, true) => "http_get_text",
        _ => "http_get",
    };
    let prepared = {
        let mut guard = state.borrow_mut();
        let state = &mut *guard;
        if state.requests.len() >= MAX_REQUESTS {
            return Err(state.fail(format!("{name}: the script made more than {MAX_REQUESTS} requests in one run"), "Fetch fewer items (a page size, `take(list, 20)` before fetching details)."));
        }
        let left = state.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(EvalAltResult::ErrorTerminated(Dynamic::from("time"), Position::NONE).into());
        }
        let (url, host) = check_url(state, name, url)?;
        let mut timeout = Duration::from_secs(REQUEST_TIMEOUT);
        let (mut query, mut headers) = (Vec::new(), Vec::new());
        for (key, value) in options.unwrap_or_default() {
            match key.as_str() {
                "query" => query = pairs(state, name, "query", &value)?,
                "headers" => headers = pairs(state, name, "headers", &value)?,
                "timeout" => match value.as_int() {
                    Ok(seconds) if (1..=MAX_TIMEOUT as INT).contains(&seconds) => timeout = Duration::from_secs(seconds as u64),
                    _ => return Err(state.fail(format!("{name}: \"timeout\" must be a whole number of seconds from 1 to {MAX_TIMEOUT}"), "Write timeout: 10.")),
                },
                other => return Err(state.fail(format!("{name}: unknown option \"{other}\""), "The options are query (a map), headers (a map) and timeout (seconds).")),
            }
        }
        let mut full = url;
        for (index, (key, value)) in query.iter().enumerate() {
            let value = fill_secrets(state, name, value)?;
            full.push(if index == 0 && !full.contains('?') { '?' } else { '&' });
            full.push_str(&format!("{}={}", http::encode_component(key), http::encode_component(&value)));
        }
        let mut filled = Vec::new();
        let mut secret_headers = Vec::new();
        for (key, value) in &headers {
            if !http::valid_header_name(key) {
                return Err(state.fail(format!("{name}: \"{key}\" is not a header Dwell sends"), "Use plain header names such as Authorization or Accept; Host, Content-Length and the like are set by Dwell."));
            }
            let value_filled = fill_secrets(state, name, value)?;
            if value_filled.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
                return Err(state.fail(format!("{name}: the {key} header would contain a line break"), "Header values are a single line."));
            }
            if value.contains("{{secret.") {
                secret_headers.push(key.to_ascii_lowercase());
            }
            filled.push((key.clone(), value_filled));
        }
        let body = match body {
            None => None,
            Some(body) => {
                let json = to_json(&body, "the body", 0).map_err(|why| state.fail(format!("{name}: {why}"), "Send a map or an array of plain values."))?;
                let json = fill_body(state, name, json)?;
                Some(serde_json::to_vec(&json).unwrap_or_default())
            }
        };
        timeout = timeout.min(left);
        http::Prepared::new(method, full, filled, body, timeout, host, state.hosts.clone(), secret_headers, state.secret_values())
    };
    let agent = state.borrow_mut().agent.get_or_insert_with(http::agent).clone();
    let shown = prepared.redact(&super::runner::clip(&prepared.url, 160));
    let fetched = http::fetch_with(&agent, &prepared);
    let mut guard = state.borrow_mut();
    let state = &mut *guard;
    let fetched = match fetched {
        Ok(fetched) => fetched,
        Err((message, fix)) => {
            state.requests.push(format!("{} {shown} -> failed: {message}", method.as_str()));
            return Err(state.fail(format!("{name}: {message}"), fix));
        }
    };
    state.requests.push(format!("{} {shown} -> HTTP {}, {} ms, {} bytes", method.as_str(), fetched.status, fetched.elapsed.as_millis(), fetched.bytes.len()));
    let secrets = state.secret_values();
    if text {
        http::check_status(&fetched, &prepared).map_err(|(message, fix)| state.fail(format!("{name}: {message}"), fix))?;
        let body = String::from_utf8_lossy(&fetched.bytes);
        return Ok(http::redact(&body, &secrets).into());
    }
    let json = http::parse_response(&fetched, &prepared).map_err(|(message, fix)| state.fail(format!("{name}: {message}"), fix))?;
    // An API that echoes the request back must not hand the script a secret.
    let json = if secrets.is_empty() { json } else { redact_json(json, &secrets) };
    to_dynamic(&json, &mut Budget::default()).map_err(|why| state.fail(format!("{name}: the response from {}: {why}", fetched.host), "Ask the API for less (a page size or a filter in the query)."))
}

/// https, a host the manifest lists, no credentials or secrets in the address.
fn check_url(state: &mut State, name: &str, url: &str) -> Fallible<(String, String)> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let Some(after) = lower.strip_prefix("https://") else {
        return Err(state.fail(format!("{name}: \"{}\" isn't an https:// address", super::runner::clip(url, 80)), "Widgets only fetch over https; use the API's https:// address."));
    };
    if url.contains("{{") {
        return Err(state.fail(format!("{name}: the address contains {{{{...}}}}"), "Put secrets in a header or query value (`#{ headers: #{ Authorization: \"Bearer {{secret.TOKEN}}\" } }`), never in the address."));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(state.fail(format!("{name}: the address contains spaces or control characters"), "Encode values with url_encode(text), or pass them in the query option."));
    }
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..end];
    if authority.contains('@') {
        return Err(state.fail(format!("{name}: the address has a user name or password in it"), "Send credentials in a header with a secret."));
    }
    let host = authority.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(authority, |(host, _)| host).to_string();
    if !state.hosts.contains(&host) {
        let listed = if state.hosts.is_empty() { "lists no hosts".to_string() } else { format!("lists only {}", state.hosts.join(", ")) };
        return Err(state.fail(
            format!("{name}: {host} isn't in widget.json's \"network\" (it {listed})"),
            format!("Add \"{host}\" to \"network\" in widget.json: a script may only contact the hosts listed there (https only)."),
        ));
    }
    let url = match url.find('#') {
        Some(at) => url[..at].to_string(),
        None => url.to_string(),
    };
    Ok((url, host))
}

/// A map of names to text (numbers and booleans become text).
fn pairs(state: &mut State, name: &str, option: &str, value: &Dynamic) -> Fallible<Vec<(String, String)>> {
    let Some(map) = value.read_lock::<rhai::Map>().map(|map| map.clone()) else {
        return Err(state.fail(format!("{name}: \"{option}\" must be a map, not {}", type_label(value)), format!("Write {option}: #{{ name: \"value\" }}.")));
    };
    let mut out = Vec::new();
    for (key, value) in map {
        if value.is_map() || value.is_array() {
            return Err(state.fail(format!("{name}: {option}.{key} must be text or a number"), "Join lists into text first (join(list, \",\"))."));
        }
        if value.is_unit() {
            continue;
        }
        out.push((key.to_string(), display(&value)));
    }
    Ok(out)
}

/// `{{secret.NAME}}` replaced by a declared secret's value.
fn fill_secrets(state: &mut State, name: &str, text: &str) -> Fallible<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{secret.") {
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        let secret = rest[start + "{{secret.".len()..start + end].trim().to_string();
        out.push_str(&rest[..start]);
        match state.secrets.iter().find(|(declared, _)| *declared == secret) {
            Some((_, Some(value))) if !value.is_empty() => out.push_str(value),
            Some(_) => return Err(state.fail(format!("{name}: secret {secret} isn't set"), "Enter it on the widget's tile; for `dwell widget check`, set it in the environment for this run.")),
            None => {
                return Err(state.fail(
                    format!("{name}: secret {secret} isn't declared in widget.json"),
                    format!("Add {{ \"name\": \"{secret}\", \"description\": \"where to get it\" }} to \"secrets\"."),
                ))
            }
        }
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn fill_body(state: &mut State, name: &str, value: Json) -> Fallible<Json> {
    Ok(match value {
        Json::String(text) if text.contains("{{secret.") => Json::String(fill_secrets(state, name, &text)?),
        Json::Array(items) => Json::Array(items.into_iter().map(|item| fill_body(state, name, item)).collect::<Fallible<_>>()?),
        Json::Object(object) => Json::Object(object.into_iter().map(|(key, item)| Ok((key, fill_body(state, name, item)?))).collect::<Fallible<_>>()?),
        other => other,
    })
}

fn redact_json(value: Json, secrets: &[String]) -> Json {
    match value {
        Json::String(text) => Json::String(http::redact(&text, secrets)),
        Json::Array(items) => Json::Array(items.into_iter().map(|item| redact_json(item, secrets)).collect()),
        Json::Object(object) => Json::Object(object.into_iter().map(|(key, item)| (http::redact(&key, secrets), redact_json(item, secrets))).collect()),
        other => other,
    }
}

// ── the store ───────────────────────────────────────────────────────

/// One file per widget in its cache folder; the lock keeps a data run and
/// an action of the same widget from overwriting each other's changes.
static STORE_LOCK: Mutex<()> = Mutex::new(());
const STORE_FILE: &str = "store.json";

fn read_store(cache_dir: &Path) -> Map<String, Json> {
    std::fs::read(cache_dir.join(STORE_FILE)).ok().and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok()).and_then(|json| json.as_object().cloned()).unwrap_or_default()
}

fn store_get(state: &Shared, key: &str, default: Dynamic) -> Fallible<Dynamic> {
    let state = state.borrow();
    let _guard = STORE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match read_store(&state.cache_dir).get(key) {
        Some(value) => to_dynamic(value, &mut Budget::default()).map_err(|why| EvalAltResult::ErrorRuntime(why.into(), Position::NONE).into()),
        None => Ok(default),
    }
}

fn store_set(state: &Shared, key: &str, value: Option<Dynamic>) -> Fallible<()> {
    let mut guard = state.borrow_mut();
    let state = &mut *guard;
    if key.is_empty() || key.chars().count() > 200 {
        return Err(state.fail("store: a key must be 1 to 200 characters", "Use short keys such as \"hidden\"."));
    }
    let value = match value {
        None => None,
        Some(value) => Some(to_json(&value, "the value", 0).map_err(|why| state.fail(format!("store_set: {why}"), "Store only text, numbers, true/false, (), arrays and maps."))?),
    };
    let _guard = STORE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut store = read_store(&state.cache_dir);
    match value {
        Some(value) => {
            store.insert(key.to_string(), value);
        }
        None => {
            store.remove(key);
        }
    }
    let text = serde_json::to_string(&Json::Object(store)).unwrap_or_default();
    if text.len() > MAX_STORE {
        return Err(state.fail(format!("store_set: the store would hold more than {} KB", MAX_STORE / 1024), "Keep less (e.g. only the last 500 ids: take(list, 500)) or remove keys you no longer need."));
    }
    let written = std::fs::create_dir_all(&state.cache_dir).and_then(|_| {
        let temporary = state.cache_dir.join(format!("{STORE_FILE}.tmp"));
        std::fs::write(&temporary, text.as_bytes())?;
        std::fs::rename(&temporary, state.cache_dir.join(STORE_FILE))
    });
    written.map_err(|error| state.fail(format!("store_set: couldn't save the store ({error})"), "Dwell tries again on the next run."))
}

// ── values ──────────────────────────────────────────────────────────

#[derive(Default)]
struct Budget {
    items: usize,
    entries: usize,
}

/// JSON into script values, within the engine's limits (a response too big
/// for the script is refused here rather than half converted).
fn to_dynamic(value: &Json, budget: &mut Budget) -> Result<Dynamic, String> {
    Ok(match value {
        Json::Null => Dynamic::UNIT,
        Json::Bool(flag) => (*flag).into(),
        Json::Number(number) => match number.as_i64() {
            Some(int) => (int as INT).into(),
            None => (number.as_f64().unwrap_or(0.0) as FLOAT).into(),
        },
        Json::String(text) => text.clone().into(),
        Json::Array(items) => {
            budget.items += items.len();
            if budget.items > MAX_ARRAY {
                return Err(format!("it holds more than {MAX_ARRAY} array items, the most a script may handle"));
            }
            Dynamic::from_array(items.iter().map(|item| to_dynamic(item, budget)).collect::<Result<Array, String>>()?)
        }
        Json::Object(object) => {
            budget.entries += object.len();
            if budget.entries > MAX_MAP {
                return Err(format!("it holds more than {MAX_MAP} map entries, the most a script may handle"));
            }
            let mut map = rhai::Map::new();
            for (key, item) in object {
                map.insert(key.as_str().into(), to_dynamic(item, budget)?);
            }
            Dynamic::from_map(map)
        }
    })
}

/// Script values into JSON; `at` names the value in errors.
fn to_json(value: &Dynamic, at: &str, depth: usize) -> Result<Json, String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!("{at} is nested more than {MAX_JSON_DEPTH} levels deep"));
    }
    if value.is_unit() {
        return Ok(Json::Null);
    }
    if let Ok(flag) = value.as_bool() {
        return Ok(Json::Bool(flag));
    }
    if let Ok(int) = value.as_int() {
        return Ok(Json::from(int));
    }
    if let Ok(float) = value.as_float() {
        return Ok(serde_json::Number::from_f64(float).map_or(Json::Null, Json::Number));
    }
    if value.is_string() || value.is_char() {
        return Ok(Json::String(display(value)));
    }
    if let Some(items) = value.read_lock::<Array>() {
        return items.iter().enumerate().map(|(index, item)| to_json(item, &format!("{at}[{index}]"), depth + 1)).collect::<Result<Vec<_>, _>>().map(Json::Array);
    }
    if let Some(map) = value.read_lock::<rhai::Map>() {
        let mut object = Map::new();
        for (key, item) in map.iter() {
            object.insert(key.to_string(), to_json(item, &format!("{at}.{key}"), depth + 1)?);
        }
        return Ok(Json::Object(object));
    }
    Err(format!("{at} is {}, which isn't data (only text, numbers, true/false, (), arrays and maps)", type_label(value)))
}

/// Scalars only: what format and time functions take.
fn shallow_json(value: &Dynamic) -> Json {
    if value.is_array() || value.is_map() {
        return Json::String(type_label(value));
    }
    to_json(value, "", 0).unwrap_or(Json::Null)
}

fn display(value: &Dynamic) -> String {
    if value.is_unit() {
        return String::new();
    }
    value.to_string()
}

fn type_label(value: &Dynamic) -> String {
    match value.type_name() {
        "()" => "() (nothing)".into(),
        "map" => "a map".into(),
        "array" => "an array".into(),
        "string" => "a string".into(),
        "i64" | "int" => "an int".into(),
        "f64" | "float" => "a float".into(),
        "bool" => "a bool".into(),
        "Fn" => "a function pointer".into(),
        other => format!("a {other}"),
    }
}

// ── errors ──────────────────────────────────────────────────────────

/// Rhai's Rust type names in script terms: `(&str | ImmutableString | String, i64)` -> `(string, int)`.
fn friendly_types(text: &str) -> String {
    text.replace("&str | ImmutableString | String", "string")
        .replace("ImmutableString", "string")
        .replace("rhai::Array", "array")
        .replace("rhai::Map", "map")
        .replace("Array", "array")
        .replace("Map", "map")
        .replace("i64", "int")
        .replace("f64", "float")
}

fn parse_failure(file: &str, error: &rhai::ParseError) -> Failure {
    let message = error.err_type().to_string();
    let fix = if message.contains("Variable not found") || message.contains("Undefined variable") {
        "Declare it with `let name = ...;` before using it. Functions (`fn`) can't see variables from outside: pass them as arguments."
    } else if message.contains("'eval'") || message.contains("eval") && message.contains("reserved") {
        "`eval` is switched off in widget scripts."
    } else if message.contains("import") {
        "Widget scripts can't import modules; keep the logic in this file (an action can call a function defined here: \"function\": \"name\")."
    } else if message.contains("Expecting ';'") || message.contains("to terminate") {
        "End statements with `;` (but not the final map the script returns)."
    } else if message.contains("{") && message.contains("map") {
        "Maps are written #{ key: value }, with a # in front."
    } else {
        "Rhai looks like Rust/JavaScript: `let x = 1;`, `if a { } else { }`, `for item in list { }`, maps #{ a: 1 }, arrays [1, 2], `${x}` inside `backtick` strings."
    };
    Failure::new("script.compile", file, message, fix).at(error.position())
}

fn eval_failure(file: &str, error: &EvalAltResult, fix: Option<String>, timeout: Duration, function: Option<&str>) -> Failure {
    // The innermost error says what went wrong and where; the calls around it say how it got there.
    let mut inner = error;
    let mut calls = Vec::new();
    while let EvalAltResult::ErrorInFunctionCall(name, _, cause, position) = inner {
        calls.push((name.clone(), *position));
        inner = cause;
    }
    let position = if inner.position().is_none() { calls.last().map_or(Position::NONE, |(_, position)| *position) } else { inner.position() };
    let (code, message, hint): (&'static str, String, String) = match inner {
        EvalAltResult::ErrorVariableNotFound(name, _) => ("script.runtime", format!("variable {name} isn't defined"), "Declare it with `let` first; functions can't see variables from outside them.".into()),
        EvalAltResult::ErrorFunctionNotFound(signature, _) => {
            let signature = friendly_types(signature);
            let name = signature.split([' ', '(']).next().unwrap_or_default().to_string();
            let known = HOST_FUNCTIONS.iter().find(|(host, _)| *host == name).map(|(_, forms)| *forms);
            let hint = match (known, function) {
                (Some(forms), _) => format!("{name} takes: {forms}. Check the number and kind of the arguments (an int where an int is wanted: x.to_int(); text to a number: parse_int(text))."),
                (None, Some(function)) if name == function => format!("Define `fn {function}(arg) {{ ... }}` in {file}: the action calls it with the text the UI passed."),
                (None, _) => "Check the spelling and the kinds of the arguments (text to a number: parse_int(text), parse_float(text); a float to an int: x.to_int()). The host API is in skills/dwell-widget/reference/script.md.".into(),
            };
            ("script.runtime", format!("there is no function {signature}"), hint)
        }
        EvalAltResult::ErrorMismatchDataType(expected, actual, _) => (
            "script.runtime",
            format!("expected {} but got {}", friendly_types(expected), friendly_types(actual)),
            "Convert first: to_string(), parse_int(text), x.to_int(), x.to_float(), or check for () with `if x == () { ... }`.".into(),
        ),
        EvalAltResult::ErrorArrayBounds(length, index, _) => ("script.runtime", format!("index {index} is outside an array of {length}"), "Check `list.len()` first, or loop with `for item in list`.".into()),
        EvalAltResult::ErrorStringBounds(length, index, _) => ("script.runtime", format!("index {index} is outside a string of {length} characters"), "Check `text.len()` first.".into()),
        EvalAltResult::ErrorArithmetic(what, _) => ("script.runtime", format!("arithmetic error: {what}"), "Check for division by zero and numbers out of range.".into()),
        EvalAltResult::ErrorTooManyOperations(_) => (
            "script.limit",
            format!("the script took more than {} steps", MAX_OPERATIONS),
            "It is probably in an endless loop; otherwise process fewer items (take(list, 20)).".into(),
        ),
        EvalAltResult::ErrorStackOverflow(_) => ("script.limit", format!("functions call each other more than {MAX_CALL_LEVELS} levels deep"), "Replace the recursion with a loop.".into()),
        EvalAltResult::ErrorDataTooLarge(what, _) => (
            "script.limit",
            format!("{what} is larger than a script may use"),
            format!("Limits per value: text {} MB, {MAX_ARRAY} array items, {MAX_MAP} map entries. Keep less (take(list, 20)).", MAX_STRING / 1024 / 1024),
        ),
        EvalAltResult::ErrorTooManyVariables(_) => ("script.limit", format!("the script has more than {MAX_VARIABLES} variables at once"), "Keep values in arrays or maps instead.".into()),
        EvalAltResult::ErrorTerminated(token, _) => match token.to_string().as_str() {
            "memory" => ("script.limit", format!("the script used more than {} MB of memory", MAX_MEMORY / 1024 / 1024), "Keep less data at once (take(list, 20), fewer fields).".into()),
            "cancel" => ("script.timeout", "the script was stopped".into(), "Dwell runs it again later.".into()),
            _ => ("script.timeout", format!("the script was stopped after {} s", timeout.as_secs()), "Make fewer or faster requests, or raise \"timeoutSeconds\" (at most 60).".into()),
        },
        EvalAltResult::ErrorRuntime(value, _) => {
            let text = if value.is_string() { value.to_string() } else { format!("{value:?}") };
            ("script.runtime", text, fix.clone().unwrap_or_else(|| "The script threw this (a `throw` statement); see its message.".into()))
        }
        other => {
            let text = other.to_string();
            let text = text.rfind(" (line ").map_or(text.clone(), |cut| text[..cut].to_string());
            ("script.runtime", text, "See the Rhai book (https://rhai.rs/book/) for this error.".into())
        }
    };
    let message = match calls.first() {
        Some((name, _)) => format!("{message} (in {name}())"),
        None => message,
    };
    Failure::new(code, file, message, hint).at(position)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwell-script-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    fn job(dir: &Path, file: &str) -> Job {
        Job {
            dir: dir.to_path_buf(),
            file: file.into(),
            function: None,
            action: None,
            hosts: vec!["hn.algolia.com".into()],
            secrets: vec![("TOKEN".into(), Some("tok-123456".into()))],
            options: json!({ "user": "octocat", "count": 3 }).as_object().unwrap().clone(),
            cache_dir: dir.join("cache"),
            hour24: true,
            timeout: Duration::from_secs(5),
        }
    }

    fn run_text(name: &str, script: &str) -> Outcome {
        let dir = folder(name, &[("data.rhai", script)]);
        let outcome = run(job(&dir, "data.rhai"));
        let _ = std::fs::remove_dir_all(dir);
        outcome
    }

    fn failure(name: &str, script: &str) -> Failure {
        run_text(name, script).result.unwrap_err()
    }

    #[test]
    fn a_script_returns_data_and_logs() {
        let outcome = run_text(
            "ok",
            r#"
            let items = [#{ t: "b", n: 2 }, #{ t: "a", n: 10 }, #{ t: "c", n: 1 }];
            log(`have ${items.len()}`);
            print("printed");
            let top = take(sorted_by_desc(items, "n"), 2);
            #{ subtitle: `${option("user")} · ${option("missing", "x")}`, items: top, names: join(items.map(|i| i.t), ","), size: format_bytes(1536), n: format_number(1234567) }
            "#,
        );
        assert_eq!(outcome.log, ["have 3", "printed"]);
        let data = outcome.result.unwrap();
        assert_eq!(data["subtitle"], "octocat · x");
        assert_eq!(data["items"][0]["t"], "a");
        assert_eq!(data["items"].as_array().unwrap().len(), 2);
        assert_eq!(data["names"], "b,a,c");
        assert_eq!(data["size"], "1.5 KB");
        assert_eq!(data["n"], "1,234,567");
    }

    #[test]
    fn compile_errors_have_a_position() {
        let failure = failure("syntax", "let x = 1;\nlet y = x +;\n#{}");
        assert_eq!(failure.code, "script.compile");
        assert_eq!(failure.line, Some(2), "{failure:?}");
        let undeclared = failure_of_compile("let a = 1;\n#{ v: b }");
        assert_eq!((undeclared.code, undeclared.line), ("script.compile", Some(2)), "{undeclared:?}");
        assert!(undeclared.message.contains('b'), "{undeclared:?}");
    }

    fn failure_of_compile(script: &str) -> Failure {
        let dir = folder("compile", &[("data.rhai", script)]);
        let result = compile_only(&dir, "data.rhai", false).err().unwrap();
        let _ = std::fs::remove_dir_all(dir);
        result
    }

    #[test]
    fn runtime_errors_name_the_line_and_a_fix() {
        let indexed = failure("runtime", "let list = [1];\nlet x = list[5];\n#{}");
        assert_eq!((indexed.code, indexed.line), ("script.runtime", Some(2)), "{indexed:?}");
        assert!(indexed.message.contains("index 5"), "{indexed:?}");
        let thrown = failure("throw", "fn check(n) {\n  if n > 1 { throw \"too big\"; }\n}\ncheck(3);\n#{}");
        assert!(thrown.message.starts_with("too big (in check())"), "{thrown:?}");
        assert_eq!(thrown.line, Some(2));
        let wrong = failure("args", "#{ a: format_bytes() }");
        assert!(wrong.fix.contains("format_bytes(n)"), "{wrong:?}");
        let result = failure("result", "let a = 1;\n[a];");
        assert_eq!(result.code, "script.result");
        assert!(failure("unit", "let a = #{ x: 1 };").message.contains("()"));
    }

    #[test]
    fn the_sandbox_stops_runaway_scripts() {
        // Endless loop: stopped by the operation budget or the clock.
        let started = Instant::now();
        let looping = failure("loop", "loop { }");
        assert!(matches!(looping.code, "script.limit" | "script.timeout"), "{looping:?}");
        assert!(started.elapsed() < Duration::from_secs(9));
        // Deep recursion.
        let deep = failure("recurse", "fn f(n) { f(n + 1) }\nf(0);\n#{}");
        assert_eq!(deep.code, "script.limit", "{deep:?}");
        assert!(deep.message.contains("levels deep"), "{deep:?}");
        // Giant strings and arrays.
        let string = failure("string", "let s = \"x\";\nloop { s += s; }");
        assert!(string.message.contains("larger than a script may use"), "{string:?}");
        // Each push re-counts the array, so under load the clock may stop it first.
        let array = failure("array", "let a = [];\nloop { a.push(1); }");
        assert!(array.message.contains("larger than a script may use") || array.code == "script.timeout", "{array:?}");
        let padded = failure("pad", "let a = [];\na.pad(100000000, 1);\n#{}");
        assert_eq!(padded.code, "script.limit", "{padded:?}");
        // Nesting can't outgrow the array budget (each level re-counts the
        // ones below, so the clock may stop it first), and deep data drops
        // without exhausting the stack.
        let nested = failure("nested", "let a = [];\nfor i in 0..100000 { a = [a]; }\n#{ a: a }");
        assert!(matches!(nested.code, "script.limit" | "script.timeout"), "{nested:?}");
        let depth = failure("depth", "let a = [];\nfor i in 0..100 { a = [a]; }\n#{ a: a }");
        assert!(depth.message.contains("nested more than"), "{depth:?}");
        // Many large values in many variables: the memory cap.
        let hoard = failure("hoard", "let all = [];\nlet s = \"x\";\nwhile s.len() < 3000000 { s += s; }\nlet a = s; let b = s + \"1\"; let c = s + \"2\"; let d = s + \"3\"; let e = s + \"4\";\nfn grow(s, n) { let t = s + n; if n > 0 { grow(s, n - 1) } else { t } }\ngrow(s, 30);\n#{}");
        assert!(matches!(hoard.code, "script.limit"), "{hoard:?}");
        // Deep expressions are refused when parsing.
        let parens = format!("let x = {}1{};\n#{{}}", "(".repeat(2000), ")".repeat(2000));
        assert_eq!(failure("parens", &parens).code, "script.compile");
        // No eval, no imports.
        assert_eq!(failure("eval", "eval(\"1\");\n#{}").code, "script.compile");
        assert_eq!(failure("import", "import \"x\" as y;\n#{}").code, "script.compile");
    }

    /// Inputs aimed at the parser's and evaluator's recursion, and at
    /// native functions that could build huge values in one step. Any of
    /// them overflowing the stack would abort the test run.
    #[test]
    fn pathological_scripts_fail_cleanly() {
        let chains = [
            format!("let x = {};\n#{{}}", vec!["1"; 50_000].join(" + ")),
            format!("let x = {};\n#{{}}", vec!["true"; 30_000].join(" && ")),
            format!("let m = #{{}};\nlet x = m{};\n#{{}}", ".a".repeat(20_000)),
            format!("{}{}\n#{{}}", "{".repeat(3_000), "}".repeat(3_000)),
            format!("let x = {}1{};\n#{{}}", "#{a:".repeat(3_000), "}".repeat(3_000)),
            format!("let x = {}1{};\n#{{}}", "[".repeat(3_000), "]".repeat(3_000)),
            format!("fn f(x) {{ x }}\nlet x = {}1{};\n#{{}}", "f(".repeat(3_000), ")".repeat(3_000)),
            format!("let x = {}true;\n#{{}}", "!".repeat(50_000)),
            format!("let x = 1;\n{}\n#{{}}", "x = x + 1;\n".repeat(20_000)),
        ];
        for (index, script) in chains.iter().enumerate() {
            let outcome = run_text(&format!("chain{index}"), script);
            println!("chain {index}: {:?}", outcome.result.as_ref().map_err(|failure| (failure.code, &failure.message)).map(|_| "ran"));
            // Either refused or fine; never a crash.
            if let Err(failure) = &outcome.result {
                assert!(matches!(failure.code, "script.compile" | "script.limit" | "script.runtime" | "script.timeout" | "script.read"), "{index}: {failure:?}");
            }
        }
        let amplified = [
            "let s = \"x\";\nwhile s.len() < 1000000 { s += s; }\nlet t = s;\nt.replace(\"\", s);\n#{}",
            "let s = \"x\";\nwhile s.len() < 1000000 { s += s; }\nlet t = s;\nt.replace('x', s);\n#{}",
            "let s = \"x\";\nwhile s.len() < 1000000 { s += s; }\nlet list = [];\nlist.pad(10000, \"\");\njoin(list, s);\n#{}",
            "let s = \"x\";\nwhile s.len() < 3000000 { s += s; }\nurl_encode(s);\n#{}",
            "let b = blob(100000000);\n#{}",
            "let s = \"x\";\nwhile s.len() < 3000000 { s += s; }\nlet parts = s.split(\"\");\n#{}",
            "let s = \"0,\";\nwhile s.len() < 1500000 { s += s; }\nparse_json(`[${s}0]`);\n#{}",
        ];
        for (index, script) in amplified.iter().enumerate() {
            let failure = failure(&format!("amp{index}"), script);
            println!("amplifier {index}: {} {}", failure.code, failure.message);
            assert!(matches!(failure.code, "script.limit" | "script.runtime" | "script.timeout"), "{index}: {failure:?}");
        }
    }

    /// A server that accepts the connection and never answers: the request
    /// must end with the script's deadline, not hang the run.
    #[test]
    fn a_blocked_request_ends_with_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let silent = std::thread::spawn(move || {
            let held: Vec<std::net::TcpStream> = listener.incoming().take(1).flatten().collect();
            std::thread::sleep(Duration::from_secs(6));
            drop(held);
        });
        let dir = folder("blocked", &[("data.rhai", &format!("http_get(\"https://127.0.0.1:{port}/x\");\n#{{}}"))]);
        let mut slow = job(&dir, "data.rhai");
        slow.hosts = vec!["127.0.0.1".into()];
        slow.timeout = Duration::from_secs(2);
        let started = Instant::now();
        let failure = run(slow).result.unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        assert!(failure.message.contains("didn't answer") || failure.code == "script.timeout", "{failure:?}");
        let _ = std::fs::remove_dir_all(dir);
        let _ = silent.join();
    }

    #[test]
    fn http_is_limited_to_declared_https_hosts_without_network() {
        let other = failure("host", "http_get(\"https://example.org/x\");\n#{}");
        assert!(other.message.contains("example.org isn't in widget.json's \"network\""), "{other:?}");
        assert!(other.fix.contains("Add \"example.org\""), "{other:?}");
        let plain = failure("plain", "http_get(\"http://hn.algolia.com/x\");\n#{}");
        assert!(plain.message.contains("https"), "{plain:?}");
        let secret_url = failure("secreturl", "http_get(\"https://hn.algolia.com/{{secret.TOKEN}}\");\n#{}");
        assert!(secret_url.fix.contains("never in the address"), "{secret_url:?}");
        let undeclared = failure("undeclared", "http_get(\"https://hn.algolia.com/x\", #{ headers: #{ Authorization: \"Bearer {{secret.OTHER}}\" } });\n#{}");
        assert!(undeclared.message.contains("OTHER isn't declared"), "{undeclared:?}");
        let option = failure("badopt", "http_get(\"https://hn.algolia.com/x\", #{ heders: #{} });\n#{}");
        assert!(option.message.contains("unknown option \"heders\""), "{option:?}");
        let caught = run_text("caught", "let r = \"\";\ntry { http_get(\"https://nope.example/x\"); } catch (e) { r = e; }\n#{ r: r }").result.unwrap();
        assert!(caught["r"].as_str().unwrap().contains("isn't in widget.json"), "{caught}");
    }

    #[test]
    fn secrets_are_filled_in_but_never_readable() {
        let mut state = State::new(&job(Path::new("."), "x"), Instant::now());
        assert_eq!(fill_secrets(&mut state, "t", "Bearer {{secret.TOKEN}}").unwrap(), "Bearer tok-123456");
        let echoed = redact_json(json!({ "headers": { "authorization": "Bearer tok-123456" } }), &state.secret_values());
        assert_eq!(echoed["headers"]["authorization"], "Bearer [secret]");
        state.log("leak tok-123456");
        assert_eq!(state.log, ["leak [secret]"]);
    }

    #[test]
    fn the_store_keeps_values_between_runs_within_its_cap() {
        let dir = folder("store", &[("data.rhai", "let h = store_get(\"hidden\", []);\nh.push(arg);\nstore_set(\"hidden\", h);")]);
        let mut action = job(&dir, "data.rhai");
        action.action = Some(("hide".into(), "42".into()));
        assert!(run(action.clone()).result.is_ok());
        action.action = Some(("hide".into(), "43".into()));
        assert!(run(action).result.is_ok());
        std::fs::write(dir.join("read.rhai"), "#{ hidden: store_get(\"hidden\"), keys: store_keys() }").unwrap();
        let data = run(job(&dir, "read.rhai")).result.unwrap();
        assert_eq!(data["hidden"], json!(["42", "43"]));
        assert_eq!(data["keys"], json!(["hidden"]));
        std::fs::write(dir.join("big.rhai"), "let s = \"x\";\nwhile s.len() < 300000 { s += s; }\nstore_set(\"big\", s);\n#{}").unwrap();
        let big = run(job(&dir, "big.rhai")).result.unwrap_err();
        assert!(big.message.contains("more than 256 KB"), "{big:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn actions_call_a_function_with_the_argument() {
        let dir = folder("function", &[("data.rhai", "fn hide(id) { if id == \"\" { throw \"no id\"; } store_set(\"last\", id); }\n#{ a: 1 }")]);
        let mut action = job(&dir, "data.rhai");
        action.function = Some("hide".into());
        action.action = Some(("hide".into(), "7".into()));
        assert_eq!(run(action.clone()).result.unwrap(), Json::Null);
        action.action = Some(("hide".into(), String::new()));
        let thrown = run(action.clone()).result.unwrap_err();
        assert_eq!((thrown.message.as_str(), thrown.line), ("no id", Some(1)));
        action.function = Some("missing".into());
        let missing = run(action).result.unwrap_err();
        assert!(missing.fix.contains("fn missing(arg)"), "{missing:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn times_and_system_facts() {
        let data = run_text(
            "facts",
            "#{ t: parse_time(\"2026-12-07T08:30:00Z\"), d: strftime(0, \"%Y\"), os: system_os(), cores: system_cpu().cores, mem: system_memory(), up: system_uptime(), bat: system_battery(), disks: system_disks() }",
        )
        .result
        .unwrap();
        assert_eq!(data["t"], 1796632200);
        assert!(data["d"] == "1970" || data["d"] == "1969");
        assert_eq!(data["os"], super::super::sysinfo::os());
        assert!(data["cores"].as_i64().unwrap() >= 1);
        if cfg!(windows) {
            assert!(data["mem"]["total"].as_i64().unwrap() > 0);
            assert!(data["disks"].as_array().is_some_and(|disks| !disks.is_empty()));
        }
        let bad = failure("badtime", "#{ t: strftime(0, \"%Q\") }");
        assert!(bad.message.contains("not a valid date pattern"), "{bad:?}");
    }

    #[test]
    fn values_convert_both_ways() {
        let value = to_dynamic(&json!({ "a": [1, 2.5, "x", null, true], "b": { "c": -1 } }), &mut Budget::default()).unwrap();
        assert_eq!(to_json(&value, "v", 0).unwrap(), json!({ "a": [1, 2.5, "x", null, true], "b": { "c": -1 } }));
        let many = Json::Array(vec![json!(1); MAX_ARRAY + 1]);
        assert!(to_dynamic(&many, &mut Budget::default()).is_err());
        assert!(to_json(&Dynamic::from(rhai::FnPtr::new("f").unwrap()), "x", 0).unwrap_err().contains("isn't data"));
    }

    /// The Rhai primer and the "common mistakes" table in
    /// skills/dwell-widget/reference/script.md, run as written.
    #[test]
    fn the_skill_reference_is_accurate() {
        let primer = r#"
fn risky() { 1 }
let n = 3;
let price = 2.5;
let total = n.to_float() * price;
let points = parse_int("42");
let name = "text";
let line = `${n} items, ${format_number(total, 2)} total`;
let list = [1, 2, 3];
let map = #{ title: "x", n: 1 };
map.n += 1;
let url = map.url ?? "";
if n > 2 && name != "" { log("big"); } else if n == 0 { log("none"); } else { log("small"); }
let tone = if n > 2 { 2 } else { 0 };
for item in list { if item == 2 { continue; } }
for i in 0..10 { }
while n > 0 { n -= 1; }
let doubled = list.map(|x| x * 2);
let big = list.filter(|x| x > 1);
let found = list.contains(2);
let has_key = "title" in map;
let seen = #{};
for item in [#{ id: "a" }, #{ id: "a" }] { if item.id in seen { continue; } seen[item.id] = true; }
if seen.len() != 1 { throw "dedupe"; }
fn label(count) { `${count} open` }
try { risky(); } catch (err) { log(err); }
if n < 0 { throw "n must not be negative"; }
let hidden = ["1"];
let shown = !hidden.contains("2");
let sorted = [3, 1, 2];
sorted.sort_desc();
let ordered = [3, 1, 2];
ordered.sort(|a, b| if a < b { -1 } else if a > b { 1 } else { 0 });
#{ subtitle: label(n), items: list, line: line, url: url, tone: tone, doubled: doubled, big: big, found: found, has_key: has_key, shown: shown,
   sorted: sorted, ordered: ordered, tail: [1, 2, 3].extract(1), up: 2.4.ceiling(), text: 5.to_string() }
"#;
        let data = run_text("primer", primer).result.unwrap();
        assert_eq!(data["subtitle"], "0 open");
        assert_eq!(data["line"], "3 items, 7.50 total");
        assert_eq!((data["url"].as_str(), data["tone"].as_i64(), data["found"].as_bool(), data["has_key"].as_bool(), data["shown"].as_bool()), (Some(""), Some(2), Some(true), Some(true), Some(true)));
        assert_eq!((data["sorted"].clone(), data["ordered"].clone(), data["tail"].clone()), (json!([3, 2, 1]), json!([1, 2, 3]), json!([2, 3])));
        assert_eq!((data["up"].as_f64(), data["text"].as_str()), (Some(3.0), Some("5")));
        // The table of mistakes.
        assert_eq!(run_text("m0", "#{ a: 1 };").result.unwrap()["a"], 1);
        assert!(failure("m1", "let data = #{ a: 1 };").message.contains("()"));
        assert!(failure("m2", "[1]").message.contains("an array, not a map"));
        assert!(failure("m3", "#{ a: 1 }\nfn f(x) { x }").message.contains("Expecting ';'"));
        let undeclared = failure("m4", "let a = 1;\n#{ a: b }");
        assert!(undeclared.code == "script.compile" && undeclared.message.contains("Undefined variable: b"), "{undeclared:?}");
        assert_eq!(failure("m5", "let m = { a: 1 };\n#{}").code, "script.compile");
        assert_eq!(run_text("m6", "let x = 1;\n#{ t: \"${x}\" }").result.unwrap()["t"], "${x}");
        assert_eq!(failure("m7", "let r = try { 1 } catch (e) { 2 };\n#{}").code, "script.compile");
        assert!(failure("m8", "http_get(\"http://hn.algolia.com/\");\n#{}").message.contains("isn't an https:// address"));
        let arguments = failure("m9", "#{ a: format_bytes() }");
        assert!(arguments.message.contains("there is no function format_bytes ()") && arguments.fix.contains("format_bytes(n)"), "{arguments:?}");
        let mixed = failure("m10", "let a = 1 + 1.0;\nlet b = \"x\" - 1;\n#{}");
        assert!(mixed.line == Some(2) && mixed.message.contains("there is no function - (string, int)"), "{mixed:?}");
        let take_float = failure("m10b", "take([1, 2], 1.0);\n#{}");
        assert!(take_float.message.contains("take (array, float)"), "{take_float:?}");
        assert!(failure("m11", "fn f(n) { f(n + 1) }\nf(0);\n#{}").message.contains("32 levels deep"));
        assert_eq!(run_text("m12", "let v = parse_json(\"{\\\"a\\\": null}\");\n#{ a: v.a ?? \"\" }").result.unwrap()["a"], "");
    }

    /// Live: two endpoints of a keyless API, combined and sorted.
    /// `cargo test live_script -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_script() {
        let outcome = run_text(
            "live",
            r#"
            let front = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "front_page", hitsPerPage: 5 } });
            let ask = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "ask_hn", hitsPerPage: 5 } });
            let all = front.hits + ask.hits;
            #{ items: sorted_by_desc(all, "points").map(|h| #{ t: h.title, p: h.points }) }
            "#,
        );
        println!("{:?}\n{:#?}", outcome.requests, outcome.result);
        assert!(outcome.result.is_ok());
    }
}
