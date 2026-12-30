//! The pomodoro widget: focus and break phases that keep time in the daemon,
//! whether or not the dashboard is on screen.
//!
//! Dwell's dashboard is hidden while the user works and appears when they
//! leave, so the timer lives in `background` (every second, always) and the
//! tile only shows it. Focus pauses when the user is away (locked, idle
//! dashboard, sleep) and never resumes by itself; breaks keep running.
//!
//! Settings slice `widgets.pomodoro` (Kotlin names kept; minutes may have
//! decimals, so `0.25` is 15 seconds):
//!
//! | Field | Default | Meaning |
//! |---|---|---|
//! | `workMinutes` | 25 | Focus length, 0.1 to 180 |
//! | `shortBreakMinutes` | 5 | 0.1 to 60 |
//! | `longBreakMinutes` | 15 | 0.1 to 120 |
//! | `cyclesUntilLongBreak` | 4 | Focus rounds before a long break, 2 to 12 |
//! | `autoStartBreaks` | true | A break starts when focus ends |
//! | `autoStartWork` | false | Focus starts when a break ends (only if you are at the PC) |
//! | `enableSound` | true | A soft chime when a phase ends |
//! | `enableNotifications` | true | A Windows notification when a phase ends or a paused focus waits for you |
//! | `showDashboardOnBreak` | false | Bring up the dashboard when a break starts |
//! | `trayMenu` | true | Start / pause / skip from the tray menu |
//!
//! Tile options: `variant` only (`timer`).
//!
//! Files in the data directory: `pomodoro.json` (the timer, so a restart
//! picks it up; written by the daemon only) and `pomodoro-log.json` (completed
//! focus rounds, 30 days).

pub mod engine;
pub mod ledger;
mod view;

use super::{Alert, Badge, Beat, Chime, Env, FieldKind, Outbox, Presence, SettingField, TileUse, TrayItem, TrayPart, VariantSpec, Wake, Widget, WidgetSpec};
use crate::{Dashboard, PomodoroView};
use engine::{Event, Plan, Run, Timer};
use ledger::{Ledger, Session};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

pub const SPEC: WidgetSpec = WidgetSpec {
    id: "pomodoro",
    name: "Pomodoro",
    available: true,
    // Fluid. 6 x 6 still fits the time, the bar and the controls; taller
    // tiles add the day's count and the week.
    variants: &[VariantSpec { id: "timer", min_cols: 6, min_rows: 6 }],
    secret_fields: &[],
    validate,
    settings: &[
        minutes_field("workMinutes", "Focus", &MINUTES[0], "Minutes of one focus round."),
        minutes_field("shortBreakMinutes", "Short break", &MINUTES[1], ""),
        minutes_field("longBreakMinutes", "Long break", &MINUTES[2], ""),
        SettingField {
            key: ROUNDS.key,
            label: "Long break after",
            kind: FieldKind::Number { min: ROUNDS.min, max: ROUNDS.max, whole: true, default: ROUNDS.default },
            placeholder: "4",
            help: "Focus rounds before a long break.",
            check: super::any_text,
        },
        switch_field("autoStartBreaks", "Start breaks", true, "A break starts by itself when focus ends."),
        switch_field("autoStartWork", "Start focus", false, "Focus starts by itself when a break ends, if you are at the PC."),
        switch_field("enableSound", "Chime", true, ""),
        switch_field("enableNotifications", "Notifications", true, "A Windows notification when a round ends or a paused focus waits for you."),
        switch_field("showDashboardOnBreak", "Break screen", false, "Bring up the dashboard when a break starts."),
    ],
};

const fn minutes_field(key: &'static str, label: &'static str, field: &Field, help: &'static str) -> SettingField {
    SettingField {
        key,
        label,
        kind: FieldKind::Number { min: field.min, max: field.max, whole: false, default: field.default },
        placeholder: "",
        help,
        check: super::any_text,
    }
}

const fn switch_field(key: &'static str, label: &'static str, default: bool, help: &'static str) -> SettingField {
    SettingField { key, label, kind: FieldKind::Switch(default), placeholder: "", help, check: super::any_text }
}

