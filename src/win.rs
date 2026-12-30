//! Win32 plumbing for the daemon: idle time, fullscreen detection, the global
//! hotkey, start-at-login, window activation, lock state, monotonic clocks,
//! sounds and tray notifications.

use std::ptr::null_mut;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
#[cfg(not(feature = "microsoft-store"))]
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, RegisterHotKey, UnregisterHotKey, LASTINPUTINFO, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, MessageBoxW, SetForegroundWindow, MB_ICONINFORMATION, MB_OK, MSG,
    WM_HOTKEY,
};

#[cfg(not(feature = "microsoft-store"))]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
// Distinct from the Kotlin build's "ScreenSaverApp" value so the two
// registrations never overwrite each other.
#[cfg(not(feature = "microsoft-store"))]
const RUN_VALUE: &str = "DwellRs";
const HOTKEY_ID: i32 = 0x4457;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The calling thread's id as the system knows it; never 0.
pub fn thread_id() -> u32 {
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Milliseconds since boot, sleep included: one clock for the supervisor
/// and its daemon to compare beats on.
pub fn boot_millis() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

/// Keeps a console program started from this windowless one from flashing
/// a console window.
pub fn no_console_window(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

/// Milliseconds since the last keyboard or mouse input, system-wide.
pub fn idle_millis() -> u64 {
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return 0;
    }
    // Both counters are 32-bit ticks that wrap together every ~49 days.
    u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime))
}

/// A visible video can hold the display awake even in a window. A plain
/// system request (e.g. audio playback) does not reserve the display.
pub fn display_requested() -> bool {
    use windows_sys::Win32::System::Power::{CallNtPowerInformation, SystemExecutionState, ES_DISPLAY_REQUIRED};
    let mut flags = 0u32;
    // SystemExecutionState has no input and returns a single ULONG.
    let status = unsafe {
        CallNtPowerInformation(SystemExecutionState, std::ptr::null(), 0, (&mut flags as *mut u32).cast(), std::mem::size_of::<u32>() as u32)
    };
    status == 0 && flags & ES_DISPLAY_REQUIRED != 0
}

/// True when the foreground window covers its whole monitor (video, game,
/// presentation). Fails open: any API error reads as "not fullscreen".
pub fn foreground_is_fullscreen() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        // The desktop itself is a monitor-sized window; an empty desktop
        // must not count as a fullscreen app.
        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len]);
        if class == "Progman" || class == "WorkerW" {
            return false;
        }

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let mut rect: RECT = std::mem::zeroed();
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 || GetWindowRect(hwnd, &mut rect) == 0 {
            return false;
        }
        let width_gap = (rect.right - rect.left) - (info.rcMonitor.right - info.rcMonitor.left);
        let height_gap = (rect.bottom - rect.top) - (info.rcMonitor.bottom - info.rcMonitor.top);
        // 2px tolerance for borders.
        width_gap.abs() <= 2 && height_gap.abs() <= 2
    }
}

/// Each registration owns a message queue. Saving a new key retires the old queue.
pub fn hotkey_loop(chord: crate::hotkey::Chord, worker: crate::hotkey::Worker) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PeekMessageW, PostThreadMessageW, PM_NOREMOVE, WM_QUIT};
    let mut modifiers = MOD_NOREPEAT;
    if chord.ctrl { modifiers |= MOD_CONTROL; }
    if chord.alt { modifiers |= MOD_ALT; }
    if chord.shift { modifiers |= MOD_SHIFT; }
    let key = match chord.key.as_str() {
        "Space" => u32::from(VK_SPACE),
        k if k.len() == 1 => u32::from(k.as_bytes()[0]),
        k => 0x6f + k[1..].parse::<u32>().unwrap(), // VK_F1 through VK_F12
    };
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        if RegisterHotKey(null_mut(), HOTKEY_ID, modifiers, key) == 0 { return; }
        let id = thread_id();
        worker.on_stop(move || { PostThreadMessageW(id, WM_QUIT, 0, 0); });
        worker.report(chord.label());
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
                worker.press();
            }
        }
        UnregisterHotKey(null_mut(), HOTKEY_ID);
    }
}

// A package can move between versions. Windows registers the opt-in
// startup task with the package, keeping it in sync on update and removal.
#[cfg(feature = "microsoft-store")]
mod packaged_login {
    use windows::ApplicationModel::{StartupTask, StartupTaskState};

