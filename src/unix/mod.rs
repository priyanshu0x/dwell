//! Linux plumbing for the daemon, behind the same names as win.rs. What a
//! Linux desktop can't answer (docs/guide.md, *Dwell on Linux*, says which;
//! docs/decisions.md why) returns the harmless answer here, so no caller
//! needs to know the platform.

mod commands;
mod conflicts;
pub use conflicts::{shortcut_owners, snapshot_install};
pub use commands::*;
mod curtain;
mod display;
pub(crate) mod dbus;
mod idle;
mod shortcuts;
pub(crate) mod secret_service;
mod x11;

use slint::ComponentHandle;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Matches the installed dwell.desktop launcher and its themed icon.
pub(crate) const XDG_APP_ID: &str = "dwell";

/// Wayland when the compositor offers it, as winit chooses for the window.
pub(crate) fn wayland_session() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET")
}

fn headless() -> bool {
    #[cfg(feature = "test-hooks")]
    return std::env::var_os(crate::recovery::headless::ENV).is_some();
    #[cfg(not(feature = "test-hooks"))]
    false
}

/// The calling thread's id as the system knows it; never 0.
pub fn thread_id() -> u32 {
    (unsafe { libc::gettid() }) as u32
}

fn clock(id: libc::clockid_t) -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(id, &mut time) };
    Duration::new(time.tv_sec.max(0) as u64, time.tv_nsec.clamp(0, 999_999_999) as u32)
}

/// Milliseconds since boot, sleep included: one clock for the supervisor
/// and its daemon to compare beats on.
pub fn boot_millis() -> u64 {
    clock(libc::CLOCK_BOOTTIME).as_millis() as u64
}

/// Nothing to do: a program started without a terminal opens none here.
pub fn no_console_window(_command: &mut Command) {}

/// Milliseconds since the last keyboard or mouse input; 0 when this desktop
/// has no way to tell (`idle_unavailable_notice`).
pub fn idle_millis() -> u64 {
    idle::idle_millis()
}

pub use idle::display_requested;

/// True when the window in front is fullscreen. X11 only: a Wayland
/// compositor tells no program about another's windows. Video players and
/// games there hold an idle inhibitor instead, which the idle count obeys.
pub fn foreground_is_fullscreen() -> bool {
    !wayland_session() && x11::active_window_is_fullscreen()
}

pub fn hotkey_loop(chord: crate::hotkey::Chord, worker: crate::hotkey::Worker) {
    if headless() && std::env::var_os("DWELL_TEST_SHORTCUTS").is_none() { return; }
    if wayland_session() {
        if let Err(error) = shortcuts::run(chord, worker) {
            eprintln!("Dwell shortcut: {error}");
        }
    } else {
        x11::hotkey_loop(chord, worker);
    }
}

/// The face for the big clock digits: `(family, weight, width factor)`.
/// Impact where someone installed it (it can't be bundled: it isn't free);
/// otherwise the bundled JetBrains Mono at its heaviest, drawn smaller by
/// as much as its digits are wider, so the clock keeps to its room instead
/// of running into the weather beside it, as the system's default font did.
pub fn clock_digits() -> (&'static str, i32, f32) {
    static IMPACT: OnceLock<bool> = OnceLock::new();
    fn holds_impact(folder: &Path, depth: u8) -> bool {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                depth > 0 && holds_impact(&path, depth - 1)
            } else {
                entry.file_name().to_string_lossy().eq_ignore_ascii_case("impact.ttf")
            }
        })
    }
    let installed = *IMPACT.get_or_init(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        [PathBuf::from("/usr/share/fonts"), PathBuf::from("/usr/local/share/fonts"), home.join(".local/share/fonts"), home.join(".fonts")]
            .iter()
            .any(|folder| holds_impact(folder, 4))
    });
    if installed {
        ("Impact", 400, 1.0)
    } else {
        ("JetBrains Mono", 800, 0.77)
    }
}

