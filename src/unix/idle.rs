//! Time since the last keyboard or mouse input. Linux has no one call for
//! it, so the first of these that answers is used for the whole run:
//!
//! 1. Wayland's ext-idle-notify-v1 (KDE, Sway, Hyprland, COSMIC, newer
//!    GNOME). It also honours idle inhibitors, so a playing video holds the
//!    dashboard back with no help from Dwell.
//! 2. GNOME's own `org.gnome.Mutter.IdleMonitor`.
//! 3. The XScreenSaver extension, in an X11 session only: XWayland's copy
//!    counts input to X11 apps alone, so it would call a person typing in
//!    a Wayland app idle.
//!
//! With none of them Dwell never opens by itself; `source()` says so.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Wayland,
    Mutter,
    X11,
    None,
}

/// `boot_millis` at which the current idle stretch began; 0 while there
/// is none (the Wayland source knows that outright).
static IDLE_SINCE: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    super::boot_millis()
}

fn record(idle_ms: u64) {
    // Never 0, which reads as "not idle".
    IDLE_SINCE.store(now().saturating_sub(idle_ms).max(1), Ordering::Relaxed);
}

pub fn source() -> Source {
    static SOURCE: OnceLock<Source> = OnceLock::new();
    *SOURCE.get_or_init(start)
}

pub fn idle_millis() -> u64 {
    match source() {
        Source::None => 0,
        _ => match IDLE_SINCE.load(Ordering::Relaxed) {
            0 => 0,
            since => now().saturating_sub(since),
        },
    }
}

fn start() -> Source {
    record(0);
    if super::wayland_session() && wayland::start() {
        return Source::Wayland;
    }
    if mutter().is_some() {
        poll(mutter);
        return Source::Mutter;
    }
    if !super::wayland_session() && super::x11::idle_millis().is_some() {
        poll(super::x11::idle_millis);
        return Source::X11;
    }
    Source::None
}

/// Asked off the UI thread: a slow answer must not stall the dashboard.
fn poll(read: fn() -> Option<u64>) {
    let spawned = std::thread::Builder::new().name("dwell-idle".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        // No answer reads as "active": never open on a guess.
        record(read().unwrap_or(0));
    });
    drop(spawned);
}

fn mutter() -> Option<u64> {
    let bus = super::dbus::session()?;
    let reply = bus
        .call_method(Some("org.gnome.Mutter.IdleMonitor"), "/org/gnome/Mutter/IdleMonitor/Core", Some("org.gnome.Mutter.IdleMonitor"), "GetIdletime", &())
        .ok()?;
    let body = reply.body();
    body.deserialize::<u64>().ok()
}

// GNOME can report physical idle despite a browser holding a video wake
// lock. The aggregate IsInhibited(8) also includes unrelated, long-lived
// Mutter locks, so check the individual requests. No media titles, tabs or
// artwork need to be read while the dashboard is hidden.
pub fn display_requested() -> bool {
    use zbus::zvariant::OwnedObjectPath;
    const SESSION: &str = "org.gnome.SessionManager";
    const OBJECT: &str = "/org/gnome/SessionManager";
    const INHIBITOR: &str = "org.gnome.SessionManager.Inhibitor";
    let Some(bus) = super::dbus::session() else { return false };
    let Ok(list) = bus.call_method(Some(SESSION), OBJECT, Some(SESSION), "GetInhibitors", &()) else { return false };
    let Ok(paths) = list.body().deserialize::<Vec<OwnedObjectPath>>() else { return false };
    paths.iter().any(|path| {
        let query = |method: &str| bus.call_method(Some(SESSION), path.as_str(), Some(INHIBITOR), method, &()).ok();
        let flags = query("GetFlags").and_then(|msg| msg.body().deserialize::<u32>().ok()).unwrap_or_default();
        is_video_lock(flags, || query("GetReason").and_then(|msg| msg.body().deserialize::<String>().ok()))
    })
}

fn is_video_lock(flags: u32, reason: impl FnOnce() -> Option<String>) -> bool {
    const IDLE: u32 = 8;
    flags & IDLE != 0 && reason().is_some_and(|why| why.to_ascii_lowercase().contains("video"))
}

#[cfg(test)]
mod tests {
    use super::is_video_lock;

    #[test]
    fn windowed_video_keeps_the_display_but_audio_and_unrelated_locks_do_not() {
        assert!(is_video_lock(8, || Some("Video Wake Lock".into())));
        assert!(is_video_lock(12, || Some("video-playing".into())));
        assert!(!is_video_lock(4, || panic!("audio-only inhibitors need no further query")));
        assert!(!is_video_lock(8, || Some("idle-inhibit".into())));
        assert!(!is_video_lock(8, || None)); // released while querying
    }
}

mod wayland {
    use super::{now, IDLE_SINCE};
    use std::sync::atomic::Ordering;
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_registry, wl_seat};
    use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
    use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{Event, ExtIdleNotificationV1};
    use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

    /// The compositor only says "idle for this long" and "back". A short
    /// notice period turns that into a running count, a second late.
    const NOTICE_MS: u32 = 1000;

    struct Listener;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Listener {
        fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    delegate_noop!(Listener: ignore wl_seat::WlSeat);
    delegate_noop!(Listener: ExtIdleNotifierV1);

    impl Dispatch<ExtIdleNotificationV1, ()> for Listener {
        fn event(_: &mut Self, _: &ExtIdleNotificationV1, event: Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match event {
                Event::Idled => IDLE_SINCE.store(now().saturating_sub(u64::from(NOTICE_MS)), Ordering::Relaxed),
                Event::Resumed => IDLE_SINCE.store(0, Ordering::Relaxed),
                _ => {}
            }
        }
    }

    /// A connection of its own, beside the window's: winit keeps its to
    /// itself. False when the compositor lacks the protocol.
    pub fn start() -> bool {
        let listen = || {
            let connection = Connection::connect_to_env().ok()?;
            let (globals, mut queue) = registry_queue_init::<Listener>(&connection).ok()?;
            let handle = queue.handle();
            let notifier: ExtIdleNotifierV1 = globals.bind(&handle, 1..=1, ()).ok()?;
            let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).ok()?;
            let notification = notifier.get_idle_notification(NOTICE_MS, &seat, &handle, ());
            queue.roundtrip(&mut Listener).ok()?;
            std::thread::Builder::new()
                .name("dwell-idle".into())
                .spawn(move || {
                    let _keep = (notification, notifier, seat);
                    while queue.blocking_dispatch(&mut Listener).is_ok() {}
                    // The compositor went away, and the session with it.
                })
                .ok()
        };
        // Starts as "active": the compositor sends nothing until the first
        // notice period has passed without input.
        IDLE_SINCE.store(0, Ordering::Relaxed);
        listen().is_some()
    }
}