    fn task() -> Option<&'static StartupTask> {
        static TASK: std::sync::OnceLock<StartupTask> = std::sync::OnceLock::new();
        if let Some(task) = TASK.get() {
            return Some(task);
        }
        let task = StartupTask::GetAsync(windows::core::h!("DwellStartup")).ok()?.join().ok()?;
        Some(TASK.get_or_init(|| task))
    }

    fn enabled(state: StartupTaskState) -> bool {
        matches!(state, StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy)
    }

    pub fn start_at_login_enabled() -> bool {
        task().and_then(|task| task.State().ok()).is_some_and(enabled)
    }

    pub fn set_start_at_login(on: bool) -> bool {
        let Some(task) = task() else { return false };
        if on {
            task.RequestEnableAsync().and_then(|op| op.join()).is_ok_and(enabled)
        } else {
            task.Disable().is_ok() && task.State().is_ok_and(|state| !enabled(state))
        }
    }

    pub fn enable_login_for(_exe: &std::path::Path) -> bool {
        set_start_at_login(true)
    }
}

#[cfg(feature = "microsoft-store")]
pub use packaged_login::{enable_login_for, set_start_at_login, start_at_login_enabled};

#[cfg(not(feature = "microsoft-store"))]
pub fn start_at_login_enabled() -> bool {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut())
    };
    status == 0
}

#[cfg(not(feature = "microsoft-store"))]
pub fn set_start_at_login(enabled: bool) -> bool {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    if !enabled {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        return !start_at_login_enabled();
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    enable_login_for(&exe)
}

#[cfg(not(feature = "microsoft-store"))]
pub fn enable_login_for(exe: &std::path::Path) -> bool {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let command = wide(&format!("\"{}\" --daemon", exe.display()));
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            REG_SZ,
            command.as_ptr().cast(),
            (command.len() * std::mem::size_of::<u16>()) as u32,
        )
    };
    status == 0
}

pub fn bin_dir() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Dwell").join("bin"))
}

// Windows launches the installed executable directly. The marker keeps
// uninstall from removing an unrelated file in a custom bin directory.
pub fn install_launcher(exe: &std::path::Path) -> Result<(), String> {
    std::fs::write(exe.with_extension("installed"), b"Dwell\n").map_err(|e| e.to_string())
}

pub fn owns_install(exe: &std::path::Path) -> bool {
    std::fs::read(exe.with_extension("installed")).is_ok_and(|bytes| bytes == b"Dwell\n")
}

pub fn remove_launcher(exe: &std::path::Path) -> Result<(), String> {
    if owns_install(exe) {
        std::fs::remove_file(exe.with_extension("installed")).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn can_start_here() -> bool { true }
pub fn detach(cmd: &mut std::process::Command) { no_console_window(cmd); }

pub fn daemon_status() -> String {
    if daemon_running() { "running" } else { "stopped" }.into()
}

/// The face for the big clock digits: `(family, weight, width factor)`.
/// Impact is part of every Windows.
pub fn clock_digits() -> (&'static str, i32, f32) {
    ("Impact", 400, 1.0)
}

/// The first start's notification: where Dwell went and how to open it.
pub fn first_run_notice(hotkey: &str, minutes: u64) -> (&'static str, String) {
    let way_in = if hotkey.is_empty() { "Click the tray icon".into() } else { format!("Press {hotkey} or click the tray icon") };
    (
        "Dwell is running in the tray",
        format!("{way_in} to open the dashboard. It also opens by itself after {minutes} min without mouse or keyboard. Right-click the icon for layouts and settings."),
    )
}

/// Windows always reports idle time.
pub fn idle_unavailable_notice() -> Option<(&'static str, &'static str)> {
    None
}

/// Covers the monitor under the pointer by hand: Slint's set_fullscreen()
/// left the frameless window unpainted (see-through) on Windows when tested
/// with the OpenGL renderer.
pub fn cover_screen(window: &slint::Window) {
    if let Some((x, y, width, height)) = pointer_monitor_bounds() {
        window.set_position(slint::PhysicalPosition::new(x, y));
        window.set_size(slint::PhysicalSize::new(width, height));
    }
}

/// Physical bounds `(x, y, width, height)` of the monitor under the pointer,
/// which is where the user is looking when the dashboard is summoned.
fn pointer_monitor_bounds() -> Option<(i32, i32, u32, u32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::MonitorFromPoint;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let r = info.rcMonitor;
        Some((r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32))
    }
}

/// Gives the window the keyboard. Call it on the UI thread.
///
/// Windows refuses `SetForegroundWindow` to a process that did not get the
/// last input, which is every show the user did not start here: idle,
/// a restart, an update. The window then covers the screen while Esc still
/// goes to the app behind it, so each refusal is followed by a stronger way.
pub fn focus_own_window(title: &str) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SendInput, SetFocus, INPUT, INPUT_MOUSE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{BringWindowToTop, IsHungAppWindow};

    let hwnd = own_window(title);
    if hwnd.is_null() {
        return;
    }
    unsafe {
        if GetForegroundWindow() == hwnd {
            // In front, yet the keys may still go nowhere: the focus inside
            // the thread can be left unset by an activation from outside.
            if GetFocus() != hwnd {
                SetFocus(hwnd);
            }
            return;
        }
        SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return;
        }
        // Sharing the front window's input queue makes this thread count
        // as the one with the input. Not with a hung app: the calls below
        // would wait on it.
        let front = GetForegroundWindow();
        let theirs = if front.is_null() { 0 } else { GetWindowThreadProcessId(front, null_mut()) };
        let ours = GetCurrentThreadId();
        if !skip_attach() && theirs != 0 && theirs != ours && IsHungAppWindow(front) == 0 && AttachThreadInput(ours, theirs, 1) != 0 {
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            AttachThreadInput(ours, theirs, 0);
        }
        if GetForegroundWindow() == hwnd {
            return;
        }
        // Attaching fails against elevated or hung windows. An empty mouse
        // event makes this process the last to have had input; it moves
        // and presses nothing.
        let mut nothing: INPUT = std::mem::zeroed();
        nothing.r#type = INPUT_MOUSE;
        SendInput(1, &nothing, std::mem::size_of::<INPUT>() as i32);
        SetForegroundWindow(hwnd);
    }
}