/// Whether anything shows tray icons here: stock GNOME doesn't.
fn tray_host_present() -> bool {
    let ask = || {
        let reply = dbus::session()?
            .call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "NameHasOwner", &("org.kde.StatusNotifierWatcher",))
            .ok()?;
        let body = reply.body();
        body.deserialize::<bool>().ok()
    };
    ask().unwrap_or(false)
}

/// The first start's notification: where Dwell went and how to open it,
/// naming only the ways this desktop has.
pub fn first_run_notice(hotkey: &str, minutes: u64) -> (&'static str, String) {
    let tray = tray_host_present();
    let way_in = match (!hotkey.is_empty(), tray) {
        (true, true) => format!("Press {hotkey} or click the tray icon"),
        (true, false) => format!("Press {hotkey}"),
        (false, true) => "Click the tray icon".into(),
        (false, false) => "Run \"dwell --show\"".into(),
    };
    let by_itself = match idle::source() {
        idle::Source::None => String::new(),
        _ => format!(" It also opens by itself after {minutes} min without mouse or keyboard."),
    };
    let rest = if tray { " Right-click the icon for layouts and settings." } else { " This desktop shows no tray icons: press S on the dashboard for settings." };
    (if tray { "Dwell is running in the tray" } else { "Dwell is running" }, format!("{way_in} to open the dashboard.{by_itself}{rest}"))
}

/// Said once at startup when nothing reports idle time: Dwell then only
/// opens when asked.
pub fn idle_unavailable_notice() -> Option<(&'static str, &'static str)> {
    (idle::source() == idle::Source::None).then_some((
        "Dwell can't see idle time here",
        "This desktop doesn't report how long the keyboard and mouse have been still, so the dashboard won't open by itself. Open it from the tray icon or with \"dwell --show\".",
    ))
}

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

fn autostart_file() -> Option<PathBuf> {
    Some(config_home()?.join("autostart").join("dwell.desktop"))
}

/// The Exec line's quoting: inside double quotes, these four are escaped.
fn desktop_quote(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for letter in path.display().to_string().chars() {
        if matches!(letter, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(letter);
    }
    quoted.push('"');
    // The Exec key reads % as a field code.
    quoted.replace('%', "%%")
}

fn autostart_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Dwell\nComment=A calm dashboard for the screensaver hour\nExec={} --daemon\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        desktop_quote(exe)
    )
}

/// An XDG autostart entry: every desktop (and `dex` on bare window
/// managers) starts what `~/.config/autostart` lists.
pub fn start_at_login_enabled() -> bool {
    autostart_file().is_some_and(|file| file.is_file())
}

pub fn set_start_at_login(enabled: bool) -> bool {
    let Some(file) = autostart_file() else {
        return false;
    };
    match std::env::current_exe() {
        Ok(exe) => write_autostart(&file, enabled.then_some(exe.as_path())),
        Err(_) => !enabled && write_autostart(&file, None),
    }
}

/// Writes the entry for `exe`, or removes it for `None`. True when the file
/// is then as asked.
fn write_autostart(file: &Path, exe: Option<&Path>) -> bool {
    let Some(exe) = exe else {
        let _ = std::fs::remove_file(file);
        return !file.exists();
    };
    file.parent().is_some_and(|folder| std::fs::create_dir_all(folder).is_ok()) && std::fs::write(file, autostart_entry(exe)).is_ok()
}

fn with_window<R>(act: impl FnOnce(&slint::Window) -> R) -> Option<R> {
    let app = crate::APP.with(|slot| slot.borrow().clone())?;
    let ui = app.dashboard()?;
    Some(act(ui.window()))
}

/// The native window, when there is one: not off the UI thread, not in a
/// headless test, not before the first show.
fn with_native<R>(act: impl FnOnce(&slint::winit_030::winit::window::Window) -> R) -> Option<R> {
    use slint::winit_030::WinitWindowAccessor;
    with_window(|window| window.with_winit_window(act)).flatten()
}

// The window had the keyboard at some point since it was shown.
static WAS_IN_FRONT: AtomicBool = AtomicBool::new(false);

