// Release builds are a tray daemon: no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alerts;
mod cli;
mod custom;
mod desktop;
mod editor;
mod fallback;
mod host;
mod hotkey;
mod idle_delay;
mod layout;
mod layout_ui;
mod net;
mod recovery;
mod schedule;
mod secrets;
mod settings;
mod settings_ui;
mod stage;
mod tray;
mod update;
mod widgets;
// Everything that asks the operating system for something the standard
// library doesn't cover. One file per platform, the same functions in each;
// the call sites say `win::` because Windows came first.
#[cfg(windows)]
#[path = "win.rs"]
mod platform;
#[cfg(all(unix, not(target_os = "macos")))]
#[path = "unix/mod.rs"]
mod platform;
pub(crate) use platform as win;

slint::include_modules!();

use secrets::SecretStore;
use settings::Config;
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

const WINDOW_TITLE: &str = "Dwell";
const SETTINGS_POLL_TICKS: u32 = 5;
const STORE: bool = cfg!(all(windows, feature = "microsoft-store"));
const STORE_UPDATES: &str = "ms-windows-store://downloadsandupdates";
const PRIVACY_URL: &str = "https://github.com/priyanshu0x/dwell/blob/main/PRIVACY.md";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchMode {
    /// Tray + idle monitor + hotkey; the dashboard appears on demand.
    Daemon,
    /// Daemon that opens the dashboard immediately.
    Show,
    /// One fullscreen session; the process ends when it is dismissed.
    Screensaver,
    /// Windows screen-saver preview pane: nothing to draw, exit at once.
    Preview,
    /// Ordinary resizable window for UI work; never writes settings,
    /// secrets or caches.
    Dev,
}

/// What a launch does when another Dwell daemon already runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WhenAlreadyRunning {
    /// Not a daemon launch: runs alongside (dev windows, screensaver sessions).
    RunAnyway,
    /// A second daemon would add a second tray icon; just leave.
    Exit,
    ShowThenExit,
}