/// Lets the end-to-end test reach the last resort in `focus_own_window`.
fn skip_attach() -> bool {
    cfg!(feature = "test-hooks") && std::env::var_os("DWELL_TEST_FOCUS_NO_ATTACH").is_some()
}

/// Not on Windows yet: the dashboard covers one monitor and the others stay
/// as they are.
pub fn darken_other_screens(_right_click_hides: bool, _on_dismiss: impl Fn() + 'static, open: impl FnOnce() + 'static) {
    open();
}

pub fn clear_dark_screens() {}

pub fn watch_screens() {}

/// Windows keeps a notification area; an icon never has to wait for one.
pub fn tray_host_ready() -> bool {
    true
}

pub fn spawn_tray_host_wait(_on_ready: impl FnOnce() + Send + 'static) {}

/// Hides or reveals the window without telling Slint, which would destroy
/// the native window on hide and pay to rebuild it on every show.
pub fn set_own_window_shown(title: &str, shown: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOW};
    let hwnd = own_window(title);
    if !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, if shown { SW_SHOW } else { SW_HIDE }) };
    }
}

fn own_window(title: &str) -> HWND {
    find_own_window(title, false)
}

fn class_of(hwnd: HWND) -> String {
    let mut class = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&class[..len])
}

/// The desktop and the taskbar: in front without covering anything.
fn is_shell(hwnd: HWND) -> bool {
    matches!(class_of(hwnd).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

fn is_topmost(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, GWL_EXSTYLE, WS_EX_TOPMOST};
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
}

fn set_topmost(hwnd: HWND, after: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    // Async: the watch thread must not wait on a busy UI thread.
    unsafe { SetWindowPos(hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
}

/// Puts the dashboard back above everything; every show does it, because
/// `yield_to_foreground` may have taken that away.
pub fn raise_own_window(title: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::HWND_TOPMOST;
    let hwnd = own_window(title);
    if !hwnd.is_null() {
        set_topmost(hwnd, HWND_TOPMOST);
    }
}

pub fn own_window_is_foreground(title: &str) -> bool {
    let hwnd = own_window(title);
    !hwnd.is_null() && unsafe { GetForegroundWindow() } == hwnd
}

/// Foreground, and the keyboard focus inside the UI thread is on the window
/// too: being the foreground window alone does not deliver keys to it.
pub fn own_window_has_keyboard(title: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GUITHREADINFO};
    let hwnd = own_window(title);
    if hwnd.is_null() || unsafe { GetForegroundWindow() } != hwnd {
        return false;
    }
    unsafe {
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let thread = GetWindowThreadProcessId(hwnd, null_mut());
        // Fails open: without the answer, the foreground is what we know.
        GetGUIThreadInfo(thread, &mut info) == 0 || info.hwndFocus == hwnd
    }
}

/// True when another app's window is in front on the dashboard's own
/// monitor: the dashboard is shown but nobody can see it.
pub fn own_window_covered(title: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    let hwnd = own_window(title);
    unsafe {
        let front = GetForegroundWindow();
        if hwnd.is_null() || front.is_null() || front == hwnd || IsWindowVisible(hwnd) == 0 || is_shell(front) {
            return false;
        }
        MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST) == MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
    }
}

/// The dashboard is always on top so nothing draws over it, which also kept
/// it over an app the user switched to (Alt+Tab, the Windows key, a click on
/// another screen, a notification). So it is on top only while it is the
/// foreground window: when another window takes the foreground it drops
/// behind that one, and it is on top again when it gets the foreground back.
fn yield_to_foreground(title: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, HWND_NOTOPMOST, HWND_TOPMOST};
    let hwnd = own_window(title);
    unsafe {
        let front = GetForegroundWindow();
        if hwnd.is_null() || front.is_null() || IsWindowVisible(hwnd) == 0 {
            return;
        }
        if front == hwnd {
            set_topmost(hwnd, HWND_TOPMOST);
            return;
        }
        if !is_topmost(hwnd) {
            return;
        }
        // No longer topmost puts it at the head of the ordinary windows,
        // still over the app that just came forward: go behind that one.
        // Not behind the desktop (that is behind everything), nor "behind"
        // a topmost window (that would make this one topmost again).
        set_topmost(hwnd, HWND_NOTOPMOST);
        if !is_shell(front) && !is_topmost(front) {
            set_topmost(hwnd, front);
        }
    }
}