fn in_front() -> bool {
    let focused = with_native(|window| window.has_focus()).unwrap_or(false);
    if focused {
        WAS_IN_FRONT.store(true, Ordering::Relaxed);
    }
    focused
}

/// Covers a screen. The compositor picks which one (the one in use, as a
/// rule) and takes panels and docks out of the way; a window sized to the
/// monitor by hand, as on Windows, would sit under them.
pub fn cover_screen(window: &slint::Window) {
    // Hiding destroyed the last native window, but Slint still counts it as
    // fullscreen and would open the next one at its ordinary size.
    window.set_fullscreen(false);
    window.set_fullscreen(true);
}

pub use curtain::{clear as clear_dark_screens, darken_other_screens, watch_screens};

/// Asks for the keyboard. A Wayland compositor may refuse a window the user
/// didn't just open; there is no stronger way to ask.
pub fn focus_own_window(_title: &str) {
    with_native(|window| window.focus_window());
}

/// Through Slint, which closes the native window on hide: Wayland has no
/// "hidden" state to keep it in, and a newly opened window is what
/// compositors give the keyboard to.
pub fn set_own_window_shown(_title: &str, shown: bool) {
    if headless() {
        return;
    }
    WAS_IN_FRONT.store(false, Ordering::Relaxed);
    with_window(|window| {
        let _ = if shown { window.show() } else { window.hide() };
    });
}

/// Fullscreen windows are stacked above the rest by the window manager;
/// "always on top" is not something a Wayland program can ask for.
pub fn raise_own_window(_title: &str) {}

pub fn own_window_is_foreground(_title: &str) -> bool {
    in_front()
}

pub fn own_window_has_keyboard(_title: &str) -> bool {
    in_front()
}

/// Shown, but the user went to another app. Nothing says which window is
/// above which, so: it had the keyboard, lost it, and there is no second
/// screen it could still be in view on. A window that never got the
/// keyboard (a compositor can refuse) is left alone rather than hidden.
pub fn own_window_covered(_title: &str) -> bool {
    if in_front() || !WAS_IN_FRONT.load(Ordering::Relaxed) {
        return false;
    }
    with_native(|window| window.is_visible() != Some(false) && window.available_monitors().count() <= 1).unwrap_or(false)
}

/// Windows drops its always-on-top window behind the app the user switches
/// to; here the window manager does that by itself.
pub fn spawn_foreground_watch(_title: &'static str) {}

/// Largest window side the software renderer can draw (see win.rs).
pub const MAX_WINDOW_SIDE: i32 = 16384;

#[allow(dead_code)]
pub fn clamp_window_size(width: i32, height: i32) -> (i32, i32) {
    (width.min(MAX_WINDOW_SIDE), height.min(MAX_WINDOW_SIDE))
}

/// Compositors size a fullscreen window to its screen and nothing else can
/// resize it, so there is no request to refuse.
pub fn cap_own_window_size(_title: &str) {}

pub(crate) use display::fullscreen_ready;

pub fn monitor_inches(_title: &str) -> Option<f32> {
    display::diagonal()
}

pub fn window_display_scale(_title: &str) -> Option<f32> {
    with_native(|window| window.scale_factor() as f32)
}

// Open without following symlinks and check ownership on the same handle we chmod.
fn private_dir(dir: &Path) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    if let Err(error) = std::fs::DirBuilder::new().mode(0o700).create(dir) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return false;
        }
    }
    let Ok(folder) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(dir) else {
        return false;
    };
    let uid = unsafe { libc::getuid() };
    folder.metadata().is_ok_and(|meta| meta.uid() == uid) && folder.set_permissions(std::fs::Permissions::from_mode(0o700)).is_ok()
}

