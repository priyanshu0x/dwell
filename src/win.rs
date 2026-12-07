//! Win32 plumbing for the daemon: idle time, fullscreen detection, the global
//! hotkey, start-at-login and window activation.

use std::ptr::null_mut;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, RegisterHotKey, UnregisterHotKey, LASTINPUTINFO, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, MessageBoxW, SetForegroundWindow, MB_ICONINFORMATION, MB_OK, MSG,
    WM_HOTKEY,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
// Distinct from the Kotlin build's "ScreenSaverApp" value so the two
// registrations never overwrite each other.
const RUN_VALUE: &str = "DwellRs";
const HOTKEY_ID: i32 = 0x4457;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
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

/// Registers Ctrl+Alt+Space on a dedicated message-loop thread. `on_press`
/// runs on that thread, so it must hop to the UI thread itself.
pub fn spawn_show_hotkey(on_press: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new().name("dwell-hotkey".into()).spawn(move || unsafe {
        // Fails when another instance (or the Kotlin daemon) already owns
        // the chord; the tray stays as the way in.
        if RegisterHotKey(null_mut(), HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, u32::from(VK_SPACE)) == 0 {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
                on_press();
            }
        }
        UnregisterHotKey(null_mut(), HOTKEY_ID);
    });
    // Without the thread there is simply no hotkey; the tray still works.
    drop(spawned);
}

pub fn start_at_login_enabled() -> bool {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut())
    };
    status == 0
}

pub fn set_start_at_login(enabled: bool) -> bool {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    if !enabled {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        return !start_at_login_enabled();
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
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

/// Brings this process's visible window titled `title` to the foreground so
/// it receives keys. Windows may refuse when the user is active elsewhere;
/// the dashboard is still on top, it just won't have focus.
/// Physical bounds `(x, y, width, height)` of the monitor under the pointer,
/// which is where the user is looking when the dashboard is summoned.
pub fn pointer_monitor_bounds() -> Option<(i32, i32, u32, u32)> {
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

pub fn focus_own_window(title: &str) {
    let hwnd = own_window(title);
    if !hwnd.is_null() {
        unsafe { SetForegroundWindow(hwnd) };
    }
}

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
    struct Search {
        title: Vec<u16>,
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
        let len = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
        if text[..len] == search.title[..] {
            search.found = hwnd;
            return 0;
        }
        1
    }

    let mut search = Search { title: title.encode_utf16().collect(), found: null_mut() };
    unsafe {
        EnumWindows(Some(visit), &mut search as *mut Search as LPARAM);
    }
    search.found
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

/// Claims the single-instance mutex. False when another instance already
/// holds it. The handle is deliberately leaked: the OS releases it when the
/// process exits, however it exits.
pub fn claim_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = wide(INSTANCE_MUTEX);
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        // Without a mutex we can't tell; running is better than refusing to start.
        handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Auto-reset, so one signal shows the dashboard once. Created or opened by
/// whichever side gets there first, which closes the race where a second
/// launch signals before the first has started listening.
fn show_event() -> windows_sys::Win32::Foundation::HANDLE {
    use windows_sys::Win32::System::Threading::CreateEventW;
    let name = wide(SHOW_EVENT);
    unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) }
}

/// Asks the running instance to show its dashboard.
pub fn signal_show() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::SetEvent;
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    unsafe {
        // This launch was started by the user and so may hand the
        // foreground on; without it the dashboard opens behind the
        // active window, unfocused.
        AllowSetForegroundWindow(ASFW_ANY);
        let event = show_event();
        if !event.is_null() {
            SetEvent(event);
            CloseHandle(event);
        }
    }
}

/// Calls `on_show` (on a worker thread) each time another launch asks this
/// instance to show itself.
pub fn spawn_show_listener(on_show: impl Fn() + Send + 'static) {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    let event = show_event();
    if event.is_null() {
        return;
    }
    // HANDLE is a raw pointer and not Send; the event lives for the process.
    let event = event as usize;
    let spawned = std::thread::Builder::new().name("dwell-instance".into()).spawn(move || loop {
        if unsafe { WaitForSingleObject(event as _, INFINITE) } != WAIT_OBJECT_0 {
            return;
        }
        on_show();
    });
    drop(spawned);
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

pub fn show_about() {
    let text = wide(&format!(
        "Dwell — a calm dashboard for the screensaver hour.\n\nVersion: {} (Rust port)\nLicense: MIT",
        env!("CARGO_PKG_VERSION")
    ));
    let title = wide("About Dwell");
    // Off the UI thread: a modal box there would stall the tray, hotkey and
    // idle watch until it is dismissed.
    std::thread::spawn(move || unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION);
    });
}
