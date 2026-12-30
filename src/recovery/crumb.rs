//! Breadcrumbs: what the daemon is doing that could crash it, kept in a page
//! of memory shared with the supervisor. Writing one is a few stores (no
//! disk, no lock), cheap enough for every widget call; the page outlives a
//! crash because the supervisor holds it open, and is read after the
//! daemon is gone.
//!
//! Without a supervisor (`--dev`, screensaver sessions, the CLI) there is no
//! page and every call does nothing.

use std::sync::atomic::{AtomicPtr, Ordering};

const MAGIC: u32 = 0x4457_4331;
const ID_LEN: usize = 48;
const CUSTOM_SLOTS: usize = 8;
const PANIC_LEN: usize = 1024;
pub const PAGE_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Custom = 1,
    BuiltIn = 2,
    /// Host work that is no widget's (opening the dashboard).
    Host = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Compile = 1,
    Data = 2,
    Update = 3,
    Render = 4,
    Background = 5,
    Pump = 6,
    Show = 7,
    Action = 8,
    /// On a worker thread: one of its scripts.
    Script = 9,
}

impl Phase {
    fn from(value: u32) -> Option<Phase> {
        Some(match value {
            1 => Phase::Compile,
            2 => Phase::Data,
            3 => Phase::Update,
            4 => Phase::Render,
            5 => Phase::Background,
            6 => Phase::Pump,
            7 => Phase::Show,
            8 => Phase::Action,
            9 => Phase::Script,
            _ => return None,
        })
    }

