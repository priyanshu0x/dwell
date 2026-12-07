// Release builds are a tray daemon: no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod settings;
mod stage;
mod view;
mod weather;
mod win;

slint::include_modules!();

use settings::{Settings, Variant};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

const WINDOW_TITLE: &str = "Dwell";
/// Long enough that reopening the dashboard reuses the last reading.
const WEATHER_TTL: Duration = Duration::from_secs(10 * 60);
/// Back-off after a failed fetch so an outage isn't retried every second.
const WEATHER_RETRY: Duration = Duration::from_secs(60);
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
    /// Ordinary resizable window for UI work; never touches saved settings.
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
    variant: Option<Variant>,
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
        let variant = match mode {
            LaunchMode::Dev => args.get(1).map(|name| Variant::from_config(&name.to_lowercase())),
            _ => None,
        };
        Launch { mode, variant }
    }
}

#[derive(Default)]
struct WeatherCache {
    city: String,
    report: Option<weather::Report>,
    location: Option<weather::Location>,
    fetched_at: Option<SystemTime>,
    last_attempt: Option<Instant>,
    loading: bool,
    error: Option<String>,
}

struct App {
    launch: Launch,
    settings: RefCell<Settings>,
    settings_stamp: Cell<Option<SystemTime>>,
    zone_id: String,
    /// Created on first show, then kept (see `finish_hide`).
    dashboard: RefCell<Option<Dashboard>>,
    visible: Cell<bool>,
    tray: RefCell<Option<Tray>>,
    weather: RefCell<WeatherCache>,
    /// Set once the dashboard has auto-opened for the current idle stretch,
    /// so dismissing it doesn't immediately reopen it.
    idle_handled: Cell<bool>,
    ticks: Cell<u32>,
}

thread_local! {
    // Lets worker threads (weather, hotkey) reach the app after hopping
    // back onto the UI thread.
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

    fn load_settings(&self) -> Settings {
        let mut settings = settings::load();
        if let Some(variant) = self.launch.variant {
            settings.variant = variant;
        }
        settings
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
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

    let app = Rc::new(App {
        launch,
        settings: RefCell::new(Settings::default()),
        settings_stamp: Cell::new(settings::modified()),
        zone_id: view::canonical_zone(iana_time_zone::get_timezone().unwrap_or_default()),
        dashboard: RefCell::new(None),
        visible: Cell::new(false),
        tray: RefCell::new(None),
        weather: RefCell::new(WeatherCache::default()),
        idle_handled: Cell::new(false),
        ticks: Cell::new(0),
    });
    *app.settings.borrow_mut() = app.load_settings();
    if let Some(saved) = weather::load_saved() {
        *app.weather.borrow_mut() = WeatherCache {
            city: saved.city,
            report: Some(saved.report),
            location: saved.location,
            fetched_at: Some(saved.fetched_at),
            ..WeatherCache::default()
        };
    }
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));

    if app.keeps_running() {
        // `--show` must leave a way back after Esc even when the tray
        // preference is off, or the process would run with no UI at all.
        if app.settings.borrow().tray_icon_enabled || app.launch.mode == LaunchMode::Show {
            install_tray(&app)?;
        }
        win::spawn_show_hotkey(|| on_ui_thread(show_dashboard));
        win::spawn_show_listener(|| on_ui_thread(show_dashboard));
    }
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

/// A clock that was set backwards reads as "just fetched", never as an error.
fn age_of(at: SystemTime) -> Duration {
    at.elapsed().unwrap_or_default()
}

fn tick(app: &Rc<App>) {
    let ticks = app.ticks.get().wrapping_add(1);
    app.ticks.set(ticks);
    if ticks % SETTINGS_POLL_TICKS == 0 {
        reload_settings_if_changed(app);
    }

    if app.visible.get() {
        fit_to_window(app);
        render(app);
        refresh_weather(app, false);
    }
    if app.keeps_running() {
        watch_idle(app);
    }
}

