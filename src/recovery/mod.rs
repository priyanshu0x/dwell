//! Crash recovery: the supervisor that restarts the daemon (`supervisor`),
//! the rules it follows (`policy`), the breadcrumbs that point at a culprit
//! (`crumb`), and the crash log (`log`). See docs/recovery.md.
//!
//! recovery.json in the data directory carries the policy state between
//! processes: the supervisor writes it while no daemon runs, the daemon
//! writes it when the user acts (Try again), so the two never race.

pub mod crumb;
pub mod fault;
pub mod log;
pub mod policy;
pub mod supervisor;
#[cfg(feature = "test-hooks")]
pub mod headless;
#[cfg(feature = "test-hooks")]
pub mod testhooks;

use std::path::{Path, PathBuf};

pub const STATE_FILE: &str = "recovery.json";

pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(STATE_FILE)
}

pub fn load(data_dir: &Path) -> policy::State {
    std::fs::read_to_string(state_path(data_dir)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

pub fn save(data_dir: &Path, state: &policy::State) -> std::io::Result<()> {
    let path = state_path(data_dir);
    if *state == policy::State::default() {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let text = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    crate::settings::store::write_atomic(&path, &text)
}

/// A built-in widget's display name, for notices ("the Calendar widget").
pub fn builtin_name(id: &str) -> String {
    crate::widgets::spec(id).map_or_else(|| id.to_string(), |spec| spec.name.to_string())
}

/// Puts the panic message and location into the breadcrumb page, lets the
/// default hook print it, then ends the process itself: the abort that
/// would follow is a fail-fast, which raises Windows' crash dialogs.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|text| text.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".to_string());
        let place = info.location().map(|at| format!(" at {}:{}:{}", at.file(), at.line(), at.column())).unwrap_or_default();
        let thread = std::thread::current().name().map(|name| format!(" (thread {name})")).unwrap_or_default();
        crumb::blame_this_thread();
        crumb::record_panic(&format!("{message}{place}{thread}"));
        default(info);
        // Debug builds unwind, and a panic on a worker thread is not fatal there.
        #[cfg(panic = "abort")]
        fault::terminate(fault::PANIC_EXIT);
    }));
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |age| age.as_secs() as i64)
}