    pub fn describe(self) -> &'static str {
        match self {
            Phase::Compile => "loading its UI",
            Phase::Data => "applying new data",
            Phase::Update => "updating",
            Phase::Render => "drawing",
            Phase::Background => "running in the background",
            Phase::Pump => "updating",
            Phase::Show => "opening the dashboard",
            Phase::Action => "handling a click",
            Phase::Script => "running its script",
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Slot {
    len: u32,
    id: [u8; ID_LEN],
    on_screen: u32,
    /// GetTickCount64 when its tiles or data last changed; 0 never.
    changed_at: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Page {
    magic: u32,
    quitting: u32,
    ready: u32,
    healthy: u32,
    visible: u32,
    crumb_kind: u32,
    crumb_phase: u32,
    crumb_len: u32,
    crumb_id: [u8; ID_LEN],
    slots: [Slot; CUSTOM_SLOTS],
    panic_len: u32,
    panic: [u8; PANIC_LEN],
    version_len: u32,
    version: [u8; ID_LEN],
    /// GetTickCount64 of the daemon's last beat (once a second).
    beat: u64,
    /// An unhandled exception's code, set by the fault filter.
    fault: u32,
}

const _: () = assert!(std::mem::size_of::<Page>() <= PAGE_SIZE);

static PAGE: AtomicPtr<Page> = AtomicPtr::new(std::ptr::null_mut());

/// One page of memory shared by a supervisor and its daemon, found by the
/// supervisor's process id. `create` is the supervisor's side.
#[cfg(windows)]
mod shared {
    use super::PAGE_SIZE;
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, OpenFileMappingW, FILE_MAP_WRITE, PAGE_READWRITE};

    fn name(supervisor_pid: u32) -> Vec<u16> {
        format!("Local\\DwellRs.Crumbs.{supervisor_pid}").encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn map(supervisor_pid: u32, create: bool) -> Option<*mut u8> {
        let name = name(supervisor_pid);
        unsafe {
            let mapping = if create {
                CreateFileMappingW(windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, PAGE_SIZE as u32, name.as_ptr())
            } else {
                OpenFileMappingW(FILE_MAP_WRITE, 0, name.as_ptr())
            };
            if mapping.is_null() {
                return None;
            }
            // The mapping and view live as long as the process.
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, PAGE_SIZE);
            (!view.Value.is_null()).then_some(view.Value as *mut u8)
        }
    }

    pub fn forget(_supervisor_pid: u32) {}
}

/// The same on Unix: a file of one page in the runtime directory (memory
/// on every desktop, private to the user), mapped shared by both.
#[cfg(unix)]
mod shared {
    use super::PAGE_SIZE;
    use std::os::unix::io::AsRawFd;

    fn path(supervisor_pid: u32) -> std::path::PathBuf {
        crate::win::runtime_dir().join(format!("crumbs.{supervisor_pid}"))
    }

    pub fn map(supervisor_pid: u32, create: bool) -> Option<*mut u8> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = path(supervisor_pid);
        let file = if create {
            let _ = std::fs::remove_file(&path);
            let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path).ok()?;
            file.set_len(PAGE_SIZE as u64).ok()?;
            file
        } else {
            std::fs::OpenOptions::new().read(true).write(true).open(&path).ok()?
        };
        if file.metadata().ok()?.len() < PAGE_SIZE as u64 {
            return None;
        }
        // The mapping outlives the descriptor and lives as long as the process.
        let view = unsafe { libc::mmap(std::ptr::null_mut(), PAGE_SIZE, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        (view != libc::MAP_FAILED).then_some(view as *mut u8)
    }

    pub fn forget(supervisor_pid: u32) {
        let _ = std::fs::remove_file(path(supervisor_pid));
    }
}

/// Child side: maps the supervisor's page. Returns false when there is none.
pub fn attach(supervisor_pid: u32) -> bool {
    let Some(view) = shared::map(supervisor_pid, false) else {
        return false;
    };
    let page = view as *mut Page;
    if unsafe { std::ptr::read_volatile(&(*page).magic) } != MAGIC {
        return false;
    }
    PAGE.store(page, Ordering::Release);
    UI_THREAD.store(crate::win::thread_id(), Ordering::Release);
    true
}

fn with(write: impl FnOnce(&mut Page)) {
    let page = PAGE.load(Ordering::Acquire);
    if !page.is_null() {
        // Only the UI thread writes, except the panic hook, which runs as
        // the process dies; a torn crumb is still a usable hint.
        unsafe { write(&mut *page) }
    }
}

fn copy_id(target: &mut [u8; ID_LEN], text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut len = bytes.len().min(ID_LEN);
    while len > 0 && !text.is_char_boundary(len) {
        len -= 1;
    }
    target[..len].copy_from_slice(&bytes[..len]);
    len as u32
}

/// Restores the previous crumb when dropped. A crash (panic = abort) never
/// drops it, which is the point: the crumb stays for the supervisor.
pub struct Guard {
    before: Option<(u32, u32, u32, [u8; ID_LEN])>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some((kind, phase, len, id)) = self.before {
            with(|page| {
                page.crumb_kind = kind;
                page.crumb_phase = phase;
                page.crumb_len = len;
                page.crumb_id = id;
            });
        }
    }
}

/// Marks risky work under way until the guard is dropped.
pub fn enter(kind: Kind, id: &str, phase: Phase) -> Guard {
    #[cfg(feature = "test-hooks")]
    super::testhooks::maybe_crash(kind, id, phase);
    enter_without_hook(kind, id, phase)
}

pub(super) fn enter_without_hook(kind: Kind, id: &str, phase: Phase) -> Guard {
    let mut before = None;
    with(|page| {
        before = Some((page.crumb_kind, page.crumb_phase, page.crumb_len, page.crumb_id));
        page.crumb_kind = kind as u32;
        page.crumb_phase = phase as u32;
        page.crumb_len = copy_id(&mut page.crumb_id, id);
    });
    Guard { before }
}

type Raw = (u32, u32, u32, [u8; ID_LEN]);
const NO_CRUMB: Raw = (0, 0, 0, [0; ID_LEN]);

/// The thread that attached the page: the UI thread, whose crumb the page holds.
static UI_THREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

thread_local! {
    /// What a worker thread is doing. It reaches the page only if that
    /// thread is the one that crashes; until then the page is the UI thread's.
    static WORKER: std::cell::Cell<Raw> = const { std::cell::Cell::new(NO_CRUMB) };
}

/// Clears the worker thread's crumb when dropped.
pub struct WorkerGuard(());

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let _ = WORKER.try_with(|crumb| crumb.set(NO_CRUMB));
    }
}