fn watch_idle(app: &Rc<App>) {
    let (threshold_ms, suppress_fullscreen) = {
        let settings = app.settings.borrow();
        (settings.idle_timeout_secs * 1000, settings.suppress_when_fullscreen)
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

/// Picks up edits made by the Kotlin app (or by hand) without a restart.
fn reload_settings_if_changed(app: &Rc<App>) {
    let stamp = settings::modified();
    if stamp == app.settings_stamp.get() {
        return;
    }
    app.settings_stamp.set(stamp);
    let fresh = app.load_settings();
    if *app.settings.borrow() == fresh {
        return;
    }
    *app.settings.borrow_mut() = fresh;
    sync_tray(app);
    if app.visible.get() {
        render(app);
        render_forecast(app);
        refresh_weather(app, false);
    }
}

fn show_dashboard(app: &Rc<App>) {
    reload_settings_if_changed(app);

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
    render(app);
    render_forecast(app);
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
                fit_to_window(&app);
                // A freshly created window is not findable until it is mapped.
                win::focus_own_window(WINDOW_TITLE);
            }
        }
    });
    refresh_weather(app, false);
}

/// Sizes the widget to the screen by overriding the window's scale factor,
/// so the UI's mockup-pixel layout is rasterised directly at the final size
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
    let scale = stage::window_scale(size.width as f32, size.height as f32, system_scale);
    if (scale - ui.window().scale_factor()).abs() > 0.004 {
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

    let data = ui.global::<Data>();
    data.on_cycle_variant({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                let next = app.settings.borrow().variant.next();
                set_variant(&app, next);
            }
        }
    });
    data.on_refresh({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                refresh_weather(&app, true);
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

fn set_variant(app: &Rc<App>, variant: Variant) {
    app.settings.borrow_mut().variant = variant;
    if app.launch.mode != LaunchMode::Dev {
        // A failed write only costs persistence; the running session keeps
        // the new variant.
        let _ = settings::save_variant(variant);
        app.settings_stamp.set(settings::modified());
    }
    sync_tray(app);
    render(app);
    refresh_weather(app, false);
}

fn refresh_weather(app: &Rc<App>, force: bool) {
    let (city, wanted) = {
        let settings = app.settings.borrow();
        (settings.city.clone(), settings.variant.needs_weather())
    };
    if !wanted && !force {
        return;
    }

    let known = {
        let mut cache = app.weather.borrow_mut();
        if cache.loading {
            return;
        }
        if cache.city != city {
            *cache = WeatherCache { city: city.clone(), ..WeatherCache::default() };
        }
        let fresh = cache.fetched_at.is_some_and(|at| age_of(at) < WEATHER_TTL);
        let backing_off = cache.last_attempt.is_some_and(|at| at.elapsed() < WEATHER_RETRY);
        if !force && (backing_off || (fresh && cache.error.is_none())) {
            return;
        }
        cache.loading = true;
        cache.last_attempt = Some(Instant::now());
        cache.location.clone()
    };
    render(app);

    std::thread::spawn(move || {
        let fetched = weather::fetch(&city, known.as_ref());
        on_ui_thread(move |app| {
            {
                let mut cache = app.weather.borrow_mut();
                // The city changed while this request was in flight.
                if cache.city != city {
                    return;
                }
                cache.loading = false;
                if fetched.location.is_some() {
                    cache.location = fetched.location;
                }
                match fetched.report {
                    Ok(report) => {
                        let fetched_at = SystemTime::now();
                        weather::save(&weather::Saved {
                            city: city.clone(),
                            fetched_at,
                            report: report.clone(),
                            location: cache.location.clone(),
                        });
                        cache.report = Some(report);
                        cache.fetched_at = Some(fetched_at);
                        cache.error = None;
                    }
                    Err(message) => cache.error = Some(message),
                }
            }
            render(app);
            render_forecast(app);
        });
    });
}

/// Pushes the clock and current-weather strings. Cheap enough to run every
/// second: unchanged values don't trigger a repaint.
fn render(app: &Rc<App>) {
    let Some(ui) = app.dashboard() else {
        return;
    };
    let settings = app.settings.borrow();
    let data = ui.global::<Data>();
    ui.set_right_click_hides(settings.right_click_hides);
    data.set_variant(settings.variant.index());
    data.set_show_date(settings.show_date);
    data.set_place(settings.city.to_uppercase().into());

    let now = chrono::Local::now();
    let clock = view::clock(now.naive_local(), settings.is_24_hour, settings.show_seconds);
    data.set_time(clock.time.into());
    data.set_time_fit(clock.fit);
    data.set_weekday(clock.weekday.into());
    data.set_date(clock.date.into());
    data.set_date_pretty(clock.date_pretty.into());
    data.set_zone_short(view::zone_short(&app.zone_id).into());
    data.set_zone_long(view::zone_long(&app.zone_id, now.offset().local_minus_utc()).into());

    let cache = app.weather.borrow();
    let feed = match (&cache.report, &cache.error) {
        (Some(report), error) => view::Feed::Ready {
            report,
            age: cache.fetched_at.map_or(Duration::ZERO, age_of),
            stale: error.is_some(),
        },
        (None, Some(error)) if !cache.loading => view::Feed::Failed(error),
        _ => view::Feed::Loading,
    };
    let weather = view::weather(feed);
    data.set_status(weather.status.into());
    data.set_weather(WeatherData {
        live: weather.live,
        temp: weather.temp.into(),
        condition: weather.condition.into(),
        quiet: weather.quiet.into(),
        feels: weather.feels.into(),
        humidity: weather.humidity.into(),
        wind: weather.wind.into(),
        visibility: weather.visibility.into(),
        source: weather.source.into(),
        details: weather.details.into(),
        subtitle: weather.subtitle.into(),
        sync: weather.sync.into(),
        kind: weather.kind as i32,
    });
}

/// Separate from `render` because replacing the model rebuilds the day
/// cards; only do it when the forecast itself may have changed.
fn render_forecast(app: &Rc<App>) {
    let Some(ui) = app.dashboard() else {
        return;
    };
    let cache = app.weather.borrow();
    let days: Vec<ForecastDay> = cache
        .report
        .as_ref()
        .map(|report| view::forecast(&report.days))
        .unwrap_or_default()
        .into_iter()
        .map(|day| ForecastDay {
            name: day.name.into(),
            high: day.high.into(),
            low: day.low.into(),
            kind: day.kind as i32,
            today: day.today,
        })
        .collect();
    ui.global::<Data>().set_days(ModelRc::new(VecModel::from(days)));
}

fn install_tray(app: &Rc<App>) -> Result<(), slint::PlatformError> {
    let tray = Tray::new()?;

    tray.on_show({
        let app = Rc::downgrade(app);
        move || {
            if let Some(app) = app.upgrade() {
                show_dashboard(&app);
            }
        }
    });
    tray.on_set_variant({
        let app = Rc::downgrade(app);
        move |index| {
            if let Some(app) = app.upgrade() {
                set_variant(&app, Variant::from_index(index));
            }
        }
    });
    tray.on_toggle_start_at_login({
        let app = Rc::downgrade(app);
        move || {
            win::set_start_at_login(!win::start_at_login_enabled());
            if let Some(app) = app.upgrade() {
                sync_tray(&app);
            }
        }
    });
    tray.on_about(win::show_about);
    tray.on_quit(|| {
        let _ = slint::quit_event_loop();
    });

    *app.tray.borrow_mut() = Some(tray);
    sync_tray(app);
    Ok(())
}

/// Menu checkmarks always reflect real state: the saved variant and the
/// actual registry entry, not whatever the click toggled locally.
fn sync_tray(app: &Rc<App>) {
    let tray = app.tray.borrow();
    let Some(tray) = tray.as_ref() else {
        return;
    };
    let variant = app.settings.borrow().variant;
    tray.set_is_sidecar(variant == Variant::Sidecar);
    tray.set_is_console(variant == Variant::Console);
    tray.set_is_clock(variant == Variant::Clock);
    tray.set_is_weather(variant == Variant::Weather);
    tray.set_start_at_login(win::start_at_login_enabled());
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
    fn only_dev_runs_take_a_variant_override() {
        assert_eq!(parse(&["--dev", "console"], "dwell.exe").variant, Some(Variant::Console));
        assert_eq!(parse(&["--dev"], "dwell.exe").variant, None);
        assert_eq!(parse(&["--show", "console"], "dwell.exe").variant, None);
    }
}