impl LaunchMode {
    fn when_already_running(self) -> WhenAlreadyRunning {
        match self {
            LaunchMode::Daemon => WhenAlreadyRunning::Exit,
            LaunchMode::Show => WhenAlreadyRunning::ShowThenExit,
            LaunchMode::Screensaver | LaunchMode::Preview | LaunchMode::Dev => WhenAlreadyRunning::RunAnyway,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Launch {
    mode: LaunchMode,
    /// Started with no arguments at all: a double-click on dwell.exe.
    bare: bool,
    /// `--dev <layout>` starts on that layout.
    layout: Option<String>,
    /// `/c`: Windows asks a screen saver for its settings.
    configure: bool,
    /// Started by the supervisor (src/recovery/supervisor.rs) as the real
    /// daemon; a daemon launch without it becomes the supervisor.
    child: bool,
    /// The previous daemon crashed: start hidden, and don't treat an idle
    /// stretch that was already under way as a new one.
    after_crash: bool,
}

impl Launch {
    fn parse(args: &[String], executable: &str) -> Launch {
        Self::parse_for(args, executable, STORE)
    }

    fn parse_for(args: &[String], executable: &str, store: bool) -> Launch {
        let flag = |name: &str| args.iter().any(|arg| arg.eq_ignore_ascii_case(name));
        let (child, after_crash) = (flag("--child"), flag("--after-crash"));
        let args: Vec<String> = args.iter().filter(|arg| !arg.eq_ignore_ascii_case("--child") && !arg.eq_ignore_ascii_case("--after-crash")).cloned().collect();
        let first = args.first().map(|arg| arg.to_lowercase());
        let mode = match first.as_deref() {
            Some("--show") => LaunchMode::Show,
            Some("--dev") => LaunchMode::Dev,
            // `/c` asks for the settings dialog: the dashboard with the
            // settings screen open (`/c:1234` names a parent window).
            Some("/s") => LaunchMode::Screensaver,
            Some(arg) if arg == "/c" || arg.starts_with("/c:") => LaunchMode::Screensaver,
            Some("/p") => LaunchMode::Preview,
            None if executable.to_lowercase().ends_with(".scr") => LaunchMode::Screensaver,
            None if store && !child => LaunchMode::Show,
            _ => LaunchMode::Daemon,
        };
        let layout = match mode {
            LaunchMode::Dev => args.get(1).map(|name| name.to_lowercase()),
            _ => None,
        };
        let configure = first.as_deref().is_some_and(|arg| arg == "/c" || arg.starts_with("/c:"));
        Launch { mode, bare: args.is_empty(), layout, configure, child, after_crash }
    }

    fn when_already_running(&self) -> WhenAlreadyRunning {
        match self.mode {
            // Opening dwell.exe again means "where is it?": answer with the
            // dashboard. `--daemon` (start at login) stays quiet.
            LaunchMode::Daemon if self.bare => WhenAlreadyRunning::ShowThenExit,
            mode => mode.when_already_running(),
        }
    }
}

use cli::USAGE;

/// The first `--option` this build doesn't know, if any. Bare words and
/// `/x` screen-saver arguments are left alone, as the Kotlin launcher did.
fn unknown_option(args: &[String]) -> Option<&str> {
    const KNOWN: [&str; 5] = ["--show", "--daemon", "--dev", "--child", "--after-crash"];
    args.iter().map(String::as_str).find(|arg| arg.starts_with("--") && !KNOWN.iter().any(|known| arg.eq_ignore_ascii_case(known)))
}

pub struct App {
    launch: Launch,
    /// False for `--dev`: settings, secrets and caches stay in memory.
    persist: bool,
    data_dir: PathBuf,
    settings_path: PathBuf,
    /// The last settings that passed validation.
    config: RefCell<Config>,
    /// Shown on the dashboard and in the tray until fixed. Empty when fine.
    problems: RefCell<Vec<String>>,
    /// settings.json doesn't parse or validate; the app must not write it.
    file_invalid: Cell<bool>,
    settings_stamp: Cell<Option<SystemTime>>,
    /// The layout on screen, as resolved from the manual choice and schedule.
    shown_layout: RefCell<String>,
    /// The dashboard's screen (or dev window) in effective pixels, once known.
    screen: Cell<Option<fallback::Screen>>,
    /// Drawn instead of `shown_layout` when that is too big for `screen`.
    /// Never written to settings.
    substitute: RefCell<Option<layout::Layout>>,
    widgets: RefCell<Vec<Box<dyn widgets::Widget>>>,
    secrets: Box<dyn SecretStore>,
    wake: widgets::Wake,
    /// Created on first show, then kept (see `finish_hide`).
    dashboard: RefCell<Option<Dashboard>>,
    visible: Cell<bool>,
    tray: RefCell<Option<Tray>>,
    /// Set once the dashboard has auto-opened for the current idle stretch,
    /// so dismissing it doesn't immediately reopen it.
    idle_handled: Cell<bool>,
    idle_delay: RefCell<idle_delay::Delay>,
    /// A desktop may have to answer over D-Bus before an automatic show.
    display_check_pending: Cell<bool>,
    /// Seconds the dashboard has been covered by another app on its screen.
    covered_secs: Cell<u32>,
    ticks: Cell<u32>,
    /// The previous beat's monotonic readings (with sleep, without).
    beat_clocks: Cell<Option<(Duration, Duration)>>,
    alerts: RefCell<alerts::Queue>,
    /// What the widgets last added to the tray, by widget id.
    tray_parts: RefCell<Vec<(&'static str, widgets::TrayPart)>>,
    /// Custom widgets on screen (src/custom).
    custom: RefCell<custom::runtime::CustomHost>,
    /// Custom tiles in layouts that name a missing widget or are too small.
    /// Shown with the settings problems, but never make settings invalid.
    custom_problems: RefCell<Vec<String>>,
    /// Safe mode, quarantined custom widgets, paused built-ins (src/recovery).
    recovery: RefCell<recovery::policy::State>,
    updater: RefCell<update::Updater>,
    /// A one-time message for the dashboard: (title, body, needs attention).
    notice: RefCell<Option<(String, String, bool)>>,
    /// The code `main` exits with; tells the supervisor what to do next.
    exit_code: Cell<u32>,
    /// This start created settings.json: say once where Dwell went.
    first_run: Cell<bool>,
    hotkey: hotkey::State,
    /// The settings screen, while it is open.
    form: RefCell<Option<settings_ui::Form>>,
    /// Bumped when the screen opens or closes, so a city lookup that
    /// answers late knows it is no longer wanted.
    form_epoch: Cell<u64>,
    /// The layout picker and the grid editor (src/layout_ui.rs).
    layouts: layout_ui::State,
    #[cfg_attr(not(feature = "test-hooks"), allow(dead_code, reason = "only the test crash triggers read it"))]
    started: Instant,
}

thread_local! {
    // Lets worker threads (widget fetches, hotkey) reach the app after
    // hopping back onto the UI thread.
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn on_ui_thread(action: impl FnOnce(&Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        let app = APP.with(|slot| slot.borrow().clone());
        if let Some(app) = app {
            action(&app);
        }
    });
}

impl App {
    fn keeps_running(&self) -> bool {
        matches!(self.launch.mode, LaunchMode::Daemon | LaunchMode::Show)
    }

    fn dashboard(&self) -> Option<Dashboard> {
        self.dashboard.borrow().as_ref().map(|ui| ui.clone_strong())
    }
}

fn main() {
    // A minimal Windows installation may have none of the generic font
    // families Slint probes. Load an application-local default before the
    // renderer (or any worker thread) starts.
    if STORE && std::env::var_os("SLINT_DEFAULT_FONT").is_none() {
        if let Ok(exe) = std::env::current_exe() {
            let font = exe.with_file_name("Assets").join("InterTight-Regular.ttf");
            if font.is_file() {
                std::env::set_var("SLINT_DEFAULT_FONT", font);
            }
        }
    }
    std::process::exit(run() as i32);
}

/// Command-line output. `println!` panics when the reader has gone
/// (`dwell version | more`, then q); a closed pipe is not an error here.
pub(crate) fn say(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

pub(crate) fn complain(text: &str) {
    let _ = std::io::Write::write_all(&mut std::io::stderr().lock(), text.as_bytes());
}

fn run() -> u32 {
    // Before anything else, in every role: a crash must end the process
    // quietly, never behind a Windows fault dialog (src/recovery/fault.rs).
    recovery::fault::install();
    recovery::install_panic_hook();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `dwell widget|update|version ...` are command-line tools, not app launches.
    match args.first().map(|arg| arg.to_lowercase()).as_deref() {
        Some("widget") => return custom::cli::main(&args[1..]) as u32,
        Some("update") if STORE => {
            custom::cli::attach_console();
            say("Microsoft Store manages Dwell updates. Open the Store and select Downloads.\n");
            return 0;
        }
        Some("update") => return update::cli::main(&args[1..]) as u32,
        Some("version") | Some("--version") | Some("-v") => return update::cli::version_main(&args[1..]) as u32,
        // Without this, `--help` would start the tray daemon in silence.
        Some("help") | Some("--help") | Some("-h") | Some("/?") => {
            custom::cli::attach_console();
            say(USAGE);
            return 0;
        }
        _ => {}
    }
    if let Some(code) = cli::dispatch(&mut args) {
        return code;
    }
    if let Some(option) = unknown_option(&args) {
        custom::cli::attach_console();
        complain(&format!("dwell: unknown option {option}\n\n{USAGE}"));
        return 2;
    }
    let executable = std::env::current_exe().map(|path| path.display().to_string()).unwrap_or_default();
    let launch = Launch::parse(&args, &executable);
    if launch.mode == LaunchMode::Preview {
        return 0;
    }
    let single = launch.when_already_running();
    if single != WhenAlreadyRunning::RunAnyway && !launch.child {
        if !win::claim_single_instance() {
            if single == WhenAlreadyRunning::ShowThenExit {
                // A newer exe opened by hand: the running one updates itself.
                if !STORE && launch.bare && update::handover::run() {
                    return 0;
                }
                win::signal_show();
            }
            return 0;
        }
        // This process only watches; the daemon runs in a child, so a crash
        // there is restarted (src/recovery).
        return recovery::supervisor::run(launch.mode == LaunchMode::Show);
    }
    if launch.child {
        recovery::supervisor::attach_child(|| {
            on_ui_thread(|_| {
                let _ = slint::quit_event_loop();
            })
        });
        #[cfg(feature = "test-hooks")]
        recovery::testhooks::maybe_crash_at_startup(update::version::current());
    }
    #[cfg(feature = "test-hooks")]
    if let Err(problem) = recovery::headless::install_if_asked() {
        complain(&format!("dwell: {problem}\n"));
        return 2;
    }
    match run_app(launch) {
        Ok(code) => code,
        Err(_) => recovery::policy::code::STARTUP_FAILED,
    }
}

fn run_app(launch: Launch) -> Result<u32, slint::PlatformError> {
    win::watch_screens();
    // Set the identity after backend selection and before the first window.
    // GNOME uses it to resolve the dock and switcher icon for every surface.
    #[cfg(not(windows))]
    slint::set_xdg_app_id(win::XDG_APP_ID)?;
    let persist = launch.mode != LaunchMode::Dev;
    let data_dir = settings::store::data_dir();
    let secrets: Box<dyn SecretStore> =
        if persist { Box::new(secrets::CredentialStore::dwell()) } else { Box::new(secrets::MemoryStore::default()) };
    let wake = widgets::Wake::new(|| {
        on_ui_thread(|app| {
            if app.visible.get() {
                host::pump_widgets(app, false, false);
            }
        })
    });
    let daemon = matches!(launch.mode, LaunchMode::Daemon | LaunchMode::Show);
    let recovery = if persist && daemon { recovery::load(&data_dir) } else { recovery::policy::State::default() };
    let updater = update::Updater::new(&data_dir, !STORE && persist && daemon, wake.clone());
    let after_crash = launch.after_crash;
    let app = Rc::new(App {
        launch,
        persist,
        settings_path: data_dir.join(settings::store::SETTINGS_FILE),
        data_dir,
        config: RefCell::new(Config::default()),
        problems: RefCell::new(Vec::new()),
        file_invalid: Cell::new(false),
        settings_stamp: Cell::new(None),
        shown_layout: RefCell::new(String::new()),
        screen: Cell::new(None),
        substitute: RefCell::new(None),
        widgets: RefCell::new(widgets::create_all()),
        secrets,
        custom: RefCell::new(custom::runtime::CustomHost::new(wake.clone(), true)),
        custom_problems: RefCell::new(Vec::new()),
        wake,
        dashboard: RefCell::new(None),
        visible: Cell::new(false),
        tray: RefCell::new(None),
        idle_handled: Cell::new(false),
        idle_delay: RefCell::default(),
        display_check_pending: Cell::new(false),
        covered_secs: Cell::new(0),
        ticks: Cell::new(0),
        beat_clocks: Cell::new(None),
        alerts: RefCell::new(alerts::Queue::default()),
        tray_parts: RefCell::new(Vec::new()),
        recovery: RefCell::new(recovery),
        updater: RefCell::new(updater),
        notice: RefCell::new(None),
        exit_code: Cell::new(recovery::policy::code::QUIT),
        first_run: Cell::new(false),
        hotkey: hotkey::State::default(),
        form: RefCell::new(None),
        form_epoch: Cell::new(0),
        layouts: layout_ui::State::default(),
        started: Instant::now(),
    });
    // Whoever was away when the old daemon crashed is still away: that idle
    // stretch was handled, so the dashboard doesn't pop up by itself.
    app.idle_handled.set(after_crash);
    host::load_settings(&app);
    host::refresh_custom(&app);
    host::apply_dev_layout(&app);
    host::apply_layout(&app, true);
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));

    if app.keeps_running() {
        // `--show` must leave a way back after Esc even when the tray
        // preference is off, or the process would run with no UI at all.
        if app.config.borrow().settings.tray_icon || app.launch.mode == LaunchMode::Show {
            tray::install(&app)?;
        }
        // Logoff or shutdown: quit as from the tray, so the pomodoro timer
        // and the rest are saved and the supervisor doesn't restart us.
        win::spawn_session_end_watch(
            || {
                on_ui_thread(|app| {
                    recovery::crumb::quitting();
                    app.exit_code.set(recovery::policy::code::QUIT);
                    let _ = slint::quit_event_loop();
                })
            },
            Duration::from_secs(4),
        );
        hotkey::sync(&app);
        win::spawn_control_listeners(
            || on_ui_thread(settings_ui::open),
            || on_ui_thread(|_| {
                recovery::crumb::quitting();
                let _ = slint::quit_event_loop();
            }),
        );
        win::spawn_show_listener(|| on_ui_thread(show_dashboard));
        // Other apps can come in front of the dashboard (Alt+Tab and the rest).
        win::spawn_foreground_watch(WINDOW_TITLE);
        if !STORE {
            win::spawn_update_listener(|| {
                on_ui_thread(|app| {
                    app.updater.borrow_mut().adopt_staged();
                    tray::sync(app);
                })
            });
        }
        announce_startup(&app);
    }
    // Widgets load their saved state (a running timer) and fill the tray now,
    // not a second later.
    host::pulse_widgets(&app, &beat(&app));
    if app.launch.mode != LaunchMode::Daemon {
        show_dashboard(&app);
    }
    if app.launch.configure {
        settings_ui::open(&app);
    }

    let ticker = Timer::default();
    ticker.start(TimerMode::Repeated, Duration::from_secs(1), {
        let app = app.clone();
        move || tick(&app)
    });

    if app.keeps_running() {
        // The event loop is up once timers run; healthy once it has stayed
        // up a while, which is what an update's trial waits for.
        Timer::single_shot(Duration::ZERO, recovery::crumb::ready);
        Timer::single_shot(HEALTHY_AFTER, {
            let app = Rc::downgrade(&app);
            move || {
                recovery::crumb::healthy();
                if let Some(app) = app.upgrade() {
                    announce_update(&app);
                }
            }
        });
    }

    slint::run_event_loop_until_quit()?;
    APP.with(|slot| slot.borrow_mut().take());
    Ok(app.exit_code.get())
}

/// How long a new daemon must run before it counts as having started.
const HEALTHY_AFTER: Duration = Duration::from_secs(15);

/// Says once what happened before this start: a crash restart, safe mode,
/// a rolled-back update. Tidies what earlier updates left behind.
fn announce_startup(app: &Rc<App>) {
    if !app.persist {
        return;
    }
    let notice = app.recovery.borrow_mut().notice.take();
    if let Some(notice) = notice {
        let mut saved = recovery::load(&app.data_dir);
        saved.notice = None;
        let _ = recovery::save(&app.data_dir, &saved);
        win::tray_notification(&notice.title, &notice.body, true);
        *app.notice.borrow_mut() = Some((notice.title, notice.body, true));
    }
    // A desktop that can't tell idle time (Linux only) says so once, on the
    // first start: it is how that desktop is, not news on every login. The
    // About box keeps saying it.
    let no_idle = win::idle_unavailable_notice().filter(|_| app.first_run.get());
    if app.first_run.get() && app.notice.borrow().is_none() {
        let mut body = String::from("Esc hides the dashboard, V switches layouts, F1 lists the keys. To add your city, tasks or calendar: press S, or right-click the tray icon > Settings.");
        if let Some((_, missing)) = no_idle {
            body.push(' ');
            body.push_str(missing);
        }
        *app.notice.borrow_mut() = Some(("Welcome to Dwell".into(), body, false));
    }
    if let Some((title, body)) = no_idle {
        win::tray_notification(title, body, true);
    }
    if STORE {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        update::install::cleanup(&exe);
    }
    // After an update the Run key keeps pointing at the same path; rewrite
    // it in case the exe was moved since it was set.
    if win::start_at_login_enabled() {
        win::set_start_at_login(true);
    }
    if let Some(mut record) = update::install::load(&app.data_dir) {
        if record.phase == update::install::Phase::RolledBack && !record.announced {
            let title = format!("Dwell {} didn't start, so Dwell went back to {}", record.to, record.from);
            let body = format!("{}. Nothing else changed; it won't be offered again automatically.", record.reason.clone().unwrap_or_default());
            win::tray_notification(&title, &body, true);
            *app.notice.borrow_mut() = Some((title, body, true));
            app.updater.borrow_mut().mark_failed(&record.to);
            record.announced = true;
            let _ = update::install::save(&app.data_dir, &record);
        }
    }
}

/// The hotkey thread's answer. A first start says where Dwell went (it has
/// no window of its own); a taken hotkey is said once, or the shortcut
/// would just silently do nothing.
fn hotkey_result(app: &Rc<App>, label: String) {
    app.hotkey.active.replace(label.clone());
    if let Some(ui) = app.dashboard() { ui.set_show_shortcut(label.as_str().into()); }
    tray::sync(app);
    if app.first_run.replace(false) {
        let minutes = app.config.borrow().settings.idle.timeout_seconds.div_ceil(60);
        let (title, body) = win::first_run_notice(&label, u64::from(minutes));
        win::tray_notification(title, &body, true);
    } else if label.is_empty() && !app.launch.after_crash && !app.config.borrow().settings.show_shortcut.trim().is_empty() {
        win::tray_notification("Dwell shortcut unavailable", "Open Dwell from the tray or launcher. Check Show shortcut in General settings.", true);
    }
}

/// "Updated to vX.Y.Z", once, when the new version has proved it starts.
fn announce_update(app: &Rc<App>) {
    if STORE || !app.persist || !app.keeps_running() {
        return;
    }
    let Some(record) = update::install::load(&app.data_dir) else { return };
    if record.phase == update::install::Phase::Trial && record.to == update::version::current() {
        let title = format!("Updated to v{}", record.to);
        win::tray_notification(&title, &format!("Dwell {} is running.", record.to), true);
        *app.notice.borrow_mut() = Some((title, String::new(), false));
        host::refresh_notice(app);
        if !recovery::crumb::supervised() {
            // Nobody else will record it.
            let mut record = record;
            record.phase = update::install::Phase::Confirmed;
            record.announced = true;
            let _ = update::install::save(&app.data_dir, &record);
        }
    }
}

/// "Try again normally": safe mode off, then a fresh start so custom
/// widgets load from scratch.
fn leave_safe_mode(app: &Rc<App>) {
    let mut state = recovery::load(&app.data_dir);
    state.leave_safe_mode();
    if app.persist {
        let _ = recovery::save(&app.data_dir, &state);
    }
    if recovery::crumb::supervised() {
        app.exit_code.set(recovery::policy::code::RESTART);
        let _ = slint::quit_event_loop();
        return;
    }
    *app.recovery.borrow_mut() = state;
    host::refresh_custom(app);
    host::apply_layout(app, true);
    host::refresh_notice(app);
}

fn update_tick(app: &Rc<App>) {
    let moment = {
        let config = app.config.borrow();
        let busy = app.widgets.borrow().iter().find_map(|widget| widget.busy()).map(str::to_string);
        update::Moment {
            auto_check: config.settings.updates.auto_check,
            prerelease: config.settings.updates.prerelease,
            auto_install: config.settings.updates.auto_install,
            fullscreen: !app.visible.get() && win::foreground_is_fullscreen(),
            dashboard_visible: app.visible.get(),
            busy,
        }
    };
    let effects = app.updater.borrow_mut().tick(&moment);
    for effect in effects {
        match effect {
            update::Effect::Notify { title, body } => {
                win::tray_notification(&title, &body, true);
            }
            update::Effect::Restart => {
                app.exit_code.set(recovery::policy::code::UPDATE_INSTALLED);
                let _ = slint::quit_event_loop();
            }
        }
    }
    tray::sync_update(app);
    settings_ui::sync_update_row(app);
    // Download progress and the like, while the dashboard is up.
    if let Some(ui) = app.dashboard().filter(|_| app.visible.get()) {
        let notice = host::notice(app);
        if ui.global::<Host>().get_notice() != notice {
            ui.global::<Host>().set_notice(notice);
        }
    }
}

fn tick(app: &Rc<App>) {
    let ticks = app.ticks.get().wrapping_add(1);
    app.ticks.set(ticks);
    if ticks % SETTINGS_POLL_TICKS == 0 {
        host::reload_settings_if_changed(app);
    }
    // Schedule boundaries switch the layout whether or not it is on screen.
    host::apply_layout(app, false);
    // A boundary that doesn't change the layout still moves the tooltip's
    // "next change" time.
    if ticks % 60 == 0 {
        tray::sync(app);
    }

    host::pulse_widgets(app, &beat(app));
    if app.visible.get() {
        fit_to_window(app);
        if let Some(ui) = app.dashboard() { sync_idle_control(app, &ui); }
        host::pump_widgets(app, false, false);
    }
    if app.keeps_running() {
        recovery::crumb::beat();
        watch_idle(app);
        hide_covered_dashboard(app);
        if !STORE {
            update_tick(app);
        }
    }
    #[cfg(feature = "test-hooks")]
    {
        if app.keeps_running() {
            recovery::testhooks::maybe_crash_after(app.started.elapsed());
        }
        // In a `--dev` window too: its settings screen is driven this way.
        for invocation in recovery::testhooks::take_invocations() {
            test_invoke(app, &invocation);
        }
    }
}

/// End-to-end tests drive the real tray and tile callbacks through this
/// instead of synthetic clicks (src/recovery/testhooks.rs).
#[cfg(feature = "test-hooks")]
fn test_invoke(app: &Rc<App>, invocation: &str) {
    let (action, arg) = invocation.split_once(' ').unwrap_or((invocation, ""));
    let tray = app.tray.borrow().as_ref().map(|tray| tray.clone_strong());
    match (action, tray) {
        ("quit", Some(tray)) => tray.invoke_quit(),
        ("check-updates", Some(tray)) => tray.invoke_check_updates(),
        ("update", Some(tray)) => tray.invoke_update(),
        ("leave-safe-mode", Some(tray)) => tray.invoke_leave_safe_mode(),
        ("open-widgets-folder", Some(tray)) => tray.invoke_open_widgets_folder(),
        ("open-crash-log", Some(tray)) => tray.invoke_open_crash_log(),
        ("show", _) => show_dashboard(app),
        ("lighting", _) => {
            if let Some(ui) = app.dashboard() {
                let _ = std::fs::write(arg.trim(), if ui.global::<Desktop>().get_day() { "day" } else { "night" });
            }
        }
        ("idle-delay", _) => {
            let _ = std::fs::write(arg.trim(), format!("{:?}", app.idle_delay.borrow().threshold()));
        }
        ("hide", _) => {
            if let Some(ui) = app.dashboard() {
                ui.invoke_dismiss();
            }
        }
        // As a tile's gear does: `settings [widget id]`, then `settings-tab <n>`.
        ("settings", _) => settings_ui::open_at(app, arg.trim()),
        ("settings-tab", _) => settings_ui::show_tab(app, arg.trim().parse().unwrap_or(0)),
        ("settings-save", _) => settings_ui::save(app),
        // Lets the idle auto-show fire again without real input in between.
        ("forget-idle", _) => app.idle_handled.set(false),
        ("try-again", _) => host::recovery_action(app, arg.trim(), 1),
        // A custom tile's button: `tile-act <tile index> <action>` (1 retry, 3 allow).
        ("tile-act", _) => {
            let mut numbers = arg.split_whitespace().filter_map(|word| word.parse::<i32>().ok());
            if let (Some(tile), Some(action), Some(ui)) = (numbers.next(), numbers.next(), app.dashboard()) {
                ui.global::<CustomView>().invoke_act(tile, action);
            }
        }
        ("choose-layout", Some(tray)) => tray.invoke_choose_layout(),
        ("arrange-layout", Some(tray)) => tray.invoke_arrange_layout(),
        // `covered <seconds>`: as if the dashboard had sat behind another
        // window that long, and still did; `covered 0` ends it.
        ("covered", _) => {
            let seconds = arg.trim().parse().unwrap_or(0);
            app.covered_secs.set(seconds);
            recovery::testhooks::PRETEND_COVERED.store(seconds > 0, std::sync::atomic::Ordering::Relaxed);
        }
        // `state <file>`: what is open, for a test to read.
        ("state", _) => {
            let view = app.dashboard().map(|ui| (ui.global::<LayoutView>().get_picker_open(), ui.global::<LayoutView>().get_editing(), ui.global::<SettingsView>().get_open()));
            let (picker, editing, settings) = view.unwrap_or_default();
            let text = format!("visible {} picker {picker} editing {editing} settings {settings} layout {}", app.visible.get(), app.shown_layout.borrow());
            let _ = std::fs::write(arg.trim(), text);
        }
        ("media-state" | "media-track" | "media-art" | "media-range", _) => {
            if let Some(ui) = app.dashboard() {
                let media = ui.global::<MediaView>();
                let text = match action {
                    "media-track" => media.get_track(),
                    "media-range" => format!("{}-{}", media.get_repeat_start(), media.get_repeat_end()).into(),
                    "media-art" => {
                        let size = media.get_art().size();
                        format!("{}x{}", size.width, size.height).into()
                    }
                    _ => media.get_subtitle(),
                };
                let _ = std::fs::write(arg.trim(), text.as_str());
            }
        }
        (_, _) => {
            if let Some(ui) = app.dashboard() {
                drive::window(&ui, action, arg.trim());
            }
        }
    }
}

/// Keys, pointer and snapshots delivered to the dashboard's own window, in
/// process: nothing goes through the OS, so no other program can receive
/// them and the window need not be in front.
#[cfg(feature = "test-hooks")]
mod drive {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use slint::{ComponentHandle, LogicalPosition, SharedString, Timer, TimerMode};
    use std::time::{Duration, Instant};

    fn key(name: &str) -> SharedString {
        match name {
            "esc" => Key::Escape.into(),
            "f1" => Key::F1.into(),
            "tab" => Key::Tab.into(),
            "enter" => Key::Return.into(),
            "del" => Key::Delete.into(),
            "backspace" => Key::Backspace.into(),
            "left" => Key::LeftArrow.into(),
            "right" => Key::RightArrow.into(),
            "up" => Key::UpArrow.into(),
            "down" => Key::DownArrow.into(),
            "space" => " ".into(),
            other => other.into(),
        }
    }

    /// Window pixels, as in a snapshot, to the logical position Slint takes.
    fn at(window: &slint::Window, x: f32, y: f32) -> LogicalPosition {
        let scale = window.scale_factor().max(0.01);
        LogicalPosition::new(x / scale, y / scale)
    }

    pub fn window(ui: &crate::Dashboard, action: &str, arg: &str) {
        let window = ui.window();
        let words: Vec<&str> = arg.split_whitespace().collect();
        let number = |index: usize| words.get(index).and_then(|word| word.parse::<f32>().ok()).unwrap_or(0.0);
        match action {
            // `key <name or character> [shift] [ctrl]`
            "key" => {
                let Some(name) = words.first() else { return };
                let held: Vec<SharedString> = words[1..]
                    .iter()
                    .filter_map(|word| match *word {
                        "shift" => Some(Key::Shift.into()),
                        "ctrl" => Some(Key::Control.into()),
                        _ => None,
                    })
                    .collect();
                for text in &held {
                    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                }
                // With Shift held a real keyboard sends the capital.
                let text = if held.is_empty() || name.chars().count() != 1 { key(name) } else { name.to_uppercase().into() };
                window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                window.dispatch_event(WindowEvent::KeyReleased { text });
                for text in held {
                    window.dispatch_event(WindowEvent::KeyReleased { text });
                }
            }
            // `type <text>`: into whatever has the focus.
            "type" => {
                for character in arg.chars() {
                    let text: SharedString = character.to_string().into();
                    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    window.dispatch_event(WindowEvent::KeyReleased { text });
                }
            }
            // `mouse down|move|up|click <x> <y> [shift]`
            "mouse" => {
                let position = at(window, number(1), number(2));
                let button = PointerEventButton::Left;
                let shift = words.get(3) == Some(&"shift");
                if shift {
                    window.dispatch_event(WindowEvent::KeyPressed { text: Key::Shift.into() });
                }
                match words.first().copied() {
                    Some("down") => {
                        window.dispatch_event(WindowEvent::PointerMoved { position });
                        window.dispatch_event(WindowEvent::PointerPressed { position, button });
                    }
                    Some("move") => window.dispatch_event(WindowEvent::PointerMoved { position }),
                    Some("up") => window.dispatch_event(WindowEvent::PointerReleased { position, button }),
                    Some("click") => {
                        window.dispatch_event(WindowEvent::PointerMoved { position });
                        window.dispatch_event(WindowEvent::PointerPressed { position, button });
                        window.dispatch_event(WindowEvent::PointerReleased { position, button });
                    }
                    _ => {}
                }
                if shift {
                    window.dispatch_event(WindowEvent::KeyReleased { text: Key::Shift.into() });
                }
            }
            // `sweep <x0> <y0> <x1> <y1> <period ms> <seconds>`: a held drag
            // back and forth at 125 pointer moves a second, then let go
            // where it started. For measuring what a drag costs.
            "sweep" => {
                let (from, to) = ((number(0), number(1)), (number(2), number(3)));
                let (period, length) = (number(4).max(50.0) / 1000.0, Duration::from_secs_f32(number(5).max(0.5)));
                let weak = ui.as_weak();
                let position = at(window, from.0, from.1);
                window.dispatch_event(WindowEvent::PointerMoved { position });
                window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                let started = Instant::now();
                let timer = Box::leak(Box::new(Timer::default()));
                let handle: &'static Timer = timer;
                timer.start(TimerMode::Repeated, Duration::from_millis(8), move || {
                    let Some(ui) = weak.upgrade() else {
                        handle.stop();
                        return;
                    };
                    let window = ui.window();
                    if started.elapsed() >= length {
                        handle.stop();
                        let position = at(window, from.0, from.1);
                        window.dispatch_event(WindowEvent::PointerMoved { position });
                        window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                        return;
                    }
                    // A triangle wave between the two points.
                    let phase = (started.elapsed().as_secs_f32() / period).fract();
                    let t = if phase < 0.5 { phase * 2.0 } else { 2.0 - phase * 2.0 };
                    let position = at(window, from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                    window.dispatch_event(WindowEvent::PointerMoved { position });
                });
            }
            // `snap <file.png>`: what the window draws, without the screen.
            "snap" => {
                let began = Instant::now();
                let shot = window.take_snapshot();
                // What one full frame costs to draw, beside the picture.
                let _ = std::fs::write(format!("{arg}.ms.txt"), format!("{:.1}", began.elapsed().as_secs_f32() * 1000.0));
                let saved = shot.map_err(|error| error.to_string()).and_then(|shot| {
                    let file = std::fs::File::create(arg).map_err(|error| error.to_string())?;
                    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), shot.width(), shot.height());
                    encoder.set_color(png::ColorType::Rgba);
                    encoder.set_depth(png::BitDepth::Eight);
                    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
                    writer.write_image_data(shot.as_bytes()).map_err(|error| error.to_string())
                });
                if let Err(error) = saved {
                    let _ = std::fs::write(format!("{arg}.error.txt"), error);
                }
            }
            // `size <width> <height>`: the window's size in pixels.
            "size" => window.set_size(slint::PhysicalSize::new(number(0).max(64.0) as u32, number(1).max(64.0) as u32)),
            "stats" => crate::recovery::headless::take_stats(arg),
            _ => {}
        }
    }
}

/// Time since the last beat, split into awake and asleep, and whether
/// anyone is at the machine.
fn beat(app: &Rc<App>) -> widgets::Beat {
    let now = win::monotonic();
    let (awake, asleep) = app.beat_clocks.replace(Some(now)).map_or((Duration::ZERO, Duration::ZERO), |before| split(before, now));
    let timeout_ms = app.config.borrow().settings.idle.timeout_seconds * 1000;
    let presence = if win::session_locked() {
        widgets::Presence::Locked
    } else if app.visible.get() && win::idle_millis() >= timeout_ms {
        widgets::Presence::Idle
    } else {
        widgets::Presence::Here
    };
    widgets::Beat { awake, asleep, presence, dashboard_visible: app.visible.get() }
}

/// Splits the time between two `win::monotonic` readings into awake and
/// asleep. Gaps under two seconds are all awake: the two clocks are read a
/// moment apart and tick at different resolutions.
fn split(before: (Duration, Duration), now: (Duration, Duration)) -> (Duration, Duration) {
    let total = now.0.saturating_sub(before.0);
    let awake = now.1.saturating_sub(before.1).min(total);
    let asleep = total - awake;
    if asleep < Duration::from_secs(2) {
        (total, Duration::ZERO)
    } else {
        (awake, asleep)
    }
}

fn watch_idle(app: &Rc<App>) {
    if !idle_show_due(app) || app.display_check_pending.get() {
        return;
    }
    // Probe only at the point of opening, independently of the Now Playing
    // tile. A slow session bus must never stall the UI or a manual show.
    static PROBE: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();
    let worker = PROBE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("dwell-display".into()).spawn(move || {
            while rx.recv().is_ok() {
                let busy = win::display_requested();
                on_ui_thread(move |app| {
                    app.display_check_pending.set(false);
                    // Re-check idle time, focus and dismissal after the reply.
                    if !busy && idle_show_due(app) {
                        app.idle_handled.set(true);
                        open_dashboard(app, true);
                    }
                });
            }
        });
        tx
    });
    app.display_check_pending.set(worker.send(()).is_ok());
}

