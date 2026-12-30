//! What only an X11 session can answer: which window is in front and
//! whether it is fullscreen, the time since the last input, and a key that
//! works from any app. Under Wayland none of these exist for an ordinary
//! program; XWayland would answer, but only about X11 apps, which is worse
//! than no answer.

use std::sync::{Mutex, OnceLock};
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, GrabMode, ModMask, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

struct Display {
    connection: RustConnection,
    root: Window,
    active_window: u32,
    wm_state: u32,
    fullscreen: u32,
}

fn atom(connection: &RustConnection, name: &str) -> Option<u32> {
    Some(connection.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom)
}

fn open() -> Option<Display> {
    let (connection, screen) = x11rb::connect(None).ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    Some(Display {
        active_window: atom(&connection, "_NET_ACTIVE_WINDOW")?,
        wm_state: atom(&connection, "_NET_WM_STATE")?,
        fullscreen: atom(&connection, "_NET_WM_STATE_FULLSCREEN")?,
        connection,
        root,
    })
}

/// One connection for the polled questions. A lost X server ends the
/// session, and Dwell with it, so there is no reconnecting.
fn display() -> Option<std::sync::MutexGuard<'static, Option<Display>>> {
    static DISPLAY: OnceLock<Mutex<Option<Display>>> = OnceLock::new();
    let guard = DISPLAY.get_or_init(|| Mutex::new(open())).lock().ok()?;
    guard.is_some().then_some(guard)
}

/// Milliseconds since the last input, from the XScreenSaver extension.
pub fn idle_millis() -> Option<u64> {
    let guard = display()?;
    let display = guard.as_ref()?;
    let info = display.connection.screensaver_query_info(display.root).ok()?.reply().ok()?;
    Some(u64::from(info.ms_since_user_input))
}

/// True when the active window asked the window manager for fullscreen.
pub fn active_window_is_fullscreen() -> bool {
    let answer = || {
        let guard = display()?;
        let display = guard.as_ref()?;
        let connection = &display.connection;
        let active = connection.get_property(false, display.root, display.active_window, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?;
        let window = active.value32()?.next().filter(|window| *window != 0)?;
        let state = connection.get_property(false, window, display.wm_state, AtomEnum::ATOM, 0, 64).ok()?.reply().ok()?;
        let found = state.value32()?.any(|atom| atom == display.fullscreen);
        Some(found)
    };
    answer().unwrap_or(false)
}

pub fn hotkey_loop(shortcut: crate::hotkey::Chord, worker: crate::hotkey::Worker) {
    use std::os::fd::{AsFd, AsRawFd};
    let symbol = match shortcut.key.as_str() {
        "Space" => 0x20,
        key if key.len() == 1 => u32::from(key.as_bytes()[0].to_ascii_lowercase()),
        key => 0xffbd + key[1..].parse::<u32>().unwrap(), // XK_F1 through XK_F12
    };
    let grab = || {
        let (connection, screen) = x11rb::connect(None).ok()?;
        let setup = connection.setup();
        let root = setup.roots.get(screen)?.root;
        let first = setup.min_keycode;
        let mapping = connection.get_keyboard_mapping(first, setup.max_keycode - first + 1).ok()?.reply().ok()?;
        let per_key = usize::from(mapping.keysyms_per_keycode).max(1);
        let index = mapping.keysyms.chunks(per_key).position(|symbols| symbols.first() == Some(&symbol))?;
        let key = first + u8::try_from(index).ok()?;
        let mut chord = ModMask::from(0u16);
        if shortcut.ctrl { chord |= ModMask::CONTROL; }
        if shortcut.alt { chord |= ModMask::M1; }
        if shortcut.shift { chord |= ModMask::SHIFT; }
        // Caps Lock and Num Lock count as held modifiers: without these the
        // chord would do nothing whenever either light is on.
        for locks in [ModMask::from(0u16), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2] {
            // BadAccess here: another program already grabbed the chord.
            connection.grab_key(false, root, chord | locks, key, GrabMode::ASYNC, GrabMode::ASYNC).ok()?.check().ok()?;
        }
        Some(connection)
    };
    let connection = grab();
    let Some(connection) = connection else {
        return;
    };
    // Interrupt the blocking read on this private connection when settings change.
    let Ok(socket) = connection.stream().as_fd().try_clone_to_owned() else { return };
    worker.on_stop(move || unsafe { libc::shutdown(socket.as_raw_fd(), libc::SHUT_RDWR); });
    worker.report(shortcut.label());
    while let Ok(event) = connection.wait_for_event() {
        if matches!(event, Event::KeyPress(_)) {
            worker.press();
        }
    }
}
