// Release builds are a tray daemon: no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alerts;
mod custom;
mod fallback;
mod host;
mod layout;
mod net;
mod schedule;
mod secrets;
mod settings;
mod stage;
mod tray;
mod widgets;
mod win;

slint::include_modules!();

use secrets::SecretStore;
use settings::Config;
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

const WINDOW_TITLE: &str = "Dwell";
const SETTINGS_POLL_TICKS: u32 = 5;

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
    /// `--dev <layout>` starts on that layout.
    layout: Option<String>,
}

impl Launch {
    fn parse(args: &[String], executable: &str) -> Launch {
        let first = args.first().map(|arg| arg.to_lowercase());
        let mode = match first.as_deref() {
            Some("--show") => LaunchMode::Show,
            Some("--dev") => LaunchMode::Dev,
            // `/c` asks for the settings dialog, which this port doesn't
            // have yet; show the dashboard instead of doing nothing.
            Some("/s") | Some("/c") => LaunchMode::Screensaver,
            Some("/p") => LaunchMode::Preview,
            None if executable.to_lowercase().ends_with(".scr") => LaunchMode::Screensaver,
            _ => LaunchMode::Daemon,
        };
        let layout = match mode {
            LaunchMode::Dev => args.get(1).map(|name| name.to_lowercase()),
            _ => None,
        };
        Launch { mode, layout }
    }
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

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `dwell widget ...` is the command-line toolchain, not an app launch.
    if args.first().is_some_and(|arg| arg.eq_ignore_ascii_case("widget")) {
        std::process::exit(custom::cli::main(&args[1..]));
    }
    let executable = std::env::current_exe().map(|path| path.display().to_string()).unwrap_or_default();
    let launch = Launch::parse(&args, &executable);
    if launch.mode == LaunchMode::Preview {
        return Ok(());
    }
    let single = launch.mode.when_already_running();
    if single != WhenAlreadyRunning::RunAnyway && !win::claim_single_instance() {
        if single == WhenAlreadyRunning::ShowThenExit {
            win::signal_show();
        }
        return Ok(());
    }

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
        ticks: Cell::new(0),
        beat_clocks: Cell::new(None),
        alerts: RefCell::new(alerts::Queue::default()),
        tray_parts: RefCell::new(Vec::new()),
    });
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
        win::spawn_show_hotkey(|| on_ui_thread(show_dashboard));
        win::spawn_show_listener(|| on_ui_thread(show_dashboard));
    }
    // Widgets load their saved state (a running timer) and fill the tray now,
    // not a second later.
    host::pulse_widgets(&app, &beat(&app));
    if app.launch.mode != LaunchMode::Daemon {
        show_dashboard(&app);
    }

    let ticker = Timer::default();
    ticker.start(TimerMode::Repeated, Duration::from_secs(1), {
        let app = app.clone();
        move || tick(&app)
    });

    slint::run_event_loop_until_quit()?;
    APP.with(|slot| slot.borrow_mut().take());
    Ok(())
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
        host::pump_widgets(app, false, false);
    }
    if app.keeps_running() {
        watch_idle(app);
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
    let (threshold_ms, suppress_fullscreen) = {
        let config = app.config.borrow();
        (config.settings.idle.timeout_seconds * 1000, config.settings.idle.suppress_when_fullscreen)
    };
    if win::idle_millis() < threshold_ms {
        app.idle_handled.set(false);
        return;
    }
    if app.idle_handled.get() || app.visible.get() {
        return;
    }
    // Don't interrupt fullscreen video, games or presentations. Keep
    // polling: the dashboard opens once fullscreen ends if still idle.
    if suppress_fullscreen && win::foreground_is_fullscreen() {
        return;
    }
    app.idle_handled.set(true);
    show_dashboard(app);
}

fn show_dashboard(app: &Rc<App>) {
    host::reload_settings_if_changed(app);

    if app.visible.get() {
        win::focus_own_window(WINDOW_TITLE);
        return;
    }

    let existing = app.dashboard();
    let first_show = existing.is_none();
    let ui = match existing {
        Some(ui) => ui,
        None => {
            let Ok(ui) = Dashboard::new() else {
                return;
            };
            wire_dashboard(app, &ui);
            *app.dashboard.borrow_mut() = Some(ui.clone_strong());
            ui
        }
    };

    app.visible.set(true);
    host::push_to_dashboard(app);
    host::pump_widgets(app, false, true);
    if app.launch.mode != LaunchMode::Dev {
        cover_pointer_monitor(&ui);
    }
    if first_show {
        if ui.show().is_err() {
            app.dashboard.borrow_mut().take();
            app.visible.set(false);
            return;
        }
    } else {
        ui.invoke_present();
        win::set_own_window_shown(WINDOW_TITLE, true);
    }
    win::focus_own_window(WINDOW_TITLE);
    // The real window size is only known once the window is mapped.
    Timer::single_shot(Duration::from_millis(30), {
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                // A freshly created window is not findable until it is mapped.
                win::cap_own_window_size(WINDOW_TITLE);
                fit_to_window(&app);
                win::focus_own_window(WINDOW_TITLE);
            }
        }
    });
}