fn idle_show_due(app: &Rc<App>) -> bool {
    let (normal, suppress_fullscreen) = {
        let config = app.config.borrow();
        (config.settings.idle.timeout_seconds, config.settings.idle.suppress_when_fullscreen)
    };
    let threshold = {
        let mut delay = app.idle_delay.borrow_mut();
        delay.sync(normal, win::monotonic().0);
        delay.threshold()
    };
    if win::idle_millis() < threshold.unwrap_or(normal) * 1000 {
        app.idle_handled.set(false);
        return false;
    }
    if threshold.is_none() { return false; }
    // While nobody is at the machine a shown dashboard is the front window,
    // every tick: whatever took the keyboard from it (a window that opened
    // by itself, a show that Windows refused the foreground) would otherwise
    // get the first keys of whoever comes back. Nobody is there to have
    // switched away on purpose.
    if app.visible.get() {
        if !dashboard_left_behind(app) {
            return false;
        }
    } else if app.idle_handled.get() {
        return false;
    }
    // Safe mode after crashes with the dashboard up and no known cause.
    if app.recovery.borrow().safe.as_ref().is_some_and(|safe| safe.no_auto_show) {
        return false;
    }
    // Don't interrupt fullscreen video, games or presentations. Keep
    // polling: the dashboard opens once fullscreen ends if still idle.
    !(suppress_fullscreen && win::foreground_is_fullscreen())
}