/// Sockets and locks for this user's Dwell: `$XDG_RUNTIME_DIR/dwell`, which
/// only they can read and which is emptied at logout.
pub fn runtime_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        #[allow(unused_mut)]
        let mut name = String::from("dwell");
        // A test daemon beside the user's gets a folder of its own.
        #[cfg(feature = "test-hooks")]
        if let Some(suffix) = std::env::var("DWELL_TEST_INSTANCE").ok().filter(|suffix| !suffix.is_empty()) {
            name = format!("dwell.{suffix}");
        }
        let uid = unsafe { libc::getuid() };
        let session = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_absolute()).map(|path| path.join(&name));
        // /tmp is shared: a folder there counts only when it is really ours.
        let shared = std::env::temp_dir().join(format!("{name}-{uid}"));
        session.into_iter().chain([shared]).find(|dir| private_dir(dir)).unwrap_or_else(|| {
            let data = crate::settings::store::data_dir();
            let _ = std::fs::create_dir_all(&data);
            let run = data.join("run");
            // Fail closed if no private directory is available.
            if private_dir(&run) { run } else { PathBuf::from("/dev/null/dwell") }
        })
    })
    .clone()
}

fn try_lock(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

fn lock_file() -> Option<std::fs::File> {
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(runtime_dir().join("instance.lock")).ok()
}

/// Claims the single-instance lock. False when another instance holds it.
/// The file is deliberately leaked: the kernel drops the lock when the
/// process ends, however it ends.
pub fn claim_single_instance() -> bool {
    let Some(file) = lock_file() else {
        // Without a lock we can't tell; running is better than refusing to start.
        return true;
    };
    let claimed = try_lock(&file);
    if claimed {
        std::mem::forget(file);
    }
    claimed
}

/// True when a Dwell daemon (its supervisor) runs in this session.
pub fn daemon_running() -> bool {
    // Taking the lock proves nobody holds it; closing the file gives it back.
    lock_file().is_some_and(|file| !try_lock(&file))
}

fn control_socket() -> PathBuf {
    runtime_dir().join("control.sock")
}

/// One datagram to the daemon. It may still be starting (the supervisor
/// holds the lock before its child listens), so a refusal is retried.
fn signal(word: &'static [u8]) {
    let Ok(socket) = UnixDatagram::unbound() else {
        return;
    };
    for _ in 0..40 {
        if socket.send_to(word, control_socket()).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

type Listener = (&'static [u8], Box<dyn Fn() + Send>);

/// Calls `on_signal` (on a worker thread) for every `word` another launch
/// sends. One socket and one thread serve all the words.
fn spawn_listener(word: &'static [u8], on_signal: impl Fn() + Send + 'static) {
    static LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());
    let mut listeners = LISTENERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    listeners.push((word, Box::new(on_signal)));
    if listeners.len() > 1 {
        return;
    }
    // A daemon that crashed left its socket file behind; the instance lock
    // already says nobody else is listening on it.
    let _ = std::fs::remove_file(control_socket());
    let Ok(socket) = UnixDatagram::bind(control_socket()) else {
        return;
    };
    let spawned = std::thread::Builder::new().name("dwell-instance".into()).spawn(move || {
        let mut word = [0u8; 16];
        while let Ok(length) = socket.recv(&mut word) {
            let listeners = LISTENERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            for (wanted, on_signal) in listeners.iter() {
                if *wanted == &word[..length] {
                    on_signal();
                }
            }
        }
    });
    drop(spawned);
}

/// `dwell update install` left a verified update for the running daemon.
pub fn signal_update() {
    signal(b"update");
}

pub fn spawn_update_listener(on_signal: impl Fn() + Send + 'static) {
    spawn_listener(b"update", on_signal);
}

/// Asks the running instance to show its dashboard.
pub fn signal_show() {
    signal(b"show");
}

pub fn spawn_show_listener(on_show: impl Fn() + Send + 'static) {
    spawn_listener(b"show", on_show);
}

/// A tray that takes icons is running.
pub fn tray_host_ready() -> bool {
    dbus::session().is_some_and(|bus| {
        dbus::property(bus, "org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher", "IsStatusNotifierHostRegistered")
            == Some(true)
    })
}

/// Calls `on_ready` (on a worker thread) once a tray takes icons. At login
/// Dwell can start before the desktop's tray has, and Slint asks only once.
pub fn spawn_tray_host_wait(on_ready: impl FnOnce() + Send + 'static) {
    if dbus::session().is_none() {
        return;
    }
    let spawned = std::thread::Builder::new().name("dwell-tray-wait".into()).spawn(move || {
        // Often while a login settles, then seldom: some desktops have no
        // tray until the user installs one.
        let mut asked = 0;
        while !tray_host_ready() {
            asked += 1;
            std::thread::sleep(Duration::from_secs(if asked < 60 { 1 } else { 15 }));
        }
        on_ready();
    });
    drop(spawned);
}

/// Calls `on_exit` (on a worker thread) when process `pid` ends. Polled:
/// only a parent can wait on a process, and the supervisor is the parent.
pub fn spawn_process_watch(pid: u32, on_exit: impl FnOnce() + Send + 'static) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    let spawned = std::thread::Builder::new().name("dwell-supervisor-watch".into()).spawn(move || {
        // Signal 0 sends nothing; it only says whether the process exists.
        while unsafe { libc::kill(pid, 0) } == 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        on_exit();
    });
    drop(spawned);
}

static END_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn end_requested(_signal: libc::c_int) {
    // Only what a signal handler may do: one write to a pipe.
    let pipe = END_PIPE.load(Ordering::Relaxed);
    if pipe >= 0 {
        unsafe { libc::write(pipe, [1u8].as_ptr().cast(), 1) };
    }
}

/// Calls `on_end` (on a thread of its own) when the session ends or
/// someone asks Dwell to stop: logout and shutdown send SIGTERM, a closed
/// terminal SIGHUP, Ctrl+C SIGINT. If `on_end`'s work (saving, quitting)
/// hasn't ended the process within `grace`, it ends here, with the exit
/// code that the supervisor never restarts.
pub fn spawn_session_end_watch(on_end: impl Fn() + Send + Sync + 'static, grace: Duration) {
    let mut ends = [0 as libc::c_int; 2];
    if END_PIPE.load(Ordering::Relaxed) >= 0 || unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    END_PIPE.store(ends[1], Ordering::Relaxed);
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        unsafe { libc::signal(signal, end_requested as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    let spawned = std::thread::Builder::new().name("dwell-session-end".into()).spawn(move || {
        let mut byte = [0u8; 1];
        loop {
            let read = unsafe { libc::read(ends[0], byte.as_mut_ptr().cast(), 1) };
            if read == 1 {
                break;
            }
            if read == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return;
            }
        }
        on_end();
        std::thread::sleep(grace);
        // Not `exit`: that would run destructors under the UI thread.
        unsafe { libc::_exit(1) };
    });
    drop(spawned);
}

/// No request is sent to find out; a fetch that fails says so itself.
pub fn network_reachable() -> bool {
    true
}

/// Starts a helper program and forgets it, without leaving a zombie.
fn run_detached(mut command: Command) -> bool {
    match command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

fn ran(program: &str, args: &[&str]) -> bool {
    Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

/// A dialog with an OK button, waited for. Linux has no message box of its
/// own: whichever dialog tool the desktop ships, then a notification, and
/// always the terminal, so the text is never lost.
fn dialog(title: &str, text: &str, problem: bool) {
    crate::complain(&format!("{title}: {text}\n"));
    let shown = ran("zenity", &[if problem { "--warning" } else { "--info" }, "--no-markup", "--no-wrap", "--title", title, "--text", text])
        || ran("kdialog", &["--title", title, if problem { "--sorry" } else { "--msgbox" }, text])
        || ran("xmessage", &["-center", "-title", title, text]);
    if !shown {
        notify(title.to_string(), text.to_string(), true);
    }
}

/// A plain message box, on its own thread unless `wait`.
pub fn message_box(title: &str, text: &str, wait: bool) {
    let (title, text) = (title.to_string(), text.to_string());
    let show = move || dialog(&title, &text, true);
    if wait {
        show();
    } else {
        std::thread::spawn(show);
    }
}

/// A message box that waits for OK: for a launch that has no window of its
/// own to say something in.
pub fn plain_box(title: &str, text: &str, problem: bool) {
    dialog(title, text, problem);
}

/// The executables of the other running programs named dwell*: /proc lists
/// this user's, which are the only ones an update could replace.
pub fn running_dwell_exes() -> Vec<PathBuf> {
    let ours = std::env::current_exe().ok();
    let mut found: Vec<PathBuf> = Vec::new();
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return found;
    };
    for process in processes.flatten() {
        if !process.file_name().to_string_lossy().bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(exe) = std::fs::read_link(process.path().join("exe")) else {
            continue;
        };
        // A replaced or removed file (an update's own doing) is not one to ask.
        let named_dwell = exe.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with("dwell"));
        if named_dwell && exe.is_file() && ours.as_deref() != Some(exe.as_path()) && !found.contains(&exe) {
            found.push(exe);
        }
    }
    found
}

fn xdg_open(target: &std::ffi::OsStr) {
    let mut command = Command::new("xdg-open");
    command.arg(target);
    run_detached(command);
}

/// Opens a file in the user's editor for its type.
pub fn open_in_editor(path: &Path) {
    xdg_open(path.as_os_str());
}

/// Shows a folder in the file manager.
pub fn open_folder(path: &Path) {
    xdg_open(path.as_os_str());
}

/// Opens a link in the default browser or mail program. Checked here as
/// well as by the callers: xdg-open would run a file path or any other
/// scheme's handler, and it has no `--` to end its options with.
pub fn open_url(url: &str) {
    let lower = url.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme)) {
        xdg_open(url.as_ref());
    }
}