pub const STATE_FILE: &str = "pomodoro.json";
/// A running timer is saved this often, so a crash loses at most this much.
const SAVE_EVERY: Duration = Duration::from_secs(30);
/// How long Skip and Reset can be undone.
const UNDO_WINDOW: Duration = Duration::from_secs(6);
/// Alerts nobody could be shown for this long are dropped.
const ALERT_TTL: Duration = Duration::from_secs(10 * 60);

const ACT_PRIMARY: i32 = 1;
const ACT_SKIP: i32 = 2;
const ACT_RESET: i32 = 3;
const ACT_UNDO: i32 = 4;

struct Field {
    key: &'static str,
    default: f64,
    min: f64,
    max: f64,
}

const MINUTES: [Field; 3] = [
    Field { key: "workMinutes", default: 25.0, min: 0.1, max: 180.0 },
    Field { key: "shortBreakMinutes", default: 5.0, min: 0.1, max: 60.0 },
    Field { key: "longBreakMinutes", default: 15.0, min: 0.1, max: 120.0 },
];
const ROUNDS: Field = Field { key: "cyclesUntilLongBreak", default: 4.0, min: 2.0, max: 12.0 };
const SWITCHES: [(&str, bool); 6] = [
    ("autoStartBreaks", true),
    ("autoStartWork", false),
    ("enableSound", true),
    ("enableNotifications", true),
    ("showDashboardOnBreak", false),
    ("trayMenu", true),
];

/// Numbers may be strings: the Kotlin app read "25" as 25, and the import
/// copies its values as they were.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn switch(value: &Value) -> Option<bool> {
    value.as_bool().or_else(|| match value.as_str().map(str::trim) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    })
}