/// Runs `yield_to_foreground` for the window called `title` on every change
/// of the foreground window, from a thread of its own (the hook needs a
/// message loop).
pub fn spawn_foreground_watch(title: &'static str) {
    use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT};
    static WATCHED: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

    unsafe extern "system" fn changed(_hook: HWINEVENTHOOK, _event: u32, _hwnd: HWND, _object: i32, _child: i32, _thread: u32, _time: u32) {
        if let Some(title) = WATCHED.get() {
            yield_to_foreground(title);
        }
    }

    if WATCHED.set(title).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new().name("dwell-foreground".into()).spawn(|| unsafe {
        let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(changed), 0, 0, WINEVENT_OUTOFCONTEXT);
        if hook.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {}
    });
    // Without the thread the dashboard simply stays on top, as it used to.
    drop(spawned);
}

/// A top-level window of this process whose title (or class) is `name`.
fn find_own_window(name: &str, by_class: bool) -> HWND {
    struct Search {
        name: Vec<u16>,
        by_class: bool,
        found: HWND,
    }

    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        let search = &mut *(param as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != GetCurrentProcessId() {
            return 1;
        }
        let mut text = [0u16; 64];
        let len = if search.by_class {
            GetClassNameW(hwnd, text.as_mut_ptr(), text.len() as i32)
        } else {
            GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32)
        };
        if text[..len.max(0) as usize] == search.name[..] {
            search.found = hwnd;
            return 0;
        }
        1
    }

    let mut search = Search { name: name.encode_utf16().collect(), by_class, found: null_mut() };
    unsafe {
        EnumWindows(Some(visit), &mut search as *mut Search as LPARAM);
    }
    search.found
}

/// Largest window side, in physical pixels, that Dwell lets Windows give it.
/// Slint 1.19's software renderer keeps physical coordinates in `i16` and
/// panics (`euclid` `cast::<i16>().unwrap()` in `render_buffer_impl`) on the
/// first paint of a window over 32767 px; Windows allows 65535. Twice an 8K
/// screen is far beyond any real use and leaves margin for drawing past the
/// edges.
pub const MAX_WINDOW_SIDE: i32 = 16384;

/// Clamps a requested window size to what the renderer can draw.
pub fn clamp_window_size(width: i32, height: i32) -> (i32, i32) {
    (width.min(MAX_WINDOW_SIDE), height.min(MAX_WINDOW_SIDE))
}