/// Shown, but another app was brought in front of it (`win::spawn_foreground_watch`).
fn dashboard_left_behind(app: &Rc<App>) -> bool {
    app.visible.get() && app.keeps_running() && !win::own_window_is_foreground(WINDOW_TITLE)
}

/// How long a dashboard may sit unseen behind an app on its own screen
/// before it is hidden: it still polls its widgets and holds back updates.
/// Long enough to look something up and come back. On another screen it is
/// in view and stays.
const COVERED_HIDE_SECS: u32 = 60;

fn hide_covered_dashboard(app: &Rc<App>) {
    // Open settings stay: what was typed would be lost with the dashboard.
    // So do the layout picker and the grid editor: hiding ends them, and
    // with them the undo steps and the way back from a delete.
    let busy = app.form.borrow().is_some() || layout_ui::busy(app);
    let behind = win::own_window_covered(WINDOW_TITLE);
    #[cfg(feature = "test-hooks")]
    let behind = behind || recovery::testhooks::PRETEND_COVERED.load(std::sync::atomic::Ordering::Relaxed);
    let covered = app.visible.get() && app.keeps_running() && !busy && behind;
    app.covered_secs.set(if covered { app.covered_secs.get() + 1 } else { 0 });
    if app.covered_secs.get() >= COVERED_HIDE_SECS {
        app.covered_secs.set(0);
        if let Some(ui) = app.dashboard() {
            ui.invoke_dismiss();
        }
    }
}

