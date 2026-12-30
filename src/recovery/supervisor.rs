//! The supervisor: what a daemon launch (`dwell`, `--daemon`, `--show`)
//! becomes. It holds the single-instance claim, starts the real daemon as a
//! child process of the same exe (`--child`), and waits. When the daemon
//! exits it decides, through `policy`, whether that was a quit (stop), a
//! request (restart now), an installed update (run the new version on
//! trial) or a crash (log it, maybe quarantine or safe mode, restart after
//! a delay). It loads no UI and no settings, so it costs little memory and
//! has little that can break.
//!
//! A hidden top-level window hears Windows' end-of-session messages, so a
//! daemon killed by logoff or shutdown is never restarted. On Unix the end
//! of the session is SIGTERM (or SIGHUP, SIGINT) to both processes; the
//! supervisor passes it on to its daemon in case only it was told.

use super::crumb::{self, Owner, Snapshot};
use super::policy::{self, Decision, Exit};
use crate::update::install::{self, Phase, Record};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Supervisor/daemon protocol version, in case they ever differ (after an
/// update the daemon is new and its supervisor old until the next start).
pub const PROTOCOL: u32 = 1;
pub const ENV_PID: &str = "DWELL_SUPERVISOR";
/// A new version must run this long without crashing to be kept.
const TRIAL_TIMEOUT: Duration = Duration::from_secs(90);
/// A daemon silent this long while a fault reporter runs is stuck behind a
/// crash dialog; silence alone may just be sleep or Modern Standby.
const STUCK_AFTER_MS: u64 = 5_000;
const STUCK_ANY_AFTER_MS: u64 = 30_000;

static ENDING: AtomicBool = AtomicBool::new(false);

struct Launch {
    show: bool,
    after_crash: bool,
}

pub fn run(show: bool) -> u32 {
    let Ok(exe) = std::env::current_exe() else {
        return 3;
    };
    let data_dir = crate::settings::store::data_dir();
    let owner = Owner::create();
    os::listen_for_session_end();
    let mut launch = Launch { show, after_crash: false };
    // The Store owns the installed package, including any rollback.
    let trial_record = || if crate::STORE { None } else { install::load(&data_dir).filter(|record| record.phase == Phase::Trial) };
    let mut trial = trial_record();
    loop {
        if let Some(owner) = &owner {
            owner.reset();
        }
        let started = Instant::now();
        let mut child = match spawn(&exe, &launch) {
            Ok(child) => child,
            Err(error) => {
                let _ = super::log::append(&data_dir, &format!("{}  couldn't start the daemon: {error}", stamp()));
                return 3;
            }
        };
        os::trim_working_set();
        let (code, timed_out) = wait(&mut child, owner.as_ref(), trial.as_mut(), &data_dir);
        let snapshot = owner.as_ref().map(Owner::read).unwrap_or_default();
        let uptime = started.elapsed();
        if ending() {
            return 0;
        }
        // Wayland can disappear before the session manager sends SIGTERM.
        // Check before recording a crash or rolling back a trial update.
        #[cfg(unix)]
        if !timed_out && os::display_lost(code, snapshot.ready, os::wayland_path().as_deref()) {
            eprintln!("dwell: Wayland display went away, ending session");
            return 0;
        }
        let exit = if timed_out { Exit::Crash } else { policy::classify(code, snapshot.quitting) };

        // A new version that didn't make it through its trial goes back.
        if let Some(record) = trial.take() {
            let confirmed = snapshot.healthy;
            if !confirmed && exit == Exit::Crash {
                let reason = if timed_out { "it didn't finish starting within 90 s".to_string() } else { policy::describe_exit(code) };
                match roll_back(&data_dir, record.clone(), &reason) {
                    Ok(record) => {
                        let _ = super::log::append(
                            &data_dir,
                            &format!("{}  update to {} failed: {reason}\n  then: rolled back to {}", stamp(), record.to, record.from),
                        );
                        launch = Launch { show: false, after_crash: true };
                        continue;
                    }
                    Err(why) => {
                        let _ = super::log::append(&data_dir, &format!("{}  update to {} failed ({reason}) and couldn't be rolled back: {why}", stamp(), record.to));
                    }
                }
            } else if !confirmed {
                // Quit or killed during the trial: try again next start.
                trial = Some(record);
            }
        }

        match exit {
            Exit::Quit | Exit::Killed | Exit::AlreadyRunning => return 0,
            Exit::Restart => {
                launch = Launch { show: false, after_crash: false };
            }
            Exit::UpdateInstalled => {
                let mut state = super::load(&data_dir);
                state.after_update();
                let _ = super::save(&data_dir, &state);
                trial = trial_record();
                launch = Launch { show: false, after_crash: false };
            }
            Exit::Crash => {
                let mut state = super::load(&data_dir);
                let safe_before = state.in_safe_mode();
                let (decision, outcome) = state.on_crash(super::now_unix(), code, &snapshot, super::builtin_name);
                let _ = super::save(&data_dir, &state);
                let then = match (&decision, outcome.quarantined.is_empty(), outcome.entered_safe_mode) {
                    (Decision::GiveUp, _, _) => "stopped: it kept crashing in safe mode".to_string(),
                    (Decision::Restart { delay_secs }, quarantine_none, safe) => {
                        let mut text = format!("restarted after {delay_secs} s");
                        if !quarantine_none {
                            text.push_str(&format!("; turned off custom widget {}", outcome.quarantined.join(", ")));
                        }
                        if safe {
                            text.push_str("; entered safe mode");
                        }
                        text
                    }
                };
                let _ = super::log::append(&data_dir, &entry(code, &snapshot, uptime, safe_before, &then));
                match decision {
                    Decision::GiveUp => {
                        let notice = state.notice.clone().unwrap_or_default();
                        crate::win::message_box("Dwell stopped", &format!("{}\n\n{}\n\nCrash log: {}", notice.title, notice.body, super::log::path(&data_dir).display()), true);
                        return 0;
                    }
                    Decision::Restart { delay_secs } => {
                        pause(Duration::from_secs(delay_secs));
                        if ending() {
                            return 0;
                        }
                        launch = Launch { show: false, after_crash: true };
                    }
                }
            }
        }
    }
}

fn spawn(exe: &Path, launch: &Launch) -> std::io::Result<Child> {
    let mut command = Command::new(exe);
    command.arg("--child");
    if launch.show {
        command.arg("--show");
    }
    if launch.after_crash {
        command.arg("--after-crash");
    }
    command.env(ENV_PID, std::process::id().to_string());
    command.env("DWELL_SUPERVISOR_PROTOCOL", PROTOCOL.to_string());
    command.spawn()
}

/// Waits for the daemon, keeping the session-end window answered. During a
/// trial, confirms the new version once it reports healthy, and stops it if
/// it never gets there. Returns (exit code, stopped for taking too long).
fn wait(child: &mut Child, owner: Option<&Owner>, mut trial: Option<&mut Record>, data_dir: &Path) -> (u32, bool) {
    let started = Instant::now();
    let mut timed_out = false;
    let mut told_to_end: Option<Instant> = None;
    while !os::wait_a_while(child) {
        if stuck_in_fault_reporting(owner, child.id()) {
            // The fault dialog's owner goes too, or its window stays up.
            for (pid, parent) in super::fault::fault_reporters() {
                if parent == child.id() {
                    os::kill(pid);
                }
            }
            os::kill_with(child, super::fault::STUCK_EXIT);
        }
        // Windows tells the daemon about the session ending itself. A Unix
        // signal may have reached only the supervisor: pass it on, and
        // don't wait for ever for a daemon that doesn't act on it.
        if cfg!(unix) && ending() {
            match told_to_end {
                None => {
                    os::ask_to_end(child);
                    told_to_end = Some(Instant::now());
                }
                Some(at) if at.elapsed() > Duration::from_secs(5) => {
                    let _ = child.kill();
                }
                Some(_) => {}
            }
        }
        if let Some(record) = trial.as_deref_mut() {
            if record.phase == Phase::Trial {
                if owner.is_some_and(Owner::healthy) {
                    record.phase = Phase::Confirmed;
                    record.announced = true;
                    let _ = install::save(data_dir, record);
                } else if started.elapsed() > TRIAL_TIMEOUT && !timed_out {
                    timed_out = true;
                    let _ = child.kill();
                }
            }
        }
    }
    let code = child.wait().map(os::exit_code).unwrap_or(u32::MAX);
    (code, timed_out)
}

fn stuck_in_fault_reporting(owner: Option<&Owner>, child: u32) -> bool {
    let Some(age) = owner.and_then(Owner::beat_age) else { return false };
    if age < STUCK_AFTER_MS {
        return false;
    }
    let reporters = super::fault::fault_reporters();
    // Its own reporter (an unhandled exception), or, after longer, any: a
    // fail-fast is reported by the WER service, not by a child of the daemon.
    reporters.iter().any(|(_, parent)| *parent == child) || (!reporters.is_empty() && age >= STUCK_ANY_AFTER_MS)
}

fn roll_back(data_dir: &Path, mut record: Record, reason: &str) -> Result<Record, String> {
    install::rollback(&record)?;
    record.phase = Phase::RolledBack;
    record.reason = Some(reason.to_string());
    record.announced = false;
    install::save(data_dir, &record).map_err(|error| error.to_string())?;
    Ok(record)
}

fn entry(code: u32, snapshot: &Snapshot, uptime: Duration, safe: bool, then: &str) -> String {
    let culprit = policy::Culprit::from(snapshot).describe(super::builtin_name);
    let mut text = format!(
        "{}  Dwell {}  exit {}\n  mode: {} · dashboard: {} · ran {}\n  doing: {culprit}",
        stamp(),
        snapshot.version.as_deref().unwrap_or(crate::update::version::current()),
        policy::describe_exit(code),
        if safe { "safe" } else { "normal" },
        if snapshot.visible { "visible" } else { "hidden" },
        human(uptime),
    );
    if let Some(panic) = &snapshot.panic {
        text.push_str(&format!("\n  panic: {}", super::log::scrub(panic)));
    }
    if let Some(fault) = snapshot.fault {
        text.push_str(&format!("\n  exception: {}", policy::describe_exit(fault)));
    }
    text.push_str(&format!("\n  then: {then}"));
    text
}

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn human(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s => format!("{} h", s / 3600),
    }
}