/// Makes Windows refuse any size for this window that the renderer can't
/// draw, whoever asks (a drag, SetWindowPos from another program). It has
/// to be a window hook: the panic comes on the paint right after the
/// resize, before Dwell's own code runs. Safe to call again.
pub fn cap_own_window_size(title: &str) {
    use windows_sys::Win32::Foundation::{LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SWP_NOSIZE, WINDOWPOS, WM_WINDOWPOSCHANGING};

    unsafe extern "system" fn cap(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        if msg == WM_WINDOWPOSCHANGING && lparam != 0 {
            let pos = &mut *(lparam as *mut WINDOWPOS);
            if pos.flags & SWP_NOSIZE == 0 {
                (pos.cx, pos.cy) = clamp_window_size(pos.cx, pos.cy);
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    let hwnd = own_window(title);
    if !hwnd.is_null() {
        unsafe { SetWindowSubclass(hwnd, Some(cap), 0x4457, 0) };
    }
}

/// Use raw panel density here. The user's desktop scaling preference
/// affects widget sizing separately.
pub fn monitor_inches(title: &str) -> Option<f32> {
    let hwnd = own_window(title);
    if hwnd.is_null() {
        return None;
    }
    diagonal(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

#[cfg(feature = "microsoft-store")]
pub fn initial_monitor_inches() -> Option<f32> {
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut point = windows_sys::Win32::Foundation::POINT::default();
    unsafe {
        GetCursorPos(&mut point);
        diagonal(MonitorFromPoint(point, MONITOR_DEFAULTTOPRIMARY))
    }
}

fn diagonal(monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> Option<f32> {
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_RAW_DPI};
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (mut x, mut y) = (0, 0);
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0
            || GetDpiForMonitor(monitor, MDT_RAW_DPI, &mut x, &mut y) != 0 || x == 0 || y == 0 {
            return None;
        }
        let r = info.rcMonitor;
        Some(((r.right - r.left) as f32 / x as f32).hypot((r.bottom - r.top) as f32 / y as f32))
    }
}

/// Windows display scale (1.0 = 100%) of the monitor holding this process's
/// window titled `title`.
pub fn window_display_scale(title: &str) -> Option<f32> {
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let hwnd = own_window(title);
    if hwnd.is_null() {
        return None;
    }
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
        if monitor.is_null() || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0 || dpi_y == 0 {
            return None;
        }
        Some(dpi_y as f32 / 96.0)
    }
}

// Session-local names: each signed-in user gets their own daemon.
const INSTANCE_MUTEX: &str = "Local\\DwellRs.Instance";
const SHOW_EVENT: &str = "Local\\DwellRs.Show";
const CONFIG_EVENT: &str = "Local\\DwellRs.Config";
const QUIT_EVENT: &str = "Local\\DwellRs.Quit";
const UPDATE_EVENT: &str = "Local\\DwellRs.Update";

/// The name as this build uses it. An end-to-end test daemon gets names of
/// its own (`DWELL_TEST_INSTANCE`), so it can run beside the user's real one
/// instead of that one being stopped for the test.
fn instance_name(name: &str) -> Vec<u16> {
    #[cfg(feature = "test-hooks")]
    if let Some(suffix) = std::env::var("DWELL_TEST_INSTANCE").ok().filter(|suffix| !suffix.is_empty()) {
        return wide(&format!("{name}.{suffix}"));
    }
    wide(name)
}

/// Claims the single-instance mutex. False when another instance already
/// holds it. The handle is deliberately leaked: the OS releases it when the
/// process exits, however it exits.
pub fn claim_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = instance_name(INSTANCE_MUTEX);
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        // Without a mutex we can't tell; running is better than refusing to start.
        handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// True when a Dwell daemon (its supervisor) runs in this session.
pub fn daemon_running() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let name = instance_name(INSTANCE_MUTEX);
    unsafe {
        let handle = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        if handle.is_null() {
            return false;
        }
        CloseHandle(handle);
        true
    }
}

/// Auto-reset, so one signal acts once. Created or opened by whichever side
/// gets there first, which closes the race where a second launch signals
/// before the first has started listening.
fn named_event(name: &str) -> windows_sys::Win32::Foundation::HANDLE {
    use windows_sys::Win32::System::Threading::CreateEventW;
    let name = instance_name(name);
    unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) }
}

fn signal(name: &str) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::SetEvent;
    unsafe {
        let event = named_event(name);
        if !event.is_null() {
            SetEvent(event);
            CloseHandle(event);
        }
    }
}

/// Calls `on_signal` (on a worker thread) every time `name` is signalled.
fn spawn_listener(name: &str, thread: &str, on_signal: impl Fn() + Send + 'static) {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    let event = named_event(name);
    if event.is_null() {
        return;
    }
    // HANDLE is a raw pointer and not Send; the event lives for the process.
    let event = event as usize;
    let spawned = std::thread::Builder::new().name(thread.into()).spawn(move || loop {
        if unsafe { WaitForSingleObject(event as _, INFINITE) } != WAIT_OBJECT_0 {
            return;
        }
        on_signal();
    });
    drop(spawned);
}