fn sync_idle_control(app: &App, ui: &Dashboard) {
    let now = win::monotonic().0;
    let mut delay = app.idle_delay.borrow_mut();
    delay.sync(app.config.borrow().settings.idle.timeout_seconds, now);
    let (button, detail, normal) = delay.labels(now);
    let desktop = ui.global::<Desktop>();
    if desktop.get_idle_label().as_str() != button { desktop.set_idle_label(button.into()); }
    if desktop.get_idle_detail().as_str() != detail { desktop.set_idle_detail(detail.into()); }
    if desktop.get_idle_normal().as_str() != normal { desktop.set_idle_normal(normal.into()); }
}

fn show_dashboard(app: &Rc<App>) {
    open_dashboard(app, false);
}

fn open_dashboard(app: &Rc<App>, automatic: bool) {
    host::reload_settings_if_changed(app);

    if app.visible.get() {
        if app.keeps_running() {
            win::raise_own_window(WINDOW_TITLE);
        }
        win::focus_own_window(WINDOW_TITLE);
        return;
    }

    let _crumb = recovery::crumb::enter(recovery::crumb::Kind::Host, "dashboard", recovery::crumb::Phase::Show);
    let existing = app.dashboard();
    let first_show = existing.is_none();
    let ui = match existing {
        Some(ui) => ui,
        None => {
            let Ok(ui) = Dashboard::new() else {
                return;
            };
            ui.set_show_shortcut(app.hotkey.active.borrow().as_str().into());
            wire_dashboard(app, &ui);
            *app.dashboard.borrow_mut() = Some(ui.clone_strong());
            ui
        }
    };

    sync_idle_control(app, &ui);
    app.idle_delay.borrow_mut().shown(automatic, win::monotonic().0);
    app.visible.set(true);
    recovery::crumb::set_visible(true);
    ui.set_preparing(true);
    host::push_to_dashboard(app);
    host::pump_widgets(app, false, true);
    if app.launch.mode == LaunchMode::Dev {
        open_window(app, &ui, first_show);
        return;
    }
    cover_pointer_monitor(&ui);
    let right_click_hides = app.config.borrow().settings.right_click_hides;
    let dismiss = {
        let ui = ui.as_weak();
        move || {
            if let Some(ui) = ui.upgrade() {
                ui.invoke_user_dismiss();
            }
        }
    };
    let app = app.clone();
    win::darken_other_screens(right_click_hides, dismiss, move || open_window(&app, &ui, first_show));
}

