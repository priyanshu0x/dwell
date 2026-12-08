//! Crash triggers for the end-to-end recovery tests. Compiled only with the
//! `test-hooks` feature, never into a normal build.
//!
//! `crash-test.txt` in the data directory, one trigger per line, re-read
//! every half second so a test can change it while Dwell runs:
//!
//! - `custom <id> <phase>`: panic when custom widget `<id>` enters `<phase>`
//!   (compile, data), with its breadcrumb set, as a real crash would be.
//! - `builtin <id> <phase>`: the same for a built-in (update, render,
//!   background).
//! - `after <seconds> [panic|fault|overflow]`: from the once-a-second tick,
//!   with no crumb, once the daemon has run that long: a Rust panic
//!   (default), a write through a null pointer (an access violation, as in
//!   foreign code), or unbounded recursion (stack overflow). `hang` stops
//!   the tick (and the beat) for good; `hang-reporter` also starts the
//!   stand-in fault reporter (`REPORTER_ENV`) as the daemon's child.
//! - `script <id>`: panic on custom widget `<id>`'s script thread while its
//!   data script runs.
//! - `startup <version>`: panic as the daemon starts, if it is that version.
//! - `invoke <action> [arg]`: run once, then removed from the file: the
//!   same callbacks the tray and tiles use (`quit`, `check-updates`,
//!   `update`, `leave-safe-mode`, `open-widgets-folder`, `open-crash-log`,
//!   `show`, `hide`, `forget-idle`, `settings [widget id]`, `settings-tab <n>`,
//!   `settings-save`, `try-again <id>`, `tile-act <tile> <action>`,
//!   `choose-layout`, `arrange-layout`, `covered <seconds>`), so tests never
//!   send synthetic clicks. `key`, `type`, `mouse`, `sweep`, `snap` and
//!   `size` go to the dashboard window inside the process (`drive` in
//!   main.rs); `state <file>` writes what is open. All in docs/recovery.md.

use super::crumb::{Kind, Phase};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

/// `invoke covered <seconds>`: the dashboard counts as sitting behind
/// another window, which a test can't arrange without taking the screen.
pub static PRETEND_COVERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn triggers() -> Vec<String> {
    let Ok(mut cache) = CACHE.lock() else {
        return Vec::new();
    };
    if let Some((at, lines)) = cache.as_ref() {
        if at.elapsed() < Duration::from_millis(500) {
            return lines.clone();
        }
    }
    let path = crate::settings::store::data_dir().join("crash-test.txt");
    let lines: Vec<String> = std::fs::read_to_string(path).unwrap_or_default().lines().map(|line| line.trim().to_lowercase()).filter(|line| !line.is_empty()).collect();
    *cache = Some((Instant::now(), lines.clone()));
    lines
}

/// The `invoke` lines, removed from the file as they are taken.
pub fn take_invocations() -> Vec<String> {
    if !triggers().iter().any(|line| line.starts_with("invoke ")) {
        return Vec::new();
    }
    let path = crate::settings::store::data_dir().join("crash-test.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let (taken, kept): (Vec<&str>, Vec<&str>) = text.lines().partition(|line| line.trim().to_lowercase().starts_with("invoke "));
    // Each line keeps its newline, so a test can append the next one.
    let _ = std::fs::write(&path, kept.iter().map(|line| format!("{line}
")).collect::<String>());
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
    taken.iter().map(|line| line.trim()["invoke ".len()..].trim().to_string()).collect()
}

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Compile => "compile",
        Phase::Data => "data",
        Phase::Update => "update",
        Phase::Render => "render",
        Phase::Background => "background",
        Phase::Pump => "pump",
        Phase::Show => "show",
        Phase::Action => "action",
        Phase::Script => "script",
    }
}

pub fn maybe_crash(kind: Kind, id: &str, phase: Phase) {
    let name = match kind {
        Kind::Custom => "custom",
        Kind::BuiltIn => "builtin",
        Kind::Host => "host",
    };
    let wanted = format!("{name} {} {}", id.to_lowercase(), phase_name(phase));
    if triggers().iter().any(|line| *line == wanted) {
        // Leave the crumb the caller was about to set, as a real crash would.
        std::mem::forget(super::crumb::enter_without_hook(kind, id, phase));
        panic!("test-hooks crash trigger: {wanted}");
    }
}

/// From the daemon's tick.
pub fn maybe_crash_after(uptime: Duration) {
    for line in triggers() {
        let Some(rest) = line.strip_prefix("after ") else { continue };
        let mut words = rest.split_whitespace();
        let Some(seconds) = words.next().and_then(|word| word.parse::<u64>().ok()) else { continue };
        if uptime < Duration::from_secs(seconds) {
            continue;
        }
        match words.next() {
            Some("fault") => unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1) },
            Some("overflow") => {
                overflow(1);
            }
            Some("hang") => hang(false),
            Some("hang-reporter") => hang(true),
            _ => panic!("test-hooks crash trigger: after {seconds} s"),
        }
    }
}

/// A stand-in for WerFault.exe, so the supervisor's watchdog can be tested
/// without a real crash dialog on screen: the program's path (its file name
/// then counts as a fault reporter) and, in `..._ARGS`, its arguments.
pub const REPORTER_ENV: &str = "DWELL_TEST_FAULT_REPORTER";

pub fn reporter_name() -> Option<String> {
    let path = std::env::var_os(REPORTER_ENV)?;
    Some(std::path::Path::new(&path).file_name()?.to_string_lossy().to_lowercase())
}

/// Stops the tick, and so the beat, for good, as a daemon stuck behind a
/// crash dialog would be. With `reporter`, first starts the stand-in
/// reporter as its own child, as WER does for an unhandled exception.
fn hang(reporter: bool) -> ! {
    if let Some(program) = std::env::var_os(REPORTER_ENV).filter(|_| reporter) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let args = std::env::var(format!("{REPORTER_ENV}_ARGS")).unwrap_or_default();
        let _ = std::process::Command::new(program).args(args.split_whitespace()).creation_flags(CREATE_NO_WINDOW).spawn();
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// From a custom widget's script thread, after it was marked as running.
pub fn maybe_crash_in_script(id: &str) {
    let wanted = format!("script {}", id.to_lowercase());
    if triggers().iter().any(|line| *line == wanted) {
        panic!("test-hooks crash trigger: {wanted}");
    }
}

#[allow(unconditional_recursion)]
fn overflow(depth: u64) -> u64 {
    let pad = std::hint::black_box([depth; 64]);
    overflow(depth + 1) + pad[0]
}

pub fn maybe_crash_at_startup(version: &str) {
    if triggers().iter().any(|line| line.strip_prefix("startup ").is_some_and(|wanted| wanted.trim() == version)) {
        panic!("test-hooks crash trigger: startup {version}");
    }
}