pub fn control_ready() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    let name = instance_name(CONFIG_EVENT);
    unsafe {
        let event = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        if event.is_null() { return false; }
        CloseHandle(event);
        true
    }
}

pub fn spawn_control_listeners(config: impl Fn() + Send + 'static, quit: impl Fn() + Send + 'static) {
    spawn_listener(QUIT_EVENT, "dwell-quit", quit);
    spawn_listener(CONFIG_EVENT, "dwell-config", config);
}

pub fn request_quit() -> Result<(), String> {
    signal(QUIT_EVENT);
    Ok(())
}

pub fn signal_config() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    signal(CONFIG_EVENT);
}

/// `dwell update install` left a verified update for the running daemon.
pub fn signal_update() {
    signal(UPDATE_EVENT);
}

pub fn spawn_update_listener(on_signal: impl Fn() + Send + 'static) {
    spawn_listener(UPDATE_EVENT, "dwell-update", on_signal);
}

/// Calls `on_exit` (on a worker thread) when process `pid` ends.
pub fn spawn_process_watch(pid: u32, on_exit: impl FnOnce() + Send + 'static) {
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE};
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return;
    }
    let handle = handle as usize;
    let spawned = std::thread::Builder::new().name("dwell-supervisor-watch".into()).spawn(move || {
        unsafe { WaitForSingleObject(handle as _, INFINITE) };
        on_exit();
    });
    drop(spawned);
}

/// Calls `on_end` (on a thread of its own) when Windows ends the session:
/// logoff, shutdown or restart. Windows may end the process at any moment
/// after WM_ENDSESSION returns, so the handler then waits up to `grace` for
/// `on_end`'s work (saving, quitting) to end the process first.
pub fn spawn_session_end_watch(on_end: impl Fn() + Send + Sync + 'static, grace: std::time::Duration) {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, RegisterClassW, TranslateMessage, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED,
    };
    type Handler = (Box<dyn Fn() + Send + Sync>, std::time::Duration);
    static HANDLER: OnceLock<Handler> = OnceLock::new();
    if HANDLER.set((Box::new(on_end), grace)).is_err() {
        return;
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_QUERYENDSESSION => 1,
            // wparam 0: the session end was cancelled.
            WM_ENDSESSION if wparam != 0 => {
                if let Some((on_end, grace)) = HANDLER.get() {
                    on_end();
                    std::thread::sleep(*grace);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let spawned = std::thread::Builder::new().name("dwell-session-end".into()).spawn(|| unsafe {
        // A hidden top-level window: message-only windows aren't told
        // about the session ending.
        let class = wide("DwellSessionEnd");
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, null_mut(), null_mut(), instance, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    drop(spawned);
}

/// Whether the internet looks reachable, from Windows' own connectivity
/// hint (no request sent). Unknown counts as reachable.
pub fn network_reachable() -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::GetNetworkConnectivityHint;
    use windows_sys::Win32::Networking::WinSock::{
        NetworkConnectivityLevelHintConstrainedInternetAccess, NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintUnknown,
        NL_NETWORK_CONNECTIVITY_HINT,
    };
    let mut hint: NL_NETWORK_CONNECTIVITY_HINT = unsafe { std::mem::zeroed() };
    if unsafe { GetNetworkConnectivityHint(&mut hint) } != 0 {
        return true;
    }
    let level = hint.ConnectivityLevel;
    let online = level == NetworkConnectivityLevelHintInternetAccess
        || level == NetworkConnectivityLevelHintConstrainedInternetAccess
        || level == NetworkConnectivityLevelHintUnknown;
    online && !hint.OverDataLimit
}

/// A plain message box, on its own thread so the caller isn't held up.
/// Topmost: shown by a background process (the supervisor), it otherwise
/// opened behind the active window, where it was easy to miss for good.
pub fn message_box(title: &str, text: &str, wait: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST};
    let (title, text) = (wide(title), wide(text));
    let show = move || unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND);
    };
    if wait {
        show();
    } else {
        std::thread::spawn(show);
    }
}

/// A message box that waits for OK: for a launch that has no window of its
/// own to say something in.
pub fn plain_box(title: &str, text: &str, problem: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_SETFOREGROUND};
    let (title, text) = (wide(title), wide(text));
    let icon = if problem { MB_ICONWARNING } else { MB_ICONINFORMATION };
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | icon | MB_SETFOREGROUND) };
}