/// Sleeps, still answering whatever the system asks of the process.
fn pause(duration: Duration) {
    let until = Instant::now() + duration;
    while !ending() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        os::idle(left.min(Duration::from_millis(500)));
    }
}

fn ending() -> bool {
    ENDING.load(Ordering::Acquire) || os::shutting_down()
}

#[cfg(windows)]
mod os {
    use super::ENDING;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjects, QS_ALLINPUT};

    /// True once the child has exited; otherwise returns after half a
    /// second or a window message, with the messages answered.
    pub fn wait_a_while(child: &mut Child) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        let handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        let result = unsafe { MsgWaitForMultipleObjects(1, &handle, 0, 500, QS_ALLINPUT) };
        if result == WAIT_OBJECT_0 {
            return true;
        }
        pump_messages();
        false
    }

    pub fn exit_code(status: std::process::ExitStatus) -> u32 {
        status.code().unwrap_or(-1) as u32
    }

    pub fn kill(pid: u32) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }

    pub fn kill_with(child: &Child, code: u32) {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        unsafe { TerminateProcess(child.as_raw_handle() as _, code) };
    }

    /// Windows tells every process itself.
    pub fn ask_to_end(_child: &Child) {}

    /// The supervisor only waits; its pages (mostly the shared exe image)
    /// needn't stay resident.
    pub fn trim_working_set() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
    }

    pub fn idle(duration: Duration) {
        unsafe { MsgWaitForMultipleObjects(0, std::ptr::null(), 0, duration.as_millis() as u32, QS_ALLINPUT) };
        pump_messages();
    }

    fn pump_messages() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn shutting_down() -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
        unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
    }

    /// A hidden top-level window: message-only windows don't get
    /// WM_QUERYENDSESSION, which is how logoff and shutdown are told apart
    /// from a crash.
    pub fn listen_for_session_end() {
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, RegisterClassW, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED};

        unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            match msg {
                WM_QUERYENDSESSION => {
                    ENDING.store(true, Ordering::Release);
                    1
                }
                WM_ENDSESSION => {
                    // wparam 0: the session end was cancelled.
                    ENDING.store(wparam != 0, Ordering::Release);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }

        let class: Vec<u16> = "DwellSupervisor".encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(proc);
            wc.hInstance = instance;
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null());
        }
    }
}

