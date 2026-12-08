//! The calendar widget: "what is next, and when" from an ICS feed, readable
//! from across the room, plus a month view with a busy-day heatmap.
//!
//! Settings slice `widgets.calendar` (the Kotlin import's names):
//!
//! | Field | Meaning |
//! |---|---|
//! | `icsUrl` | The feed's address, a secret reference (Google's "Secret address in iCal format", Outlook's published ICS link, `webcal://` works too) |
//! | `provider` | `"ics"` (default) or `"none"` (no feed: the month view shows a plain calendar) |
//! | `refreshInterval` | How often to re-read the feed while the dashboard is open: `"5m"`, `"15m"` (default), `"1h"`, or minutes as a number; at least 5 minutes |
//! | `heatmap` | Tint month days by how much of them is booked (default `true`) |
//! | `weekStart` | `"monday"`, `"sunday"` or `"saturday"`; the Windows setting when absent |
//!
//! Tile options: `variant` only (`agenda`, `month`, `split`).
//!
//! File in the data directory: `calendar-cache.json` (the last good feed,
//! keyed by a fingerprint of the URL, never the URL itself).

mod feed;
mod ics;
mod rrule;
mod series;
mod view;
mod zone;

use super::{Env, FieldKind, SettingField, TileUse, VariantSpec, Wake, Widget, WidgetSpec};
use crate::{CalDay, CalHero, CalNotice, CalRow, CalendarView, Dashboard};
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeDelta, Timelike, Weekday};
use serde_json::{Map, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const SPEC: WidgetSpec = WidgetSpec {
    id: "calendar",
    name: "Calendar",
    available: true,
    // All fluid. Agenda keeps the hero and a few rows; month keeps six
    // readable weeks and the "next" line; split puts both side by side.
    variants: &[
        VariantSpec { id: "agenda", min_cols: 7, min_rows: 6 },
        VariantSpec { id: "month", min_cols: 7, min_rows: 8 },
        VariantSpec { id: "split", min_cols: 14, min_rows: 7 },
    ],
    secret_fields: &["icsUrl"],
    validate: super::accept_any,
    settings: &[
        SettingField {
            key: "provider",
            label: "Calendar",
            kind: FieldKind::Choice(&[("ics", "ICS LINK"), ("none", "NONE")]),
            placeholder: "",
            help: "",
            check: super::any_text,
        },
        SettingField {
            key: "icsUrl",
            label: "Calendar link",
            kind: FieldKind::Secret,
            placeholder: "Paste the https:// ICS link",
            help: "Google Calendar › Settings › your calendar › Secret address in iCal format. Other calendars: their ICS or webcal link.",
            check: check_link,
        },
    ],
};

/// The same refusals the feed gives later (not a web link, plain http),
/// said before the link is saved.
fn check_link(link: &str) -> Result<(), String> {
    feed::normalize(link).map(|_| ()).map_err(|failure| match failure.message() {
        feed::INSECURE => format!("{}. Use the https:// address; most calendars serve the same link over https://", feed::INSECURE),
        other => other.to_string(),
    })
}

const DEFAULT_REFRESH: Duration = Duration::from_secs(15 * 60);
const MIN_REFRESH: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(2 * 60);
/// Agenda look-ahead; also how far the month's "next" line can reach.
const AHEAD_DAYS: i64 = 60;
/// Rows prepared for the agenda; the tile shows what fits.
const MAX_ROWS: usize = 40;

const ACTION_RETRY: i32 = 1;
const ACTION_SETTINGS: i32 = 2;

#[derive(Clone, Debug, PartialEq)]
enum Provider {
    Ics,
    None,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Options {
    provider: Provider,
    refresh: Duration,
    heatmap: bool,
    week_start: Option<Weekday>,
}

impl Options {
    fn parse(slice: &Map<String, Value>) -> Options {
        let text = |key: &str| slice.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        Options {
            provider: match text("provider").map(str::to_ascii_lowercase).as_deref() {
                None | Some("ics") => Provider::Ics,
                Some("none") => Provider::None,
                Some(other) => Provider::Unknown(other.to_string()),
            },
            refresh: slice.get("refreshInterval").and_then(parse_interval).unwrap_or(DEFAULT_REFRESH).max(MIN_REFRESH),
            heatmap: slice.get("heatmap").and_then(Value::as_bool).unwrap_or(true),
            week_start: text("weekStart").and_then(|day| match day.to_ascii_lowercase().get(..3) {
                Some("mon") => Some(Weekday::Mon),
                Some("sun") => Some(Weekday::Sun),
                Some("sat") => Some(Weekday::Sat),
                _ => None,
            }),
        }
    }
}

/// `"15m"`, `"1h"`, `"90 min"`, or a number of minutes.
fn parse_interval(value: &Value) -> Option<Duration> {
    if let Some(minutes) = value.as_u64() {
        return Some(Duration::from_secs(minutes.min(24 * 60) * 60));
    }
    let text = value.as_str()?.trim().to_ascii_lowercase();
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    let number: u64 = digits.parse().ok()?;
    let minutes = match text[digits.len()..].trim() {
        "" | "m" | "min" | "mins" | "minutes" => number,
        "h" | "hr" | "hour" | "hours" => number * 60,
        _ => return None,
    };
    Some(Duration::from_secs(minutes.min(24 * 60) * 60))
}

/// A state that replaces the tile's body with an explanation and a way out.
#[derive(Clone, Debug, PartialEq)]
enum Blocker {
    /// No feed configured; `none` when the user chose `"provider": "none"`.
    NoUrl { dev: bool, none: bool },
    UrlUnreadable(String),
    UnknownProvider(String),
    /// The link is wrong and nothing older is on screen.
    Rejected(String),
    /// Offline with nothing to show yet.
    Unreachable(String),
}

enum Event {
    Fetched { epoch: u64, result: Result<(ics::Calendar, String), feed::Failure> },
}

enum Action {
    Retry,
}

pub struct Calendar {
    seen: Option<Map<String, Value>>,
    options: Options,
    /// (URL, fingerprint) of the configured feed.
    source: Option<(String, String)>,
    blocker: Option<Blocker>,
    calendar: Option<ics::Calendar>,
    fetched_at: Option<SystemTime>,
    next_fetch: Option<Instant>,
    fetching: bool,
    /// Bumped on every reconfiguration; answers for older ones are dropped.
    epoch: u64,
    /// The last refresh failed; what is on screen is older.
    stale: Option<feed::Failure>,
    /// Occurrences for the day they were expanded on, in local time.
    expanded: Option<(NaiveDate, u64, Vec<view::Item>, series::Caveats)>,
    week_start: Weekday,
    local: zone::Zone,
    actions: Rc<RefCell<Vec<Action>>>,
    inbox: Arc<Mutex<Vec<Event>>>,
    http: Arc<dyn feed::Http>,
    /// Bumped whenever the events may have changed.
    generation: u64,
    rendered: Option<RenderKey>,
}

#[derive(Clone, PartialEq)]
struct RenderKey {
    generation: u64,
    minute: NaiveDateTime,
    hour24: bool,
    week_start: Weekday,
    heatmap: bool,
    variants: Vec<&'static str>,
}

impl Calendar {
    pub fn new() -> Calendar {
        Calendar::with(Arc::new(feed::Ureq::new()), zone::Zone::System)
    }

    fn with(http: Arc<dyn feed::Http>, local: zone::Zone) -> Calendar {
        Calendar {
            seen: None,
            options: Options::parse(&Map::new()),
            source: None,
            blocker: None,
            calendar: None,
            fetched_at: None,
            next_fetch: None,
            fetching: false,
            epoch: 0,
            stale: None,
            expanded: None,
            week_start: Weekday::Mon,
            local,
            actions: Rc::new(RefCell::new(Vec::new())),
            inbox: Arc::new(Mutex::new(Vec::new())),
            http,
            generation: 0,
            rendered: None,
        }
    }

    fn changed(&mut self) {
        self.generation += 1;
    }

    /// Starts over from the settings slice.
    fn configure(&mut self, env: &Env) {
        self.seen = Some(env.options.clone());
        self.options = Options::parse(env.options);
        self.week_start = self.options.week_start.unwrap_or_else(system_week_start);
        self.epoch += 1;
        self.fetching = false;
        self.next_fetch = None;
        self.stale = None;
        self.changed();
        let previous = self.source.take();
        self.connect(env);
        // A different feed (or none): drop what belonged to the old one.
        if self.source.as_ref().map(|(_, print)| print) != previous.as_ref().map(|(_, print)| print) {
            self.calendar = None;
            self.fetched_at = None;
            self.expanded = None;
            if let Some((_, print)) = self.source.clone() {
                self.restore_cache(env, &print);
            }
        }
    }

    /// Resolves the URL secret; sets `source` or a blocker.
    fn connect(&mut self, env: &Env) {
        self.blocker = None;
        self.source = None;
        match &self.options.provider {
            Provider::Unknown(name) => {
                self.blocker = Some(Blocker::UnknownProvider(name.clone()));
                return;
            }
            Provider::None => {
                self.blocker = Some(Blocker::NoUrl { dev: false, none: true });
                return;
            }
            Provider::Ics => {}
        }
        let url = match env.options.get("icsUrl") {
            None => Ok(None),
            Some(value) => crate::secrets::resolve(env.secrets, value),
        };
        match url {
            Ok(Some(url)) if !url.trim().is_empty() => match feed::normalize(&url) {
                Ok(_) => self.source = Some((url.trim().to_string(), feed::fingerprint(&url))),
                Err(failure) => self.blocker = Some(Blocker::Rejected(failure.message().to_string())),
            },
            Ok(_) => {
                // Only a stored reference is unreadable in --dev; a missing
                // field is missing everywhere.
                let reference = env.options.get("icsUrl").is_some_and(|value| crate::secrets::referenced_id(value).is_some());
                self.blocker = Some(Blocker::NoUrl { dev: !env.persist && reference, none: false });
            }
            Err(error) => self.blocker = Some(Blocker::UrlUnreadable(error)),
        }
    }

    fn restore_cache(&mut self, env: &Env, print: &str) {
        if let Some(cache) = feed::load_cache(env.data_dir, print) {
            self.calendar = Some(ics::parse(cache.ics.as_bytes()));
            self.fetched_at = Some(cache.fetched_at);
            self.changed();
        }
    }

    fn fetch(&mut self, env: &Env) {
        let Some((url, _)) = &self.source else {
            return;
        };
        self.fetching = true;
        let (http, url, epoch, inbox, wake) = (self.http.clone(), url.clone(), self.epoch, self.inbox.clone(), env.wake.clone());
        std::thread::spawn(move || {
            let result = feed::fetch(http.as_ref(), &url).map(|bytes| {
                // Parsed here so a large feed never stalls the UI thread.
                let text = ics::unfold(&bytes).join("\n");
                (ics::parse(text.as_bytes()), text)
            });
            if let Ok(mut events) = inbox.lock() {
                events.push(Event::Fetched { epoch, result });
            }
            wake.wake();
        });
    }

    fn collect(&mut self, env: &Env) {
        let events: Vec<Event> = self.inbox.lock().map(|mut events| events.drain(..).collect()).unwrap_or_default();
        for Event::Fetched { epoch, result } in events {
            if epoch != self.epoch {
                continue;
            }
            self.fetching = false;
            match result {
                Ok((calendar, text)) => {
                    self.calendar = Some(calendar);
                    self.fetched_at = Some(SystemTime::now());
                    self.stale = None;
                    self.blocker = None;
                    self.next_fetch = Some(Instant::now() + self.options.refresh);
                    if let (true, Some((_, print))) = (env.persist, &self.source) {
                        feed::save_cache(env.data_dir, &feed::Cache { source: print.clone(), fetched_at: SystemTime::now(), ics: text });
                    }
                }
                Err(failure) => {
                    let retry = match failure {
                        feed::Failure::Rejected(_) => self.options.refresh,
                        feed::Failure::Offline(_) => RETRY,
                    };
                    self.next_fetch = Some(Instant::now() + retry);
                    if self.calendar.is_some() {
                        self.stale = Some(failure);
                    } else {
                        self.blocker = Some(match failure {
                            feed::Failure::Rejected(message) => Blocker::Rejected(message),
                            feed::Failure::Offline(message) => Blocker::Unreachable(message),
                        });
                    }
                }
            }
            self.changed();
        }
    }

    /// Ctrl+R and the Retry buttons: read the secret again and fetch now,
    /// keeping whatever is on screen.
    fn retry(&mut self, env: &Env) {
        self.connect(env);
        self.stale = None;
        self.next_fetch = None;
        self.changed();
    }

    /// Re-expands once a day or when the feed changed.
    fn expand(&mut self, today: NaiveDate) {
        let Some(calendar) = &self.calendar else {
            self.expanded = None;
            return;
        };
        if self.expanded.as_ref().is_some_and(|(day, generation, _, _)| *day == today && *generation == self.generation) {
            return;
        }
        let first = today.with_day(1).unwrap_or(today);
        let from = first - TimeDelta::days(7);
        let to = (today + TimeDelta::days(AHEAD_DAYS + 1)).max(first + TimeDelta::days(45));
        let expanded = series::expand(calendar, from, to, &self.local);
        let items = view::localize(&expanded.occurrences, &self.local);
        self.expanded = Some((today, self.generation, items, expanded.caveats));
    }

    fn blocked_fetching(&self) -> bool {
        matches!(self.blocker, Some(Blocker::NoUrl { .. } | Blocker::UrlUnreadable(_) | Blocker::UnknownProvider(_)))
    }
}

/// Windows' "first day of week" (Settings > Time & language > Region).
#[cfg(windows)]
fn system_week_start() -> Weekday {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key: Vec<u16> = "Control Panel\\International\0".encode_utf16().collect();
    let value: Vec<u16> = "iFirstDayOfWeek\0".encode_utf16().collect();
    let mut buffer = [0u16; 8];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size)
    };
    // "0" is Monday ... "6" is Sunday.
    match (status, buffer[0]) {
        (0, digit @ 0x30..=0x36) => Weekday::try_from((digit - 0x30) as u8).unwrap_or(Weekday::Mon),
        _ => Weekday::Mon,
    }
}