/// The exe files of the other running programs named dwell*.exe (a
/// download keeps its release name, the installed copy is dwell.exe).
pub fn running_dwell_exes() -> Vec<std::path::PathBuf> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    let ours = std::env::current_exe().ok();
    let same = |a: &std::path::Path, b: &std::path::Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if name.starts_with("dwell") && name.ends_with(".exe") {
                let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                if !process.is_null() {
                    let mut buffer = [0u16; 1024];
                    let mut size = buffer.len() as u32;
                    if QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) != 0 {
                        let path = std::path::PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize]));
                        if ours.as_deref().is_none_or(|ours| !same(ours, &path)) && !found.iter().any(|have| same(have, &path)) {
                            found.push(path);
                        }
                    }
                    CloseHandle(process);
                }
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    found
}

/// Asks the running instance to show its dashboard.
pub fn signal_show() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    // This launch was started by the user and so may hand the foreground
    // on; without it the dashboard opens behind the active window, unfocused.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    signal(SHOW_EVENT);
}

/// Calls `on_show` (on a worker thread) each time another launch asks this
/// instance to show itself.
pub fn spawn_show_listener(on_show: impl Fn() + Send + 'static) {
    spawn_listener(SHOW_EVENT, "dwell-instance", on_show);
}

/// Opens a file in the user's editor for its type, or Notepad when `.json`
/// has no association (the default on a fresh Windows install).
pub fn open_in_editor(path: &std::path::Path) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file = wide(&path.display().to_string());
    let quoted = wide(&format!("\"{}\"", path.display()));
    let (open, notepad) = (wide("open"), wide("notepad.exe"));
    unsafe {
        let result = ShellExecuteW(null_mut(), open.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
        // Values up to 32 are errors, e.g. SE_ERR_NOASSOC.
        if result as usize <= 32 {
            ShellExecuteW(null_mut(), open.as_ptr(), notepad.as_ptr(), quoted.as_ptr(), std::ptr::null(), SW_SHOWNORMAL);
        }
    }
}

/// Shows a folder in Explorer.
pub fn open_folder(path: &std::path::Path) {
    shell_open(&path.display().to_string());
}

/// Opens a web link in the default browser. Callers check it is http(s):
/// ShellExecute would run anything else it is given.
pub fn open_url(url: &str) {
    shell_open(url);
}

fn shell_open(target: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (open, target) = (wide("open"), wide(target));
    unsafe {
        ShellExecuteW(null_mut(), open.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// True while this session is locked or disconnected (another user switched
/// in, a remote session dropped). Fails open: an API error reads as unlocked,
/// so a broken query never pauses anything.
pub fn session_locked() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSDisconnected, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    };
    unsafe {
        let mut buffer = null_mut();
        let mut bytes = 0u32;
        if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buffer, &mut bytes) == 0
            || buffer.is_null()
        {
            return false;
        }
        let info = &*(buffer as *const WTSINFOEXW);
        let locked = bytes as usize >= std::mem::size_of::<WTSINFOEXW>()
            && info.Level == 1
            && (info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
                || info.Data.WTSInfoExLevel1.SessionState == WTSDisconnected);
        WTSFreeMemory(buffer.cast());
        locked
    }
}

/// Two monotonic readings: time since boot including sleep and hibernation,
/// and the same without them. Their difference over an interval is how long
/// the machine slept; neither moves when the wall clock is changed.
pub fn monotonic() -> (std::time::Duration, std::time::Duration) {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
    let with_sleep = std::time::Duration::from_millis(unsafe { GetTickCount64() });
    let mut units = 0u64;
    // 100 ns units.
    let awake = if unsafe { QueryUnbiasedInterruptTime(&mut units) } != 0 {
        std::time::Duration::from_nanos(units.saturating_mul(100))
    } else {
        with_sleep
    };
    (with_sleep, awake)
}

/// What Windows says about interrupting the user right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interruptible {
    Yes,
    /// A fullscreen app or game: the same case the fullscreen setting covers.
    FullScreen,
    /// Presentation mode, quiet hours after setup, or nobody at the screen.
    No,
}

pub fn interruptible() -> Interruptible {
    use windows_sys::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME,
        QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    let mut state = 0;
    if unsafe { SHQueryUserNotificationState(&mut state) } != 0 {
        return Interruptible::Yes;
    }
    match state {
        QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN => Interruptible::FullScreen,
        QUNS_NOT_PRESENT | QUNS_PRESENTATION_MODE | QUNS_QUIET_TIME => Interruptible::No,
        _ => Interruptible::Yes,
    }
}