/// Marks risky work on a worker thread until the guard is dropped.
pub fn enter_on_worker(kind: Kind, id: &str, phase: Phase) -> WorkerGuard {
    let mut raw = NO_CRUMB;
    raw.0 = kind as u32;
    raw.1 = phase as u32;
    raw.2 = copy_id(&mut raw.3, id);
    inherit(Inherited(raw))
}

/// A worker's crumb, to hand to a thread it starts for the same work.
#[derive(Clone, Copy)]
pub struct Inherited(Raw);

pub fn on_this_worker() -> Inherited {
    Inherited(WORKER.try_with(std::cell::Cell::get).unwrap_or(NO_CRUMB))
}

pub fn inherit(crumb: Inherited) -> WorkerGuard {
    let _ = WORKER.try_with(|own| own.set(crumb.0));
    WorkerGuard(())
}

/// From the panic hook and the fault filter, on the thread that is dying.
/// A worker's crash is not the UI thread's doing: the page then names the
/// worker's work, or nothing, rather than what the UI thread happened to
/// be at.
pub fn blame_this_thread() {
    let ui = UI_THREAD.load(Ordering::Acquire);
    if ui == 0 || ui == crate::win::thread_id() {
        return;
    }
    let (kind, phase, len, id) = WORKER.try_with(std::cell::Cell::get).unwrap_or(NO_CRUMB);
    with(|page| {
        page.crumb_kind = kind;
        page.crumb_phase = phase;
        page.crumb_len = len;
        page.crumb_id = id;
    });
}

/// The custom widgets with tiles in the layout drawn now (empty when the
/// dashboard is hidden). A crash while painting has no crumb of its own;
/// these are then the suspects.
pub fn custom_on_screen(ids: &[String]) {
    with(|page| {
        for slot in page.slots.iter_mut() {
            slot.on_screen = 0;
        }
        for id in ids.iter().take(CUSTOM_SLOTS) {
            let index = slot_for(page, id);
            page.slots[index].on_screen = 1;
        }
    });
}

/// A custom widget's tiles or data just changed: the next paints draw
/// something new of it.
pub fn custom_changed(id: &str) {
    let now = tick();
    with(|page| {
        let index = slot_for(page, id);
        page.slots[index].changed_at = now;
    });
}

fn slot_for(page: &mut Page, id: &str) -> usize {
    let mut probe = [0u8; ID_LEN];
    let len = copy_id(&mut probe, id);
    if let Some(index) = page.slots.iter().position(|slot| slot.len == len && slot.id == probe) {
        return index;
    }
    // A free slot, else the one off screen and changed longest ago.
    let index = page.slots.iter().position(|slot| slot.len == 0).unwrap_or_else(|| {
        (0..CUSTOM_SLOTS).min_by_key(|&index| (page.slots[index].on_screen, page.slots[index].changed_at)).unwrap_or(0)
    });
    page.slots[index] = Slot { len, id: probe, on_screen: 0, changed_at: 0 };
    index
}

pub fn set_visible(visible: bool) {
    with(|page| page.visible = visible as u32);
}

/// The user chose Quit: whatever the exit code, don't restart.
pub fn quitting() {
    with(|page| page.quitting = 1);
}

pub fn ready() {
    with(|page| page.ready = 1);
}

pub fn healthy() {
    with(|page| page.healthy = 1);
}

/// Once a second from the daemon's tick: it is alive and its loop runs.
pub fn beat() {
    let now = tick();
    with(|page| page.beat = now);
}

/// From the unhandled-exception filter.
pub fn record_fault(code: u32) {
    with(|page| page.fault = code);
}