fn open_window(app: &Rc<App>, ui: &Dashboard, first_show: bool) {
    if first_show {
        if ui.show().is_err() {
            win::clear_dark_screens();
            app.dashboard.borrow_mut().take();
            app.visible.set(false);
            return;
        }
    } else {
        ui.invoke_present();
        win::set_own_window_shown(WINDOW_TITLE, true);
    }
    if app.keeps_running() {
        win::raise_own_window(WINDOW_TITLE);
    }
    win::focus_own_window(WINDOW_TITLE);
    // Wayland supplies the fullscreen size asynchronously. Start checking
    // it on the next turn. Other backends keep their normal mapping delay.
    let delay = Duration::from_millis(30);
    #[cfg(not(windows))]
    let delay = if win::wayland_session() && app.launch.mode != LaunchMode::Dev { Duration::ZERO } else { delay };
    Timer::single_shot(delay, {
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                // A freshly created window is not findable until it is mapped.
                win::cap_own_window_size(WINDOW_TITLE);
                prepare_opening(&app, 20);
                win::focus_own_window(WINDOW_TITLE);
                confirm_front(&app, 0);
            }
        }
    });
    // A compositor sizes a fullscreen window in its own time, after the
    // window opened at some other size: fit again rather than leave the
    // wrong scale on screen until the next tick.
    #[cfg(not(windows))]
    for after in [120, 300, 600] {
        let app = Rc::downgrade(app);
        Timer::single_shot(Duration::from_millis(after), move || {
            if let Some(app) = app.upgrade().filter(|app| app.visible.get()) {
                fit_to_window(&app);
            }
        });
    }
}