/// Plays a WAV image without waiting for it. The bytes must outlive the
/// sound, hence `'static`. Silent on any failure (no audio device).
pub fn play_wav(wav: &'static [u8]) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    unsafe {
        PlaySoundW(wav.as_ptr().cast(), null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Shows a Windows notification from the tray icon. Returns false when there
/// is no tray icon to show it from.
///
/// Slint owns the icon and its window; this finds that window by its class
/// (`SlintSystemTrayWindow`, icon id 1 in Slint 1.19) and adds only the
/// notification text, which leaves the icon, tooltip and menu untouched.
pub fn tray_notification(title: &str, body: &str, silent: bool) -> bool {
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_INFO, NIIF_INFO, NIIF_NOSOUND, NIIF_RESPECT_QUIET_TIME, NIM_MODIFY, NOTIFYICONDATAW,
    };
    let hwnd = find_own_window("SlintSystemTrayWindow", true);
    if hwnd.is_null() {
        return false;
    }
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME | if silent { NIIF_NOSOUND } else { 0 };
    copy_wide(&mut data.szInfoTitle, title);
    copy_wide(&mut data.szInfo, body);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
}

/// Copies `text` into a fixed UTF-16 buffer, cut short and NUL-terminated.
fn copy_wide(target: &mut [u16], text: &str) {
    let units: Vec<u16> = text.encode_utf16().take(target.len() - 1).collect();
    target[..units.len()].copy_from_slice(&units);
    target[units.len()] = 0;
}

/// The About box doubles as "where is everything": the way in and the
/// settings file, for someone who has lost track of both.
pub fn show_about(settings_path: &std::path::Path, hotkey: &str) {
    let way_in = if hotkey.is_empty() { "click the tray icon".into() } else { format!("{hotkey}, or click the tray icon") };
    let text = wide(&format!(
        "Dwell — a calm dashboard for the screensaver hour.\n\nVersion: {}\nLicense: MIT\n\nOpen the dashboard: {way_in}.\nKeys on the dashboard: F1.\nSettings: {}",
        crate::update::version::current(),
        settings_path.display()
    ));
    let title = wide("About Dwell");
    // Off the UI thread: a modal box there would stall the tray, hotkey and
    // idle watch until it is dismissed.
    std::thread::spawn(move || unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_sizes_stay_inside_the_renderers_i16_range() {
        assert_eq!(clamp_window_size(1400, 1000), (1400, 1000));
        assert_eq!(clamp_window_size(7680, 4320), (7680, 4320));
        // The sizes that crashed: past i16::MAX, and Windows' own 65535 cap.
        assert_eq!(clamp_window_size(1400, 33_000), (1400, MAX_WINDOW_SIDE));
        assert_eq!(clamp_window_size(1_000_000, 65_535), (MAX_WINDOW_SIDE, MAX_WINDOW_SIDE));
        assert!(MAX_WINDOW_SIDE < i16::MAX as i32);
    }

    #[test]
    fn the_session_end_watch_acts_only_when_the_session_really_ends() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_ENDSESSION, WM_QUERYENDSESSION};
        static CALLS: AtomicU32 = AtomicU32::new(0);
        spawn_session_end_watch(|| { CALLS.fetch_add(1, Ordering::SeqCst); }, std::time::Duration::ZERO);

        unsafe extern "system" fn find(hwnd: HWND, found: LPARAM) -> BOOL {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let mut class = [0u16; 32];
            let len = GetClassNameW(hwnd, class.as_mut_ptr(), 32) as usize;
            if pid == GetCurrentProcessId() && String::from_utf16_lossy(&class[..len]) == "DwellSessionEnd" {
                *(found as *mut HWND) = hwnd;
                return 0;
            }
            1
        }
        let mut hwnd: HWND = null_mut();
        for _ in 0..100 {
            unsafe { EnumWindows(Some(find), &mut hwnd as *mut HWND as LPARAM) };
            if !hwnd.is_null() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!hwnd.is_null(), "no session-end window");
        unsafe {
            assert_eq!(SendMessageW(hwnd, WM_QUERYENDSESSION, 0, 0), 1, "must never veto a logoff");
            // A cancelled logoff changes nothing.
            SendMessageW(hwnd, WM_ENDSESSION, 0, 0);
            assert_eq!(CALLS.load(Ordering::SeqCst), 0);
            SendMessageW(hwnd, WM_ENDSESSION, 1, 0);
        }
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }
}