#[cfg(unix)]
mod os {
    use super::ENDING;
    use std::process::Child;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    pub(super) fn wayland_path() -> Option<std::path::PathBuf> {
        #[cfg(feature = "test-hooks")]
        if std::env::var_os(crate::recovery::headless::ENV).is_some() {
            return None;
        }
        if std::env::var_os("WAYLAND_SOCKET").is_some() {
            return None; // Inherited descriptor, no reliable path to probe.
        }
        let path = std::path::PathBuf::from(std::env::var_os("WAYLAND_DISPLAY").filter(|s| !s.is_empty())?);
        if path.is_absolute() {
            return Some(path);
        }
        let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        runtime.is_absolute().then(|| runtime.join(path))
    }

    pub(super) fn display_lost(code: u32, ready: bool, path: Option<&std::path::Path>) -> bool {
        use std::io::ErrorKind;
        use std::os::unix::net::UnixStream;

        // Slint startup and event-loop errors share code 3. Only probe after
        // the daemon ran its first timer. A crashed compositor can leave a
        // stale socket behind, so existence alone isn't enough.
        if !ready || code != super::policy::code::STARTUP_FAILED {
            return false;
        }
        path.is_some_and(|path| {
            matches!(UnixStream::connect(path), Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused))
        })
    }

    #[test]
    fn only_a_running_ui_losing_its_display_skips_recovery() {
        use super::policy::code::STARTUP_FAILED;
        use std::os::unix::net::UnixListener;

        let path = std::env::temp_dir().join(format!("dwell-wayland-test-{}", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        assert!(!display_lost(STARTUP_FAILED, true, Some(&path)));
        drop(listener);
        assert!(display_lost(STARTUP_FAILED, true, Some(&path)));
        std::fs::remove_file(&path).unwrap();
        assert!(display_lost(STARTUP_FAILED, true, Some(&path)));
        assert!(!display_lost(STARTUP_FAILED, false, Some(&path)));
        assert!(!display_lost(STARTUP_FAILED, true, None));
        assert!(!display_lost(139, true, Some(&path)));
        assert!(!display_lost(101, true, Some(&path)));
    }

    /// True once the child has exited; otherwise returns after half a second.
    pub fn wait_a_while(child: &mut Child) -> bool {
        for _ in 0..10 {
            if !matches!(child.try_wait(), Ok(None)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// One number for both ways a process ends: its exit code, or 128 plus
    /// the signal that ended it (what the daemon's own fault handler exits
    /// with too, see `fault`).
    pub fn exit_code(status: std::process::ExitStatus) -> u32 {
        use std::os::unix::process::ExitStatusExt;
        match (status.code(), status.signal()) {
            (Some(code), _) => code as u32,
            (None, Some(signal)) => super::super::fault::SIGNAL_BASE + signal as u32,
            (None, None) => u32::MAX,
        }
    }

    pub fn kill(pid: u32) {
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }

    /// A killed process can't be given an exit code here; the caller's
    /// "stuck" case doesn't arise without fault dialogs anyway.
    pub fn kill_with(child: &Child, _code: u32) {
        kill(child.id());
    }

    pub fn ask_to_end(child: &Child) {
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    }

    pub fn trim_working_set() {}

    pub fn idle(duration: Duration) {
        std::thread::sleep(duration);
    }

    pub fn shutting_down() -> bool {
        false
    }

    extern "C" fn on_signal(_signal: libc::c_int) {
        ENDING.store(true, Ordering::Release);
    }

    /// Logout, shutdown, `kill`, Ctrl+C in a terminal, the terminal closing:
    /// all mean "stop Dwell", none is a crash to restart from.
    pub fn listen_for_session_end() {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
            libc::sigemptyset(&mut action.sa_mask);
            for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }
}

/// The daemon's side: maps the breadcrumb page and quits with its
/// supervisor (Task Manager's End task on the supervisor means "stop Dwell").
pub fn attach_child(on_supervisor_gone: impl FnOnce() + Send + 'static) -> bool {
    let Some(pid) = std::env::var(ENV_PID).ok().and_then(|pid| pid.parse::<u32>().ok()) else {
        return false;
    };
    let attached = crumb::attach(pid);
    if attached {
        crumb::beat();
        crumb::set_version(crate::update::version::current());
    }
    crate::win::spawn_process_watch(pid, on_supervisor_gone);
    attached
}