#[cfg(not(windows))]
fn system_week_start() -> Weekday {
    Weekday::Mon
}

impl Widget for Calendar {
    fn spec(&self) -> &'static WidgetSpec {
        &SPEC
    }

    fn attach(&mut self, ui: &Dashboard, wake: &Wake) {
        let (actions, wake) = (self.actions.clone(), wake.clone());
        ui.global::<CalendarView>().on_act(move |action| {
            if action == ACTION_RETRY {
                actions.borrow_mut().push(Action::Retry);
                wake.wake();
            }
        });
    }

    fn secrets_changed(&mut self) {
        // Forces `update` to read the secret again.
        self.seen = None;
    }

    fn update(&mut self, env: &Env, _tiles: &[TileUse], force: bool) {
        if self.seen.as_ref() != Some(env.options) {
            self.configure(env);
        } else if force {
            self.retry(env);
        }
        self.collect(env);
        let actions: Vec<Action> = self.actions.borrow_mut().drain(..).collect();
        for Action::Retry in actions {
            self.retry(env);
        }
        let due = self.next_fetch.is_none_or(|at| Instant::now() >= at);
        if self.source.is_some() && !self.fetching && !self.blocked_fetching() && due {
            self.fetch(env);
        }
    }

    fn render(&mut self, ui: &Dashboard, env: &Env, tiles: &[TileUse], full: bool) {
        let now = chrono::Local::now().naive_local();
        let today = now.date();
        self.expand(today);
        let out = ui.global::<CalendarView>();
        let grid_only = matches!(self.blocker, Some(Blocker::NoUrl { none: true, .. }));
        let loaded = self.expanded.is_some();
        let (items, caveats) = match &self.expanded {
            Some((_, _, items, caveats)) => (items.as_slice(), caveats.clone()),
            None => (&[][..], series::Caveats::default()),
        };

        let key = RenderKey {
            generation: self.generation,
            minute: now.with_second(0).and_then(|at| at.with_nanosecond(0)).unwrap_or(now),
            hour24: env.settings.clock.hour24,
            week_start: self.week_start,
            heatmap: self.options.heatmap,
            variants: tiles.iter().map(|tile| tile.variant.id).collect(),
        };
        if !full && self.rendered.as_ref() == Some(&key) {
            return;
        }
        self.rendered = Some(key);

        let agenda = view::agenda(items, now, env.settings.clock.hour24, MAX_ROWS);
        let empty = agenda.hero.is_none() && agenda.rows.is_empty();
        let state = match &self.blocker {
            Some(_) => STATE_NOTICE,
            None if !loaded => STATE_LOADING,
            None if empty => STATE_EMPTY,
            None => STATE_EVENTS,
        };
        out.set_state(state);
        out.set_grid_only(grid_only);
        out.set_notice(self.blocker.as_ref().map(notice).unwrap_or_default());
        out.set_subtitle(
            match state {
                _ if grid_only => today.format("%a %-d %b").to_string().to_uppercase(),
                STATE_NOTICE => "NEEDS ATTENTION".to_string(),
                STATE_LOADING => "LOADING".to_string(),
                _ => view::subtitle(today, agenda.left_today),
            }
            .into(),
        );
        out.set_dot(match (&self.blocker, &self.stale) {
            (Some(_), _) => 2,
            (None, Some(_)) => 1,
            _ => 0,
        });
        out.set_empty_title("Nothing coming up".into());
        out.set_empty_body(format!("No events in the next {AHEAD_DAYS} days.").into());
        let (status, action) = match (&self.stale, self.fetched_at.and_then(|at| at.elapsed().ok())) {
            (Some(failure), age) => {
                let age = age.map_or("the last copy".to_string(), |age| format!("events from {}", view::age(age)));
                let action = if matches!(failure, feed::Failure::Rejected(_)) { ACTION_SETTINGS } else { ACTION_RETRY };
                (format!("{} · showing {age}", failure.message()), action)
            }
            _ => (String::new(), 0),
        };
        out.set_status(status.into());
        out.set_status_action(action);
        out.set_caveat(view::caveat(&caveats).into());

        let slint_hero = |hero: view::Hero| CalHero { label: hero.label.into(), tone: hero.tone as i32, title: hero.title.into(), detail: hero.detail.into() };
        out.set_has_hero(agenda.hero.is_some());
        out.set_hero(agenda.hero.map(slint_hero).unwrap_or_default());
        out.set_has_next(agenda.next.is_some());
        out.set_next(agenda.next.map(slint_hero).unwrap_or_default());
        let wants = |id: &str| tiles.iter().any(|tile| tile.variant.id == id);
        if wants("agenda") || wants("split") {
            let rows: Vec<CalRow> = agenda
                .rows
                .into_iter()
                .map(|row| CalRow {
                    kind: row.kind as i32,
                    time: row.time.into(),
                    title: row.title.into(),
                    meta: row.meta.into(),
                    tone: row.tone as i32,
                    rest: row.rest as i32,
                })
                .collect();
            out.set_events(rows.iter().filter(|row| row.kind == 0).count() as i32);
            out.set_rows(ModelRc::new(VecModel::from(rows)));
        }
        if wants("month") || wants("split") {
            let month = view::month(items, today, self.week_start, self.options.heatmap);
            out.set_month_title(month.title.into());
            out.set_weekdays(ModelRc::new(VecModel::from(month.weekdays.into_iter().map(SharedString::from).collect::<Vec<_>>())));
            let days: Vec<CalDay> = month
                .cells
                .into_iter()
                .map(|cell| CalDay {
                    day: cell.day.to_string().into(),
                    in_month: cell.in_month,
                    today: cell.today,
                    past: cell.past,
                    heat: cell.heat,
                    dots: cell.dots as i32,
                })
                .collect();
            out.set_days(ModelRc::new(VecModel::from(days)));
        }
    }
}