/// True while the screen is locked, from logind's own record of this
/// session. Fails open: no logind reads as unlocked.
pub fn session_locked() -> bool {
    static LOCKED: AtomicBool = AtomicBool::new(false);
    static WATCH: std::sync::Once = std::sync::Once::new();
    // Asked on a thread of its own: the system bus must not be able to
    // stall the dashboard's one-second tick.
    WATCH.call_once(|| {
        let spawned = std::thread::Builder::new().name("dwell-lock".into()).spawn(|| {
            let Some(bus) = dbus::system() else {
                return;
            };
            loop {
                let locked = dbus::property::<bool>(bus, "org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session", "LockedHint");
                LOCKED.store(locked.unwrap_or(false), Ordering::Relaxed);
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        drop(spawned);
    });
    LOCKED.load(Ordering::Relaxed)
}

/// Two monotonic readings: time since boot including suspend, and the same
/// without it. Their difference over an interval is how long the machine
/// slept; neither moves when the wall clock is changed.
pub fn monotonic() -> (Duration, Duration) {
    // In this order, so that the first is never behind the second.
    let awake = clock(libc::CLOCK_MONOTONIC);
    (clock(libc::CLOCK_BOOTTIME), awake)
}

/// Whether the user may be interrupted right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Interruptible {
    Yes,
    FullScreen,
    No,
}

/// Do-not-disturb belongs to the notification service here, which applies
/// it to what Dwell sends; there is nothing portable to ask beforehand.
pub fn interruptible() -> Interruptible {
    Interruptible::Yes
}

/// Plays a WAV image without waiting for it, with whichever player the
/// sound system ships. Silent on any failure.
pub fn play_wav(wav: &'static [u8]) {
    std::thread::spawn(move || {
        let file = runtime_dir().join("chime.wav");
        if std::fs::File::create(&file).and_then(|mut out| out.write_all(wav)).is_err() {
            return;
        }
        let _ = ["pw-play", "paplay", "aplay"].iter().any(|player| {
            let mut command = Command::new(player);
            if *player == "aplay" {
                command.arg("-q");
            }
            command.arg(&file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
        });
    });
}

fn notify(title: String, body: String, silent: bool) -> bool {
    use zbus::zvariant::Value;
    let Some(bus) = dbus::session() else {
        return false;
    };
    // Off the caller's thread: the notification service may be slow to start.
    std::thread::spawn(move || {
        let mut hints: std::collections::HashMap<&str, Value> = std::collections::HashMap::new();
        if silent {
            hints.insert("suppress-sound", Value::from(true));
        }
        let no_actions: [&str; 0] = [];
        // 0: a new notification. -1: the service's own timeout.
        let message = ("Dwell", 0u32, "", title.as_str(), body.as_str(), &no_actions[..], hints, -1i32);
        let _ = bus.call_method(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications", Some("org.freedesktop.Notifications"), "Notify", &message);
    });
    true
}

/// A desktop notification. False when there is no session bus to send it on.
pub fn tray_notification(title: &str, body: &str, silent: bool) -> bool {
    notify(title.to_string(), body.to_string(), silent)
}

/// The About box doubles as "where is everything": the way in and the
/// settings file, for someone who has lost track of both.
pub fn show_about(settings_path: &Path, hotkey: &str) {
    let way_in = if hotkey.is_empty() {
        "click the tray icon or run dwell show".to_string()
    } else {
        format!("{hotkey}, or click the tray icon")
    };
    let by_itself = match idle::source() {
        idle::Source::None => "No: this desktop doesn't report idle time.",
        _ => "Yes, after the idle time in settings.",
    };
    let text = format!(
        "Dwell — a calm dashboard for the screensaver hour.\n\nVersion: {}\nLicense: MIT\n\nOpen the dashboard: {way_in}.\nOpens by itself: {by_itself}\nKeys on the dashboard: F1.\nSettings: {}",
        crate::update::version::current(),
        settings_path.display()
    );
    std::thread::spawn(move || dialog("About Dwell", &text, false));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_autostart_entry_quotes_the_path_for_the_exec_key() {
        let entry = autostart_entry(Path::new("/home/a b/50% \"$x\"/dwell"));
        assert!(entry.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(entry.contains("\nExec=\"/home/a b/50%% \\\"\\$x\\\"/dwell\" --daemon\n"), "{entry}");
    }

    #[test]
    fn start_at_login_is_a_file_that_comes_and_goes() {
        let folder = std::env::temp_dir().join(format!("dwell-autostart-test-{}", std::process::id()));
        let file = folder.join("autostart").join("dwell.desktop");
        assert!(write_autostart(&file, Some(Path::new("/opt/dwell/dwell"))));
        assert!(std::fs::read_to_string(&file).unwrap().contains("Exec=\"/opt/dwell/dwell\" --daemon"));
        assert!(write_autostart(&file, None) && !file.exists());
        // Removing what isn't there is still "off".
        assert!(write_autostart(&file, None));
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn only_web_and_mail_links_reach_xdg_open() {
        // Nothing to observe but that these return without spawning: a
        // refused link never builds a command.
        open_url("file:///etc/passwd");
        open_url("/usr/bin/true");
        open_url("--version");
    }

    #[test]
    fn private_dir_rejects_symlinks_without_changing_the_target() {
        let base = std::env::temp_dir().join(format!("dwell-dir-test-{}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        let target = base.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o750)).unwrap();
        let link = base.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(!private_dir(&link));
        assert_eq!(target.metadata().unwrap().permissions().mode() & 0o777, 0o750);
        assert!(private_dir(&target));
        assert_eq!(target.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn the_runtime_folder_is_private() {
        use std::os::unix::fs::MetadataExt;
        let dir = runtime_dir();
        let found = std::fs::metadata(&dir).expect("runtime folder");
        assert!(found.is_dir());
        assert_eq!(found.mode() & 0o077, 0, "{}", dir.display());
    }

    #[test]
    fn the_clocks_run() {
        let (with_sleep, awake) = monotonic();
        assert!(with_sleep >= awake);
        assert!(boot_millis() > 0 && thread_id() > 0);
    }
}