/// The daemon's version: after an update it is newer than its supervisor.
pub fn set_version(version: &str) {
    with(|page| page.version_len = copy_id(&mut page.version, version));
}

pub fn supervised() -> bool {
    !PAGE.load(Ordering::Acquire).is_null()
}

/// Panic hook: message and location, before panic = abort ends the process.
pub fn record_panic(text: &str) {
    with(|page| {
        let bytes = text.as_bytes();
        let mut len = bytes.len().min(PANIC_LEN);
        while len > 0 && !text.is_char_boundary(len) {
            len -= 1;
        }
        page.panic[..len].copy_from_slice(&bytes[..len]);
        page.panic_len = len as u32;
    });
}

pub fn tick() -> u64 {
    crate::win::boot_millis()
}

/// What the supervisor reads back after its daemon exited.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub quitting: bool,
    pub ready: bool,
    pub healthy: bool,
    pub visible: bool,
    pub crumb: Option<(Kind, String, Phase)>,
    /// (id, on screen, ms since its tiles/data last changed)
    pub custom: Vec<(String, bool, Option<u64>)>,
    pub panic: Option<String>,
    pub version: Option<String>,
    /// The code of an unhandled exception the daemon caught on its way out.
    pub fault: Option<u32>,
}

/// The status command reads a copy of the running child's version without
/// attaching a page or taking ownership of the supervisor's resources.
#[cfg(unix)]
pub fn live_version(bytes: &[u8]) -> Option<String> {
    use std::mem::offset_of;
    let field = |at: usize| Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if field(offset_of!(Page, magic))? != MAGIC {
        return None;
    }
    let len = field(offset_of!(Page, version_len))?;
    let start = offset_of!(Page, version);
    let raw = bytes.get(start..start + ID_LEN)?;
    (len > 0).then(|| text(raw, len))
}

/// Supervisor side: the page, created before each daemon starts.
pub struct Owner {
    page: *mut Page,
}

impl Drop for Owner {
    fn drop(&mut self) {
        shared::forget(std::process::id());
    }
}

impl Owner {
    pub fn create() -> Option<Owner> {
        let owner = Owner { page: shared::map(std::process::id(), true)? as *mut Page };
        owner.reset();
        Some(owner)
    }

    pub fn reset(&self) {
        unsafe {
            std::ptr::write_bytes(self.page as *mut u8, 0, std::mem::size_of::<Page>());
            std::ptr::write_volatile(&mut (*self.page).magic, MAGIC);
        }
    }

    /// Milliseconds since the daemon's last beat; None before its first.
    pub fn beat_age(&self) -> Option<u64> {
        let beat = unsafe { std::ptr::read_volatile(&(*self.page).beat) };
        (beat > 0).then(|| tick().saturating_sub(beat))
    }

    pub fn healthy(&self) -> bool {
        unsafe { std::ptr::read_volatile(&(*self.page).healthy) != 0 }
    }

    pub fn read(&self) -> Snapshot {
        let page: Page = unsafe { std::ptr::read_volatile(self.page) };
        snapshot(&page, tick())
    }
}

fn text(bytes: &[u8], len: u32) -> String {
    String::from_utf8_lossy(&bytes[..(len as usize).min(bytes.len())]).to_string()
}