fn prepare_opening(app: &Rc<App>, _remaining: u8) {
    let Some(ui) = app.dashboard().filter(|ui| app.visible.get() && ui.get_preparing() && ui.get_shown()) else {
        return;
    };
    // Fall back to the current dimensions after 160 ms if the compositor
    // never reports the output. The ordinary resize checks still run.
    #[cfg(not(windows))]
    if app.launch.mode != LaunchMode::Dev && _remaining > 0 && !win::fullscreen_ready(ui.window().size()) {
        let weak = Rc::downgrade(app);
        Timer::single_shot(Duration::from_millis(8), move || {
            if let Some(app) = weak.upgrade() {
                prepare_opening(&app, _remaining - 1);
            }
        });
        return;
    }
    apply_window_size(app, &ui);
    fade_in(&ui);
    app.idle_delay.borrow_mut().presented(win::monotonic().0);
}

/// The software renderer cannot redraw every gradient, path and glyph
/// smoothly at desktop resolutions. Flatten the freshly fitted scene once
/// per opening. The temporary image stays in memory only for the fade.
fn fade_in(ui: &Dashboard) {
    ui.set_preparing(false);
    let size = ui.window().size();
    // Keep the two temporary RGBA buffers below 72 MiB. On an oversized
    // surface or a renderer without snapshots the live scene is ready.
    if u64::from(size.width) * u64::from(size.height) > 4096 * 2304 {
        return;
    }
    let Ok(frame) = ui.window().take_snapshot() else { return };
    // Start the animation clock on the next turn, after rasterization.
    ui.set_preparing(true);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        let Some(ui) = weak.upgrade().filter(|ui| ui.get_preparing() && ui.get_shown()) else { return };
        // The window has a solid background, so every pixel is opaque.
        ui.set_opening_frame(slint::Image::from_rgba8_premultiplied(frame));
        ui.set_preparing(false);
    });
}

/// Checks after a show that the dashboard really got the keyboard, and asks
/// again if not: Windows can refuse the foreground, or hand it back to the
/// app that had it, a moment after saying yes. It stops at the first check
/// that finds the dashboard in front, so a switch away after that is the
/// user's and is left alone.
fn confirm_front(app: &Rc<App>, attempt: usize) {
    const AFTER_MS: [u64; 4] = [120, 300, 600, 1000];
    let Some(delay) = AFTER_MS.get(attempt) else {
        return;
    };
    if !app.keeps_running() {
        return;
    }
    Timer::single_shot(Duration::from_millis(*delay), {
        let app = Rc::downgrade(app);
        move || {
            let Some(app) = app.upgrade() else {
                return;
            };
            if !app.visible.get() || win::own_window_has_keyboard(WINDOW_TITLE) {
                return;
            }
            win::raise_own_window(WINDOW_TITLE);
            win::focus_own_window(WINDOW_TITLE);
            confirm_front(&app, attempt + 1);
        }
    });
}

/// Sizes the stage to the screen by overriding the window's scale factor,
/// so the UI's design-pixel layout is rasterised directly at the final size
/// (scaling it with a transform instead clips small text).
fn fit_to_window(app: &Rc<App>) {
    // A tick can coincide with the first configure. Avoid replacing the
    // intended layout with one calculated for a placeholder window.
    if let Some(ui) = app.dashboard().filter(|ui| !ui.get_preparing()) {
        apply_window_size(app, &ui);
    }
}

fn apply_window_size(app: &Rc<App>, ui: &Dashboard) {
    let size = ui.window().size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    // The window may have moved to a monitor with a different scale.
    let system_scale = win::window_display_scale(WINDOW_TITLE).unwrap_or(1.0);
    let system_scale = if system_scale.is_finite() && system_scale > 0.0 { system_scale } else { 1.0 };
    let inches = win::monitor_inches(WINDOW_TITLE);
    #[cfg(feature = "test-hooks")]
    let inches = if std::env::var_os(recovery::headless::ENV).is_some() {
        std::env::var("DWELL_TEST_INCHES").ok().and_then(|v| v.parse().ok())
    } else { inches };
    let screen = fallback::Screen {
        width: size.width as f32 / system_scale,
        height: size.height as f32 / system_scale,
        large_monitor: stage::large_monitor(inches),
    };
    let previous = app.screen.replace(Some(screen));
    let changed = previous.is_some_and(|old| old.large_monitor) != screen.large_monitor;
    if host::refit(app) || changed {
        host::push_to_dashboard(app);
        host::pump_widgets(app, false, true);
        tray::sync(app);
    }
    desktop::update_lighting(ui, app.config.borrow().settings.desktop_style);
    let canvas = host::canvas(app);
    let scale = if ui.global::<Host>().get_wide() {
        stage::desktop_scale(size.width as f32, size.height as f32, canvas)
    } else {
        stage::window_scale(size.width as f32, size.height as f32, system_scale, canvas)
    };
    if (scale - ui.window().scale_factor()).abs() > 0.004 {
        use slint::platform::WindowEvent;
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        // The pixel size is unchanged, but the layout works in logical
        // units and has to be told its new extent.
        ui.window().dispatch_event(WindowEvent::Resized { size: size.to_logical(scale) });
    }
}

fn cover_pointer_monitor(ui: &Dashboard) {
    // An off-screen test dashboard keeps the size the test gave it.
    #[cfg(feature = "test-hooks")]
    if std::env::var_os(recovery::headless::ENV).is_some() {
        return;
    }
    win::cover_screen(ui.window());
}

fn wire_dashboard(app: &Rc<App>, ui: &Dashboard) {
    ui.set_windowed(app.launch.mode == LaunchMode::Dev);
    desktop::wire(ui);
    let desktop = ui.global::<Desktop>();
    desktop.on_choose_night({
        let app = Rc::downgrade(app);
        move |night| {
            if let Some(app) = app.upgrade() {
                host::choose_lighting(&app, night);
            }
        }
    });
    desktop.set_idle_available(app.keeps_running());
    desktop.on_choose_idle({
        let app = Rc::downgrade(app);
        move |minutes, snooze| {
            let Some(app) = app.upgrade() else { return };
            app.idle_delay.borrow_mut().choose(minutes, snooze, win::monotonic().0);
            if let Some(ui) = app.dashboard() {
                sync_idle_control(&app, &ui);
                if minutes > 0 { ui.invoke_dismiss(); }
            }
        }
    });
    ui.on_user_dismissed({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                app.idle_delay.borrow_mut().dismissed(win::monotonic().0);
            }
        }
    });

    let cycle = {
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                host::cycle_layout(&app);
            }
        }
    };
    ui.global::<Host>().on_cycle_layout(cycle);
    ui.global::<Host>().on_previous_layout({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                host::step_layout(&app, true);
            }
        }
    });
    ui.global::<HostApi>().on_open_link({
        let app = Rc::downgrade(app);
        move |url| {
            if let Some(app) = app.upgrade() {
                host::open_link(&app, &url);
            }
        }
    });
    ui.global::<HostApi>().on_return_focus({
        let ui = ui.as_weak();
        move || {
            if let Some(ui) = ui.upgrade() {
                ui.invoke_focus_keys();
            }
        }
    });
    ui.global::<Host>().on_notice_action({
        let app = Rc::downgrade(app);
        move |action| {
            if let Some(app) = app.upgrade() {
                host::notice_action(&app, action);
            }
        }
    });
    ui.global::<RecoveryView>().on_act({
        let app = Rc::downgrade(app);
        move |key, action| {
            if let Some(app) = app.upgrade() {
                host::recovery_action(&app, &key, action);
            }
        }
    });
    ui.global::<HostApi>().on_open_settings({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                open_settings_from_dashboard(&app);
            }
        }
    });
    settings_ui::wire(app, ui);
    layout_ui::wire(app, ui);
    for widget in app.widgets.borrow_mut().iter_mut() {
        let _crumb = recovery::crumb::enter(recovery::crumb::Kind::BuiltIn, widget.spec().id, recovery::crumb::Phase::Show);
        widget.attach(ui, &app.wake);
    }
    app.custom.borrow().attach(&ui.global::<CustomView>(), &app.wake);
    ui.global::<Host>().on_refresh({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                host::pump_widgets(&app, true, false);
            }
        }
    });

    ui.on_closed({
        let app = Rc::downgrade(app);
        move || {
            // Deferred: this callback runs inside the window it hides.
            let app = app.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = app.upgrade() {
                    finish_hide(&app);
                }
            });
        }
    });

    // Alt+F4 / the dev window's close button take the same fade-out path.
    ui.window().on_close_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(ui) = ui.upgrade() {
                ui.invoke_user_dismiss();
            }
            CloseRequestResponse::KeepWindowShown
        }
    });
}