/// Sizes the stage to the screen by overriding the window's scale factor,
/// so the UI's design-pixel layout is rasterised directly at the final size
/// (scaling it with a transform instead clips small text).
fn fit_to_window(app: &Rc<App>) {
    let Some(ui) = app.dashboard() else {
        return;
    };
    let size = ui.window().size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    // The window may have moved to a monitor with a different scale.
    let system_scale = win::window_display_scale(WINDOW_TITLE).unwrap_or(1.0);
    let system_scale = if system_scale.is_finite() && system_scale > 0.0 { system_scale } else { 1.0 };
    app.screen.set(Some(fallback::Screen { width: size.width as f32 / system_scale, height: size.height as f32 / system_scale }));
    if host::refit(app) {
        host::push_to_dashboard(app);
        host::pump_widgets(app, false, true);
        tray::sync(app);
    }
    let canvas = host::canvas(app);
    let scale = stage::window_scale(size.width as f32, size.height as f32, system_scale, canvas);    if (scale - ui.window().scale_factor()).abs() > 0.004 {
        use slint::platform::WindowEvent;
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        // The pixel size is unchanged, but the layout works in logical
        // units and has to be told its new extent.
        ui.window().dispatch_event(WindowEvent::Resized { size: size.to_logical(scale) });
    }
}

/// Covers the monitor by hand: Slint's set_fullscreen() left the frameless
/// window unpainted (see-through) on Windows when tested with the OpenGL
/// renderer.
fn cover_pointer_monitor(ui: &Dashboard) {
    if let Some((x, y, width, height)) = win::pointer_monitor_bounds() {
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
        ui.window().set_size(slint::PhysicalSize::new(width, height));
    }
}

fn wire_dashboard(app: &Rc<App>, ui: &Dashboard) {
    ui.set_windowed(app.launch.mode == LaunchMode::Dev);

    let cycle = {
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                host::cycle_layout(&app);
            }
        }
    };
    ui.global::<Host>().on_cycle_layout(cycle.clone());
    ui.global::<HostApi>().on_menu(cycle);
    ui.global::<HostApi>().on_return_focus({
        let ui = ui.as_weak();
        move || {
            if let Some(ui) = ui.upgrade() {
                ui.invoke_focus_keys();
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
    for widget in app.widgets.borrow_mut().iter_mut() {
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
                ui.invoke_dismiss();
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
    app.visible.set(false);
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
        Launch::parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(), executable)
    }

    #[test]
    fn launch_modes_match_the_kotlin_launcher() {
        assert_eq!(parse(&[], "dwell.exe").mode, LaunchMode::Daemon);
        assert_eq!(parse(&["--daemon"], "dwell.exe").mode, LaunchMode::Daemon);
        assert_eq!(parse(&["daemon"], "dwell.exe").mode, LaunchMode::Daemon);
        assert_eq!(parse(&["--show"], "dwell.exe").mode, LaunchMode::Show);
        assert_eq!(parse(&["/S"], "dwell.exe").mode, LaunchMode::Screensaver);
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
    fn sleep_is_the_gap_between_the_two_clocks() {
        let s = Duration::from_secs;
        assert_eq!(split((s(100), s(90)), (s(101), s(91))), (s(1), s(0)));
        // A little skew between the clocks is noise, not sleep.
        assert_eq!(split((s(100), s(90)), (s(101), s(90))), (s(1), s(0)));
        assert_eq!(split((s(100), s(90)), (s(3700), s(91))), (s(1), s(3599)));
    }

    #[test]
    fn only_dev_runs_take_a_layout_override() {
        assert_eq!(parse(&["--dev", "Console"], "dwell.exe").layout.as_deref(), Some("console"));
        assert_eq!(parse(&["--dev"], "dwell.exe").layout, None);
        assert_eq!(parse(&["--show", "console"], "dwell.exe").layout, None);
    }
}