fn snapshot(page: &Page, now: u64) -> Snapshot {
    let kind = match page.crumb_kind {
        1 => Some(Kind::Custom),
        2 => Some(Kind::BuiltIn),
        3 => Some(Kind::Host),
        _ => None,
    };
    let crumb = kind.zip(Phase::from(page.crumb_phase)).map(|(kind, phase)| (kind, text(&page.crumb_id, page.crumb_len), phase));
    let custom = page
        .slots
        .iter()
        .filter(|slot| slot.len > 0)
        .map(|slot| (text(&slot.id, slot.len), slot.on_screen != 0, (slot.changed_at > 0).then(|| now.saturating_sub(slot.changed_at))))
        .collect();
    Snapshot {
        quitting: page.quitting != 0,
        ready: page.ready != 0,
        healthy: page.healthy != 0,
        visible: page.visible != 0,
        crumb,
        custom,
        panic: (page.panic_len > 0).then(|| text(&page.panic, page.panic_len)),
        version: (page.version_len > 0).then(|| text(&page.version, page.version_len)),
        fault: (page.fault != 0).then_some(page.fault),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the child-side writers against a page owned by this test.
    fn with_page(test: impl FnOnce(&Owner)) {
        // One page per process; tests touching it run under this lock.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let owner = Owner::create().expect("page");
        PAGE.store(owner.page, Ordering::Release);
        test(&owner);
        PAGE.store(std::ptr::null_mut(), Ordering::Release);
    }

    #[test]
    fn a_crumb_stays_when_the_guard_is_never_dropped() {
        with_page(|owner| {
            {
                let _outer = enter(Kind::BuiltIn, "calendar", Phase::Update);
                let inner = enter(Kind::Custom, "stocks", Phase::Data);
                drop(inner);
                assert_eq!(owner.read().crumb, Some((Kind::BuiltIn, "calendar".into(), Phase::Update)));
                // panic = abort: guards are not dropped.
                std::mem::forget(enter(Kind::Custom, "stocks", Phase::Compile));
                std::mem::forget(_outer);
            }
            assert_eq!(owner.read().crumb, Some((Kind::Custom, "stocks".into(), Phase::Compile)));
            owner.reset();
            assert_eq!(owner.read(), Snapshot::default());
        });
    }

    #[test]
    fn a_crashing_worker_is_blamed_for_its_own_work_not_the_ui_threads() {
        with_page(|owner| {
            UI_THREAD.store(crate::win::thread_id(), Ordering::Release);
            let ui = enter(Kind::Host, "dashboard", Phase::Show);
            // The UI thread crashing keeps its own crumb.
            blame_this_thread();
            assert_eq!(owner.read().crumb, Some((Kind::Host, "dashboard".into(), Phase::Show)));

            // A script runs two threads deep; the inner one crashes.
            std::thread::spawn(|| {
                let _outer = enter_on_worker(Kind::Custom, "stocks", Phase::Script);
                let crumb = on_this_worker();
                std::thread::spawn(move || {
                    let _inner = inherit(crumb);
                    blame_this_thread();
                })
                .join()
                .unwrap();
            })
            .join()
            .unwrap();
            assert_eq!(owner.read().crumb, Some((Kind::Custom, "stocks".into(), Phase::Script)));

            // A worker with nothing marked: no crumb beats a wrong one.
            std::thread::spawn(blame_this_thread).join().unwrap();
            assert_eq!(owner.read().crumb, None);
            drop(ui);
            UI_THREAD.store(0, Ordering::Release);
            owner.reset();
        });
    }

    #[test]
    fn on_screen_widgets_and_changes_are_kept() {
        with_page(|owner| {
            custom_on_screen(&["a".into(), "b".into()]);
            custom_changed("b");
            set_visible(true);
            record_panic("boom at src/x.rs:1:2");
            let read = owner.read();
            assert!(read.visible);
            assert_eq!(read.panic.as_deref(), Some("boom at src/x.rs:1:2"));
            let b = read.custom.iter().find(|entry| entry.0 == "b").unwrap();
            assert!(b.1 && b.2.unwrap() < 5000);
            assert_eq!(read.custom.iter().find(|entry| entry.0 == "a").unwrap().2, None);
            custom_on_screen(&[]);
            assert!(owner.read().custom.iter().all(|entry| !entry.1));
        });
    }

    #[test]
    fn long_ids_are_cut_on_a_character_boundary() {
        let mut target = [0u8; ID_LEN];
        let id = "é".repeat(40);
        let len = copy_id(&mut target, &id);
        assert!(len as usize <= ID_LEN);
        assert!(std::str::from_utf8(&target[..len as usize]).is_ok());
    }
}