const STATE_EVENTS: i32 = 0;
const STATE_LOADING: i32 = 1;
const STATE_NOTICE: i32 = 2;
const STATE_EMPTY: i32 = 3;

fn notice(blocker: &Blocker) -> CalNotice {
    let settings = "Open settings";
    let where_ = "Settings › Calendar link";
    let (title, body, action, action_id, second, second_id) = match blocker {
        Blocker::NoUrl { dev: true, .. } => (
            "Connect a calendar",
            "--dev runs don't read Windows Credential Manager, so the calendar link isn't available here. Run Dwell normally to see your events."
                .to_string(),
            "",
            0,
            "",
            0,
        ),
        Blocker::NoUrl { none: true, .. } => (
            "No calendar connected",
            format!("\"provider\" is \"none\", so there are no events to list. Paste an ICS link into {where_} and pick ICS link to see what's next."),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::NoUrl { .. } => (
            "Connect a calendar",
            format!(
                "Paste your calendar's ICS link into {where_} (Google Calendar › Settings › your calendar › \"Secret address in iCal format\"). Dwell keeps it in Windows Credential Manager, not in settings.json."
            ),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::UrlUnreadable(error) => (
            "Can't read the calendar link",
            format!("Windows Credential Manager said: {error}. Paste the link into Settings again."),
            settings,
            ACTION_SETTINGS,
            "Retry",
            ACTION_RETRY,
        ),
        Blocker::UnknownProvider(name) => (
            "Unknown calendar source",
            format!("\"provider\" is \"{name}\". Pick ICS link or None in Settings."),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::Rejected(message) if message == feed::INSECURE => (
            "The calendar link isn't encrypted",
            format!(
                "{message}. Use the https:// address instead (most calendars serve the same link over https://; webcal:// works too) in {where_}."
            ),
            settings,
            ACTION_SETTINGS,
            "",
            0,
        ),
        Blocker::Rejected(message) => (
            "The calendar link doesn't work",
            format!(
                "{message}. The link may have been reset or mistyped; copy it again from your calendar's settings into {where_}."
            ),
            settings,
            ACTION_SETTINGS,
            "Retry",
            ACTION_RETRY,
        ),
        Blocker::Unreachable(message) => {
            ("Can't reach your calendar", format!("{message}. Dwell tries again every two minutes while the dashboard is open."), "Retry", ACTION_RETRY, "", 0)
        }
    };
    CalNotice { title: title.into(), body: body.into(), action: action.into(), action_id, second: second.into(), second_id }
}

#[cfg(test)]
mod tests {
    use super::feed::tests::Script;
    use super::feed::Transport;
    use super::*;
    use crate::secrets::MemoryStore;
    use crate::settings::Settings;
    use serde_json::json;

    const URL: &str = "https://calendar.example.invalid/private-made-up-token/basic.ics";
    const FEED: &str = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20991201T090000Z\r\nSUMMARY:Made-up review\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    struct Harness {
        settings: Settings,
        options: Map<String, Value>,
        secrets: MemoryStore,
        dir: std::path::PathBuf,
        persist: bool,
        wake: Wake,
    }

    impl Harness {
        fn new(name: &str, options: Value) -> Harness {
            let dir = std::env::temp_dir().join(format!("dwell-calendar-widget-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Harness {
                settings: Settings::default(),
                options: options.as_object().unwrap().clone(),
                secrets: MemoryStore::default(),
                dir,
                persist: true,
                wake: Wake::new(|| {}),
            }
        }

        fn with_url(name: &str) -> Harness {
            let harness = Harness::new(name, json!({ "provider": "ics", "icsUrl": { "secret": "calendar.icsUrl" } }));
            crate::secrets::SecretStore::set(&harness.secrets, "calendar.icsUrl", URL).unwrap();
            harness
        }

        fn env(&self) -> Env<'_> {
            Env {
                settings: &self.settings,
                options: &self.options,
                secrets: &self.secrets,
                data_dir: &self.dir,
                persist: self.persist,
                daemon: true,
                wake: &self.wake,
            }
        }

        fn settle(&self, widget: &mut Calendar) {
            for _ in 0..400 {
                widget.update(&self.env(), &[], false);
                if !widget.fetching && widget.inbox.lock().unwrap().is_empty() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("the fetch never finished");
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn scripted(replies: Vec<Result<(u16, &str), Transport>>) -> (Calendar, Arc<Script>) {
        let script = Arc::new(Script::new(replies));
        (Calendar::with(script.clone(), zone::Zone::Fixed(0)), script)
    }

    #[test]
    fn options_read_the_kotlin_names() {
        let options = Options::parse(json!({ "provider": "ics", "refreshInterval": "1h", "heatmap": false, "weekStart": "Sunday" }).as_object().unwrap());
        assert_eq!(options, Options { provider: Provider::Ics, refresh: Duration::from_secs(3600), heatmap: false, week_start: Some(Weekday::Sun) });
        let fallback = Options::parse(json!({ "refreshInterval": "1m", "weekStart": "someday" }).as_object().unwrap());
        assert_eq!((fallback.refresh, fallback.heatmap, fallback.week_start), (MIN_REFRESH, true, None));
        assert_eq!(Options::parse(json!({ "refreshInterval": 30 }).as_object().unwrap()).refresh, Duration::from_secs(1800));
        assert_eq!(Options::parse(json!({ "refreshInterval": "soon" }).as_object().unwrap()).refresh, DEFAULT_REFRESH);
        assert_eq!(Options::parse(json!({ "provider": "google" }).as_object().unwrap()).provider, Provider::Unknown("google".into()));
    }

    #[test]
    fn without_a_link_it_explains_and_never_fetches() {
        let harness = Harness::new("no-url", json!({}));
        let (mut widget, script) = scripted(vec![]);
        harness.settle(&mut widget);
        assert_eq!(widget.blocker, Some(Blocker::NoUrl { dev: false, none: false }));
        assert!(script.asked.lock().unwrap().is_empty());
        assert!(notice(&Blocker::NoUrl { dev: false, none: false }).body.contains("Calendar link"));
        assert!(notice(&Blocker::NoUrl { dev: true, none: false }).body.contains("--dev"));
    }

    #[test]
    fn fetches_parses_and_caches_without_the_url() {
        let harness = Harness::with_url("fetch");
        let (mut widget, _) = scripted(vec![Ok((200, FEED))]);
        harness.settle(&mut widget);
        assert!(widget.blocker.is_none() && widget.stale.is_none());
        assert_eq!(widget.calendar.as_ref().unwrap().events.len(), 1);
        let written = std::fs::read_to_string(harness.dir.join(feed::CACHE_FILE)).unwrap();
        assert!(written.contains("Made-up review"));
        assert!(!written.contains("example.invalid") && !written.contains("private-made-up-token"));

        // A new instance shows the cache at once, then keeps it when offline.
        let (mut again, _) = scripted(vec![Err(Transport::Unreachable)]);
        again.configure(&harness.env());
        assert!(again.calendar.is_some());
        harness.settle(&mut again);
        assert!(again.blocker.is_none());
        assert!(matches!(again.stale, Some(feed::Failure::Offline(_))));
    }

    #[test]
    fn dev_runs_write_no_cache() {
        let mut harness = Harness::with_url("dev");
        harness.persist = false;
        let (mut widget, _) = scripted(vec![Ok((200, FEED))]);
        harness.settle(&mut widget);
        assert!(widget.calendar.is_some());
        assert!(!harness.dir.join(feed::CACHE_FILE).exists());
    }

    #[test]
    fn failures_without_data_block_and_with_data_go_to_the_footer() {
        let harness = Harness::with_url("fail");
        let (mut widget, _) = scripted(vec![Ok((404, ""))]);
        harness.settle(&mut widget);
        assert!(matches!(&widget.blocker, Some(Blocker::Rejected(message)) if message.contains("404")));
        let (mut offline, _) = scripted(vec![Err(Transport::Timeout)]);
        harness.settle(&mut offline);
        assert!(matches!(offline.blocker, Some(Blocker::Unreachable(_))));

        let (mut cached, _) = scripted(vec![Ok((200, FEED)), Ok((410, ""))]);
        harness.settle(&mut cached);
        cached.next_fetch = None;
        harness.settle(&mut cached);
        assert!(cached.blocker.is_none());
        assert!(matches!(cached.stale, Some(feed::Failure::Rejected(_))));
    }

    #[test]
    fn a_bad_scheme_is_refused_before_any_request() {
        let harness = Harness::new("scheme", json!({ "icsUrl": "file:///C:/Users/someone/cal.ics" }));
        let (mut widget, script) = scripted(vec![]);
        harness.settle(&mut widget);
        assert!(matches!(widget.blocker, Some(Blocker::Rejected(_))));
        assert!(script.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_plain_http_link_is_refused_and_explained_without_the_link() {
        let harness = Harness::new("http", json!({ "icsUrl": "http://calendar.example.invalid/private-made-up-token/basic.ics" }));
        let (mut widget, script) = scripted(vec![]);
        harness.settle(&mut widget);
        assert_eq!(widget.blocker, Some(Blocker::Rejected(feed::INSECURE.into())));
        assert!(script.asked.lock().unwrap().is_empty());
        let shown = notice(widget.blocker.as_ref().unwrap());
        assert_eq!(shown.action_id, ACTION_SETTINGS);
        assert!(shown.body.contains("https://") && shown.body.contains("Calendar link"));
        assert!(!shown.title.contains("example.invalid") && !shown.body.contains("example.invalid") && !shown.body.contains("token"));
    }

    #[test]
    fn a_new_link_drops_the_old_feed_and_retry_refetches() {
        let mut harness = Harness::with_url("relink");
        let (mut widget, script) = scripted(vec![Ok((200, FEED)), Ok((200, FEED)), Ok((200, FEED))]);
        harness.settle(&mut widget);
        widget.actions.borrow_mut().push(Action::Retry);
        harness.settle(&mut widget);
        assert_eq!(script.asked.lock().unwrap().len(), 2);
        harness.options.insert("icsUrl".into(), json!("https://calendar.example.invalid/other.ics"));
        widget.update(&harness.env(), &[], false);
        assert!(widget.calendar.is_none(), "the old feed's events must not show under a new link");
        harness.settle(&mut widget);
        assert!(widget.calendar.is_some());
    }

    #[test]
    fn notices_name_the_fix_and_never_the_link() {
        let rejected = notice(&Blocker::Rejected("The calendar server doesn't know this link (HTTP 404)".into()));
        assert_eq!((rejected.action_id, rejected.second_id), (ACTION_SETTINGS, ACTION_RETRY));
        assert!(rejected.body.contains("Calendar link"));
        assert_eq!(notice(&Blocker::Unreachable("x".into())).action_id, ACTION_RETRY);
    }
}