fn validate(slice: &Map<String, Value>) -> Vec<String> {
    let mut problems = Vec::new();
    for field in MINUTES.iter().chain(std::iter::once(&ROUNDS)) {
        let Some(value) = slice.get(field.key) else { continue };
        let whole = field.key == ROUNDS.key;
        match number(value) {
            Some(n) if (field.min..=field.max).contains(&n) && (!whole || n.fract() == 0.0) => {}
            _ => problems.push(format!(
                "\"{}\" is {value}; use {} from {} to {} (default {})",
                field.key,
                if whole { "a whole number" } else { "minutes" },
                field.min,
                field.max,
                field.default
            )),
        }
    }
    for (key, default) in SWITCHES {
        if slice.get(key).is_some_and(|value| switch(value).is_none()) {
            problems.push(format!("\"{key}\" must be true or false (default {default})"));
        }
    }
    problems
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Options {
    plan: Plan,
    sound: bool,
    notifications: bool,
    show_dashboard: bool,
    tray_menu: bool,
}

impl Options {
    /// Validation already refused bad values; anything else takes its default.
    fn parse(slice: &Map<String, Value>) -> Options {
        let minutes = |field: &Field| {
            let value = slice.get(field.key).and_then(number).filter(|n| (field.min..=field.max).contains(n));
            // Whole milliseconds: 0.1 * 60 is not exactly 6 in floating point.
            Duration::from_millis((value.unwrap_or(field.default) * 60_000.0).round() as u64)
        };
        let flag = |key: &str| {
            let default = SWITCHES.iter().find(|(name, _)| *name == key).map_or(false, |(_, value)| *value);
            slice.get(key).and_then(switch).unwrap_or(default)
        };
        let rounds = slice.get(ROUNDS.key).and_then(number).filter(|n| (ROUNDS.min..=ROUNDS.max).contains(n));
        Options {
            plan: Plan {
                focus: minutes(&MINUTES[0]),
                short_break: minutes(&MINUTES[1]),
                long_break: minutes(&MINUTES[2]),
                rounds: rounds.unwrap_or(ROUNDS.default) as u32,
                auto_start_breaks: flag("autoStartBreaks"),
                auto_start_focus: flag("autoStartWork"),
            },
            sound: flag("enableSound"),
            notifications: flag("enableNotifications"),
            show_dashboard: flag("showDashboardOnBreak"),
            tray_menu: flag("trayMenu"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    timer: Timer,
    /// Unix milliseconds, to measure how long Dwell was gone.
    saved_at: i64,
}

enum Action {
    Primary,
    Skip,
    Reset,
    Undo,
}

pub struct Pomodoro {
    seen: Option<Map<String, Value>>,
    options: Options,
    timer: Timer,
    loaded: bool,
    /// Where the timer is saved; `None` when this process must not write it.
    state_path: Option<PathBuf>,
    last_save: Option<Instant>,
    save_error: Option<String>,
    ledger: Ledger,
    ledger_path: Option<PathBuf>,
    /// The log file doesn't read: it is left alone and nothing is recorded to disk.
    ledger_error: Option<String>,
    presence: Presence,
    /// Something changed while the user was away; tell them once they're back.
    welcome_due: bool,
    /// Skip and Reset keep the timer they replaced for a few seconds.
    undo: Option<(Timer, Instant)>,
    hour24: bool,
    actions: Rc<RefCell<Vec<Action>>>,
    /// Bumped when the log changes, so the week model is rebuilt only then.
    ledger_generation: u64,
    rendered: Option<(u64, chrono::NaiveDate)>,
}

impl Pomodoro {
    pub fn new() -> Pomodoro {
        let options = Options::parse(&Map::new());
        Pomodoro {
            seen: None,
            options,
            timer: Timer::new(&options.plan),
            loaded: false,
            state_path: None,
            last_save: None,
            save_error: None,
            ledger: Ledger::default(),
            ledger_path: None,
            ledger_error: None,
            presence: Presence::Here,
            welcome_due: false,
            undo: None,
            hour24: true,
            actions: Rc::new(RefCell::new(Vec::new())),
            ledger_generation: 0,
            rendered: None,
        }
    }

    fn configure(&mut self, env: &Env) {
        if self.seen.as_ref() != Some(env.options) {
            self.seen = Some(env.options.clone());
            self.options = Options::parse(env.options);
            self.timer.replan(&self.options.plan);
        }
        self.hour24 = env.settings.clock.hour24;
        if !self.loaded {
            self.loaded = true;
            self.load(env);
        }
    }

    fn load(&mut self, env: &Env) {
        let writable = env.persist && env.daemon;
        let state = env.data_dir.join(STATE_FILE);
        if let Some(saved) = std::fs::read_to_string(&state).ok().and_then(|text| serde_json::from_str::<Saved>(&text).ok()) {
            let gap = Duration::from_millis(now_ms().saturating_sub(saved.saved_at).max(0) as u64);
            let was_running = saved.timer.running() && saved.timer.phase == engine::Phase::Focus;
            self.timer = saved.timer.restored(gap, &self.options.plan);
            self.welcome_due = was_running;
        }
        self.state_path = writable.then_some(state);
        self.load_ledger(env);
    }

    fn load_ledger(&mut self, env: &Env) {
        let path = env.data_dir.join(ledger::FILE);
        match ledger::load(&path) {
            Ok(found) => {
                self.ledger = found.unwrap_or_default();
                self.ledger_error = None;
                self.ledger_path = (env.persist && env.daemon).then_some(path);
            }
            Err(problem) => {
                self.ledger_error = Some(problem);
                self.ledger_path = None;
            }
        }
        self.ledger_generation += 1;
    }

    fn save(&mut self) {
        let Some(path) = &self.state_path else { return };
        self.last_save = Some(Instant::now());
        let saved = Saved { timer: self.timer, saved_at: now_ms() };
        let written = serde_json::to_string(&saved)
            .map_err(std::io::Error::other)
            .and_then(|text| crate::settings::store::write_atomic(path, &text));
        self.save_error = written.err().map(|error| format!("Couldn't save {STATE_FILE}: {error}"));
    }

    fn record(&mut self, length: Duration) {
        let now = chrono::Local::now();
        self.ledger.record(Session { day: now.date_naive(), ended: now.timestamp_millis(), seconds: length.as_secs() as u32 });
        self.ledger_generation += 1;
        if let Some(path) = &self.ledger_path {
            if let Err(error) = ledger::save(path, &self.ledger) {
                self.save_error = Some(format!("Couldn't save {}: {error}", ledger::FILE));
            }
        }
    }

    fn act(&mut self, action: Action) {
        let plan = self.options.plan;
        match action {
            Action::Primary => self.timer.toggle(),
            Action::Skip => {
                self.undo = Some((self.timer, Instant::now()));
                self.timer.skip(&plan);
            }
            Action::Reset => {
                self.undo = Some((self.timer, Instant::now()));
                self.timer.reset(&plan);
            }
            Action::Undo => {
                if let Some((before, _)) = self.undo.take() {
                    self.timer = before;
                }
            }
        }
        if !matches!(action, Action::Skip | Action::Reset) {
            self.undo = None;
        }
        // Acting is being here: nothing left to explain.
        self.welcome_due = false;
        self.save();
    }

    fn alert(&self, title: String, body: String, chime: Option<Chime>, show_dashboard: bool, lasts: Duration) -> Option<Alert> {
        let chime = chime.filter(|_| self.options.sound);
        let toast = self.options.notifications;
        (chime.is_some() || toast || show_dashboard).then(|| Alert {
            title,
            body,
            chime,
            toast,
            show_dashboard,
            expires: Instant::now() + lasts,
        })
    }

    fn on_event(&mut self, event: Event, out: &mut Outbox) {
        let plan = self.options.plan;
        if let Event::FocusDone { length, .. } = event {
            self.record(length);
        }
        if self.presence != Presence::Here || matches!(event, Event::Held(_)) {
            self.welcome_due = true;
        }
        let Some((title, body)) = view::announce(&event, &self.timer, &plan) else { return };
        let (chime, show, lasts) = match event {
            Event::FocusDone { started, .. } => {
                (Chime::Finish, started && self.options.show_dashboard, if started { self.timer.length } else { ALERT_TTL })
            }
            _ => (Chime::Begin, false, ALERT_TTL),
        };
        if let Some(alert) = self.alert(title, body, Some(chime), show, lasts) {
            out.alert(alert);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |age| age.as_millis() as i64)
}

impl Drop for Pomodoro {
    fn drop(&mut self) {
        // Quitting from the tray: the next start picks up where this left off.
        if self.loaded {
            self.save();
        }
    }
}

impl Widget for Pomodoro {
    fn spec(&self) -> &'static WidgetSpec {
        &SPEC
    }

    fn attach(&mut self, ui: &Dashboard, wake: &Wake) {
        let (actions, wake) = (self.actions.clone(), wake.clone());
        ui.global::<PomodoroView>().on_act(move |code| {
            let action = match code {
                ACT_PRIMARY => Action::Primary,
                ACT_SKIP => Action::Skip,
                ACT_RESET => Action::Reset,
                ACT_UNDO => Action::Undo,
                _ => return,
            };
            actions.borrow_mut().push(action);
            wake.wake();
        });
    }

    fn background(&mut self, env: &Env, beat: &Beat, out: &mut Outbox) {
        self.configure(env);
        let returned = self.presence != Presence::Here && beat.presence == Presence::Here;
        let plan = self.options.plan;
        let events = self.timer.advance(beat.awake, beat.asleep, beat.presence, &plan);
        self.presence = beat.presence;
        let changed = !events.is_empty();
        for event in events {
            self.on_event(event, out);
        }
        if returned && self.timer.running() {
            self.welcome_due = false;
        }
        // Back, and not looking at the dashboard (which shows it already).
        if self.welcome_due && beat.presence == Presence::Here && !beat.dashboard_visible {
            self.welcome_due = false;
            if let Some((title, body)) = view::welcome_back(&self.timer) {
                if let Some(alert) = self.alert(title, body, None, false, ALERT_TTL).filter(|alert| alert.toast) {
                    out.alert(alert);
                }
            }
        }
        if self.undo.as_ref().is_some_and(|(_, at)| at.elapsed() >= UNDO_WINDOW) {
            self.undo = None;
        }
        let stale = self.last_save.is_none_or(|at| at.elapsed() >= SAVE_EVERY);
        if changed || (self.timer.running() && stale) {
            self.save();
        }
    }

    fn busy(&self) -> Option<&'static str> {
        // A restart brings focus back paused; breaks carry on, so they don't count.
        (self.timer.phase == engine::Phase::Focus && self.timer.run == Run::Running).then_some("the focus round")
    }

    fn tray(&self) -> Option<TrayPart> {
        let now = chrono::Local::now().naive_local();
        let badge = match self.timer.run {
            Run::Idle => Badge::None,
            Run::Running => Badge::Active,
            Run::Ready | Run::Paused { .. } => Badge::Attention,
        };
        let items = if self.options.tray_menu {
            view::tray_items(&self.timer, &self.options.plan)
                .into_iter()
                .map(|(id, title)| TrayItem { id, title, enabled: true })
                .collect()
        } else {
            Vec::new()
        };
        Some(TrayPart { status: view::tray_status(&self.timer, &self.options.plan, now, self.hour24), badge, items })
    }

    fn tray_action(&mut self, id: &str, env: &Env) {
        self.configure(env);
        match id {
            "toggle" => self.act(Action::Primary),
            "skip" if self.timer.phase.is_break() => {
                self.act(Action::Skip);
                // Nothing on screen to undo it from.
                self.undo = None;
            }
            _ => {}
        }
    }

    fn update(&mut self, env: &Env, _tiles: &[TileUse], force: bool) {
        self.configure(env);
        if force && self.ledger_error.is_some() {
            self.load_ledger(env);
        }
        let actions: Vec<Action> = self.actions.borrow_mut().drain(..).collect();
        for action in actions {
            self.act(action);
        }
    }

    fn render(&mut self, ui: &Dashboard, _env: &Env, _tiles: &[TileUse], full: bool) {
        let out = ui.global::<PomodoroView>();
        let now = chrono::Local::now();
        let plan = &self.options.plan;
        let tile = view::tile(&self.timer, plan, now.naive_local(), self.hour24);
        out.set_tone(tile.tone);
        out.set_phase_state(match self.timer.run {
            Run::Running => "RUNNING",
            Run::Paused { .. } => "PAUSED",
            Run::Ready | Run::Idle => "READY",
        }.into());
        out.set_subtitle(tile.subtitle.into());
        out.set_seconds_left(view::seconds_left(self.timer.remaining()) as i32);
        out.set_time(tile.time.into());
        out.set_progress(tile.progress);
        out.set_caption(tile.caption.into());
        out.set_caption_warn(tile.caption_warn);
        out.set_primary(tile.primary.into());
        out.set_can_skip(tile.can_skip);
        out.set_can_reset(tile.can_reset);
        out.set_can_undo(self.undo.is_some());
        out.set_rounds(plan.rounds as i32);
        out.set_round(view::round(&self.timer, plan) as i32);
        out.set_phase(view::phase_name(self.timer.phase).to_uppercase().into());
        out.set_done(self.timer.done.min(plan.rounds) as i32);
        out.set_in_focus(self.timer.phase == engine::Phase::Focus && self.timer.run != Run::Idle);
        let today = now.date_naive();
        let (count, seconds) = self.ledger.on(today);
        out.set_today(view::today(count, seconds).into());
        out.set_status(self.ledger_error.clone().or_else(|| self.save_error.clone()).unwrap_or_default().into());

        let key = (self.ledger_generation, today);
        if full || self.rendered != Some(key) {
            self.rendered = Some(key);
            let week = self.ledger.week(today);
            out.set_week_max(week.iter().copied().max().unwrap_or(0) as i32);
            out.set_week(ModelRc::new(VecModel::from(week.iter().map(|count| *count as i32).collect::<Vec<_>>())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use crate::settings::Settings;
    use serde_json::json;

    const S: Duration = Duration::from_secs(1);

    struct Harness {
        settings: Settings,
        options: Map<String, Value>,
        secrets: MemoryStore,
        dir: PathBuf,
        persist: bool,
        daemon: bool,
        wake: Wake,
    }

    impl Harness {
        fn new(name: &str, options: Value) -> Harness {
            let dir = std::env::temp_dir().join(format!("dwell-pomodoro-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Harness {
                settings: Settings::default(),
                options: options.as_object().unwrap().clone(),
                secrets: MemoryStore::default(),
                dir,
                persist: true,
                daemon: true,
                wake: Wake::new(|| {}),
            }
        }

        fn env(&self) -> Env<'_> {
            Env {
                settings: &self.settings,
                options: &self.options,
                secrets: &self.secrets,
                data_dir: &self.dir,
                persist: self.persist,
                daemon: self.daemon,
                wake: &self.wake,
            }
        }

        /// One beat per second of `seconds`.
        fn beats(&self, widget: &mut Pomodoro, seconds: u64, presence: Presence, visible: bool) -> Vec<Alert> {
            let mut out = Outbox::default();
            for _ in 0..seconds {
                let beat = Beat { awake: S, asleep: Duration::ZERO, presence, dashboard_visible: visible };
                widget.background(&self.env(), &beat, &mut out);
            }
            out.alerts
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Short phases, as in a manual test: 12 s focus, 6 s breaks.
    fn quick() -> Value {
        json!({ "workMinutes": 0.2, "shortBreakMinutes": 0.1, "longBreakMinutes": "0.1", "cyclesUntilLongBreak": 2 })
    }

    #[test]
    fn options_read_the_kotlin_names_and_validation_names_the_fix() {
        let options = Options::parse(json!({ "workMinutes": "50", "enableSound": false, "cyclesUntilLongBreak": 3 }).as_object().unwrap());
        assert_eq!((options.plan.focus, options.plan.rounds, options.sound), (50 * 60 * S, 3, false));
        assert_eq!(Options::parse(&Map::new()).plan.short_break, 5 * 60 * S);

        assert!(validate(json!({ "workMinutes": 25, "enableSound": "true" }).as_object().unwrap()).is_empty());
        let problems = validate(json!({ "workMinutes": 0, "cyclesUntilLongBreak": 2.5, "trayMenu": "yes" }).as_object().unwrap());
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].contains("\"workMinutes\" is 0; use minutes from 0.1 to 180"), "{problems:?}");
        assert!(problems[1].contains("whole number"), "{problems:?}");
        assert!(problems[2].contains("\"trayMenu\" must be true or false"), "{problems:?}");
    }

    #[test]
    fn a_full_cycle_alerts_logs_and_saves() {
        let harness = Harness::new("cycle", quick());
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        let alerts = harness.beats(&mut widget, 12, Presence::Here, false);
        assert_eq!(alerts.len(), 1);
        assert_eq!((alerts[0].title.as_str(), alerts[0].chime), ("Time for a break", Some(Chime::Finish)));
        assert_eq!(widget.ledger.on(chrono::Local::now().date_naive()).0, 1);
        assert!(harness.dir.join(ledger::FILE).exists());

        let alerts = harness.beats(&mut widget, 6, Presence::Here, false);
        assert_eq!((alerts[0].title.as_str(), alerts[0].chime), ("Break's over", Some(Chime::Begin)));
        assert_eq!(widget.timer.run, Run::Ready);
        let saved: Saved = serde_json::from_str(&std::fs::read_to_string(harness.dir.join(STATE_FILE)).unwrap()).unwrap();
        assert_eq!(saved.timer, widget.timer);
    }

    #[test]
    fn locking_mid_focus_pauses_and_says_so_after_unlock() {
        let harness = Harness::new("lock", quick());
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        harness.beats(&mut widget, 2, Presence::Here, false);
        assert!(harness.beats(&mut widget, 20, Presence::Locked, false).is_empty());
        assert_eq!(widget.timer.run, Run::Paused { hold: engine::Hold::Locked });
        let alerts = harness.beats(&mut widget, 1, Presence::Here, false);
        assert_eq!(alerts.len(), 1);
        assert_eq!((alerts[0].title.as_str(), alerts[0].chime), ("Focus is paused", None));
        // Once only, and still paused.
        assert!(harness.beats(&mut widget, 5, Presence::Here, false).is_empty());
        assert_eq!(widget.timer.elapsed, 2 * S + S);
    }

    #[test]
    fn the_idle_dashboard_holds_focus_and_the_notice_waits_until_it_hides() {
        let harness = Harness::new("idle", quick());
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        harness.beats(&mut widget, 1, Presence::Idle, true);
        assert_eq!(widget.timer.run, Run::Paused { hold: engine::Hold::Away });
        // Back at the machine, dashboard still up: the tile already says it.
        assert!(harness.beats(&mut widget, 3, Presence::Here, true).is_empty());
        assert_eq!(harness.beats(&mut widget, 1, Presence::Here, false).len(), 1);
    }

    #[test]
    fn resuming_on_the_tile_cancels_the_notice() {
        let harness = Harness::new("resume", quick());
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        harness.beats(&mut widget, 1, Presence::Idle, true);
        widget.act(Action::Primary);
        assert!(widget.timer.running());
        assert!(harness.beats(&mut widget, 1, Presence::Here, false).is_empty());
    }

    #[test]
    fn quiet_settings_raise_no_alerts_but_still_log() {
        let mut options = quick();
        options["enableSound"] = json!(false);
        options["enableNotifications"] = json!(false);
        let harness = Harness::new("quiet", options);
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        assert!(harness.beats(&mut widget, 20, Presence::Here, false).is_empty());
        assert_eq!(widget.ledger.sessions.len(), 1);
    }

    #[test]
    fn a_restart_mid_focus_comes_back_paused() {
        let harness = Harness::new("restart", quick());
        {
            let mut widget = Pomodoro::new();
            harness.beats(&mut widget, 1, Presence::Here, false);
            widget.tray_action("toggle", &harness.env());
            harness.beats(&mut widget, 2, Presence::Here, false);
        }
        let mut again = Pomodoro::new();
        let alerts = harness.beats(&mut again, 1, Presence::Here, false);
        assert_eq!(again.timer.run, Run::Paused { hold: engine::Hold::Restarted });
        assert_eq!(again.timer.elapsed, 2 * S);
        assert_eq!(alerts[0].title, "Focus is paused");
    }

    #[test]
    fn only_the_daemon_writes_and_a_broken_log_is_left_alone() {
        let mut harness = Harness::new("owner", quick());
        harness.daemon = false;
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        harness.beats(&mut widget, 13, Presence::Here, false);
        drop(widget);
        assert!(!harness.dir.join(STATE_FILE).exists() && !harness.dir.join(ledger::FILE).exists());

        harness.daemon = true;
        std::fs::write(harness.dir.join(ledger::FILE), "{ broken").unwrap();
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.tray_action("toggle", &harness.env());
        harness.beats(&mut widget, 13, Presence::Here, false);
        assert_eq!(widget.ledger.sessions.len(), 1);
        assert!(widget.ledger_error.is_some());
        assert_eq!(std::fs::read_to_string(harness.dir.join(ledger::FILE)).unwrap(), "{ broken");
    }

    #[test]
    fn skip_and_reset_can_be_undone_for_a_moment() {
        let harness = Harness::new("undo", quick());
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        widget.act(Action::Primary);
        harness.beats(&mut widget, 2, Presence::Here, false);
        let before = widget.timer;
        widget.act(Action::Reset);
        assert_eq!(widget.timer.run, Run::Idle);
        widget.act(Action::Undo);
        assert_eq!(widget.timer, before);
        widget.act(Action::Skip);
        widget.undo = widget.undo.map(|(timer, at)| (timer, at - UNDO_WINDOW));
        harness.beats(&mut widget, 1, Presence::Here, false);
        assert!(widget.undo.is_none());
    }

    #[test]
    fn the_tray_offers_the_next_step_and_marks_the_icon() {
        let harness = Harness::new("tray", quick());
        let mut widget = Pomodoro::new();
        harness.beats(&mut widget, 1, Presence::Here, false);
        let idle = widget.tray().unwrap();
        assert_eq!((idle.badge, idle.items[0].id, idle.status.as_str()), (Badge::None, "toggle", ""));
        widget.tray_action("toggle", &harness.env());
        assert_eq!(widget.tray().unwrap().badge, Badge::Active);
        harness.beats(&mut widget, 1, Presence::Locked, false);
        assert_eq!(widget.tray().unwrap().badge, Badge::Attention);
        // Skipping focus from the tray isn't offered: nothing could undo it.
        widget.tray_action("skip", &harness.env());
        assert_eq!(widget.timer.phase, engine::Phase::Focus);
    }
}