/// A widget's "Open settings.json": the dashboard is fullscreen and always
/// on top, so it fades out first or the editor would open behind it. The
/// `--dev` window is an ordinary one and stays.
fn open_settings_from_dashboard(app: &Rc<App>) {
    if app.launch.mode != LaunchMode::Dev {
        if let Some(ui) = app.dashboard() {
            ui.invoke_dismiss();
        }
    }
    // `--dev` never creates the file; there is nothing to open then.
    if app.settings_path.exists() {
        win::open_in_editor(&app.settings_path);
    }
}

fn finish_hide(app: &Rc<App>) {
    // Half-typed settings don't wait behind a hidden dashboard.
    settings_ui::close(app);
    layout_ui::closed(app);
    app.visible.set(false);
    win::clear_dark_screens();
    recovery::crumb::set_visible(false);
    recovery::crumb::custom_on_screen(&[]);
    if app.keeps_running() {
        // The window stays alive, only hidden: rebuilding it cost about a
        // quarter of a second of blank screen on every show.
        win::set_own_window_shown(WINDOW_TITLE, false);
    } else {
        app.dashboard.borrow_mut().take();
        let _ = slint::quit_event_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str], executable: &str) -> Launch {
        Launch::parse_for(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(), executable, false)
    }

    #[test]
    fn store_opens_from_start_but_login_and_recovery_stay_quiet() {
        let mode = |args: &[&str]| Launch::parse_for(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "Dwell.exe", true).mode;
        assert_eq!(mode(&[]), LaunchMode::Show);
        assert_eq!(mode(&["--daemon"]), LaunchMode::Daemon);
        assert_eq!(mode(&["--child"]), LaunchMode::Daemon);
        assert_eq!(mode(&["--child", "--after-crash"]), LaunchMode::Daemon);
        assert_eq!(mode(&["--child", "--show"]), LaunchMode::Show);
    }

    #[test]
    fn launch_modes_match_the_kotlin_launcher() {
        assert_eq!(parse(&[], "dwell.exe").mode, LaunchMode::Daemon);
        assert_eq!(parse(&["--daemon"], "dwell.exe").mode, LaunchMode::Daemon);
        assert_eq!(parse(&["daemon"], "dwell.exe").mode, LaunchMode::Daemon);
        assert_eq!(parse(&["--show"], "dwell.exe").mode, LaunchMode::Show);
        assert_eq!(parse(&["/S"], "dwell.exe").mode, LaunchMode::Screensaver);
        for configure in ["/c", "/C:1234"] {
            let launch = parse(&[configure], "dwell.exe");
            assert_eq!((launch.mode, launch.configure), (LaunchMode::Screensaver, true), "{configure}");
        }
        assert!(!parse(&["/s"], "dwell.exe").configure);
        assert_eq!(parse(&["/p", "1234"], "dwell.exe").mode, LaunchMode::Preview);
        assert_eq!(parse(&[], "C:\\Windows\\Dwell.SCR").mode, LaunchMode::Screensaver);
    }

    #[test]
    fn only_daemon_launches_are_single_instance() {
        assert_eq!(LaunchMode::Daemon.when_already_running(), WhenAlreadyRunning::Exit);
        assert_eq!(LaunchMode::Show.when_already_running(), WhenAlreadyRunning::ShowThenExit);
        assert_eq!(LaunchMode::Dev.when_already_running(), WhenAlreadyRunning::RunAnyway);
        assert_eq!(LaunchMode::Screensaver.when_already_running(), WhenAlreadyRunning::RunAnyway);
    }

    #[test]
    fn opening_dwell_again_shows_the_dashboard_but_login_starts_stay_quiet() {
        assert_eq!(parse(&[], "dwell.exe").when_already_running(), WhenAlreadyRunning::ShowThenExit);
        assert_eq!(parse(&["--daemon"], "dwell.exe").when_already_running(), WhenAlreadyRunning::Exit);
        assert_eq!(parse(&["--show"], "dwell.exe").when_already_running(), WhenAlreadyRunning::ShowThenExit);
        assert_eq!(parse(&[], "C:\\Windows\\Dwell.scr").when_already_running(), WhenAlreadyRunning::RunAnyway);
    }

    #[test]
    fn unknown_options_are_named_but_known_and_legacy_arguments_pass() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(unknown_option(&args(&["--sho"])), Some("--sho"));
        assert_eq!(unknown_option(&args(&["--dev", "everyday", "--verbose"])), Some("--verbose"));
        for fine in [&["--SHOW"][..], &["--daemon"], &["--dev", "focus"], &["--child", "--after-crash"], &["/s"], &["/p", "1234"], &["daemon"], &[]] {
            assert_eq!(unknown_option(&args(fine)), None, "{fine:?}");
        }
    }

    #[test]
    fn sleep_is_the_gap_between_the_two_clocks() {
        let s = Duration::from_secs;
        assert_eq!(split((s(100), s(90)), (s(101), s(91))), (s(1), s(0)));
        // A little skew between the clocks is noise, not sleep.
        assert_eq!(split((s(100), s(90)), (s(101), s(90))), (s(1), s(0)));
        assert_eq!(split((s(100), s(90)), (s(3700), s(91))), (s(1), s(3599)));
    }

    #[test]
    fn the_supervisor_flags_are_separate_from_the_mode() {
        let child = parse(&["--child", "--show", "--after-crash"], "dwell.exe");
        assert_eq!((child.mode, child.child, child.after_crash), (LaunchMode::Show, true, true));
        let plain = parse(&["--child"], "dwell.exe");
        assert_eq!((plain.mode, plain.child, plain.after_crash), (LaunchMode::Daemon, true, false));
        assert!(!parse(&["--daemon"], "dwell.exe").child);
    }

    #[test]
    fn only_dev_runs_take_a_layout_override() {
        assert_eq!(parse(&["--dev", "Console"], "dwell.exe").layout.as_deref(), Some("console"));
        assert_eq!(parse(&["--dev"], "dwell.exe").layout, None);
        assert_eq!(parse(&["--show", "console"], "dwell.exe").layout, None);
    }
}
