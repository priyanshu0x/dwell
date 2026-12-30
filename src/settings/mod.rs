//! Dwell's settings: the model, its validation, and the resolved `Config`
//! the app runs on. Storage is in `store`, the one-time import from the
//! Kotlin app in `migrate`.

pub mod form;
pub mod migrate;
pub mod store;

use crate::layout::{self, Entry};
use crate::schedule::{self, Rule, RuleSpec};
use crate::secrets::{self, SecretStore};
use crate::widgets;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Bumped when a change can't be read by older builds; newer files are
/// refused rather than half-understood.
pub const CURRENT_VERSION: u32 = 1;
pub const DEFAULT_LAYOUT: &str = "sidecar";
const IDLE_RANGE: std::ops::RangeInclusive<u64> = 30..=240 * 60;

/// Unknown fields are ignored and missing ones take their defaults, so a
/// hand-edited file only needs what it changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub version: u32,
    /// Shared by every widget that needs a place (weather, time zone label).
    pub location: Location,
    /// Shared by every widget that shows a temperature, speed or distance.
    pub units: Units,
    pub clock: Clock,
    pub idle: Idle,
    pub tray_icon: bool,
    pub show_shortcut: String,
    pub right_click_hides: bool,
    pub theme: Theme,
    #[serde(skip_serializing_if = "DesktopStyle::is_classic")]
    pub desktop_style: DesktopStyle,
    /// The layout last chosen by hand (or imported / defaulted).
    pub active_layout: String,
    /// When `active_layout` was chosen by hand; a schedule rule takes over
    /// at its next boundary after this. Local time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_since: Option<NaiveDateTime>,
    /// User layouts; one with a built-in's id replaces that built-in.
    pub layouts: Vec<layout::Layout>,
    pub schedule: Vec<RuleSpec>,
    /// Per-widget options that are not per-tile, keyed by widget id.
    pub widgets: Map<String, Value>,
    /// Where custom widgets live and which versions the user allowed to run.
    #[serde(skip_serializing_if = "CustomWidgets::is_empty")]
    pub custom_widgets: CustomWidgets,
    /// Self-update from GitHub releases (docs/updates.md).
    #[serde(skip_serializing_if = "Updates::is_default")]
    pub updates: Updates,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Updates {
    /// Look for a new release about once a day.
    pub auto_check: bool,
    /// Offer pre-releases too.
    pub prerelease: bool,
    /// Install a found update without the click (still never while the
    /// dashboard is up, a focus round runs or a fullscreen app has the screen).
    pub auto_install: bool,
}

impl Default for Updates {
    fn default() -> Self {
        // Installing by itself is the default (owner decision 2026-12-08):
        // a file without the field gets it too.
        Updates { auto_check: true, prerelease: false, auto_install: true }
    }
}

impl Updates {
    pub fn is_default(&self) -> bool {
        *self == Updates::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomWidgets {
    /// The widgets folder; `widgets` in the data directory when absent.
    /// Absolute (`%VARIABLES%` expanded) or relative to the data directory,
    /// so it can be a git checkout or a synced folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Widget id -> fingerprint of the files the user allowed to run. Any
    /// change in the folder changes the fingerprint, so Dwell asks again.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub approved: BTreeMap<String, String>,
}

impl CustomWidgets {
    pub fn is_empty(&self) -> bool {
        self.folder.is_none() && self.approved.is_empty()
    }
}

/// Empty until the user sets it: widgets that need a place say so rather
/// than guess one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Location {
    pub city: String,
}

/// Metric: °C, km/h, km. Imperial: °F, mph, miles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Units {
    #[default]
    Metric,
    Imperial,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Clock {
    pub hour24: bool,
    pub seconds: bool,
    pub date: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Idle {
    pub timeout_seconds: u64,
    /// Don't auto-open over a fullscreen app (video, game, presentation).
    pub suppress_when_fullscreen: bool,
}

/// Separate from the legacy theme so older builds can still read the file.
/// Only the four-tile desktop arrangement uses this preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopStyle {
    #[default]
    Classic,
    Playful,
    PlayfulDay,
    PlayfulNight,
}

impl DesktopStyle {
    pub fn is_classic(&self) -> bool {
        *self == Self::Classic
    }

    pub fn night(self, local_hour: u32) -> bool {
        match self {
            Self::PlayfulDay => false,
            Self::PlayfulNight => true,
            _ => !(6..18).contains(&local_hour),
        }
    }
}

#[test]
fn desktop_lighting_uses_local_clock_unless_pinned() {
    use DesktopStyle::*;
    for hour in 0..24 {
        assert_eq!(Playful.night(hour), hour < 6 || hour >= 18);
        assert!(!PlayfulDay.night(hour));
        assert!(PlayfulNight.night(hour));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: CURRENT_VERSION,
            location: Location::default(),
            units: Units::Metric,
            clock: Clock::default(),
            idle: Idle::default(),
            tray_icon: true,
            show_shortcut: crate::hotkey::DEFAULT.into(),
            right_click_hides: true,
            theme: Theme::Dark,
            desktop_style: DesktopStyle::Classic,
            active_layout: DEFAULT_LAYOUT.to_string(),
            active_since: None,
            layouts: Vec::new(),
            schedule: Vec::new(),
            widgets: Map::new(),
            custom_widgets: CustomWidgets::default(),
            updates: Updates::default(),
        }
    }
}

impl Default for Clock {
    fn default() -> Self {
        Clock { hour24: true, seconds: false, date: true }
    }
}

impl Default for Idle {
    fn default() -> Self {
        Idle { timeout_seconds: 5 * 60, suppress_when_fullscreen: true }
    }
}

impl Settings {
    /// A widget's settings slice; empty when the file has none.
    pub fn widget_options(&self, id: &str) -> &Map<String, Value> {
        static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
        self.widgets.get(id).and_then(Value::as_object).unwrap_or_else(|| EMPTY.get_or_init(Map::new))
    }
}

/// Settings that passed validation, with the layout catalog and parsed
/// schedule the app needs every tick.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub settings: Settings,
    pub layouts: Vec<Entry>,
    pub rules: Vec<Rule>,
}

impl Config {
    pub fn validate(settings: Settings) -> Result<Config, Vec<String>> {
        let mut problems = Vec::new();
        if settings.version > CURRENT_VERSION {
            problems.push(format!(
                "\"version\" is {}, written by a newer Dwell; this build reads version {CURRENT_VERSION}",
                settings.version
            ));
        }
        match crate::hotkey::Chord::parse(&settings.show_shortcut) {
            Err(error) => problems.push(format!("showShortcut: {error}")),
            Ok(None) if !settings.tray_icon => problems.push("Keep the tray icon enabled when the shortcut is off.".into()),
            _ => {}
        }
        if !IDLE_RANGE.contains(&settings.idle.timeout_seconds) {
            problems.push(format!(
                "\"idle.timeoutSeconds\" is {}; use {} to {}",
                settings.idle.timeout_seconds,
                IDLE_RANGE.start(),
                IDLE_RANGE.end()
            ));
        }
        for (index, layout) in settings.layouts.iter().enumerate() {
            if settings.layouts[..index].iter().any(|earlier| earlier.id == layout.id) {
                problems.push(format!("two layouts have the id \"{}\"", layout.id));
            }
            problems.extend(layout::validate(layout));
        }
        let layouts = layout::catalog(&settings.layouts);
        let known = |id: &str| layouts.iter().any(|entry| entry.layout.id == id);
        for layout in &settings.layouts {
            match layout.fallback.as_deref() {
                Some(id) if id == layout.id => problems.push(format!("layout \"{id}\": \"fallback\" names itself; name a simpler layout")),
                Some(id) if !known(id) => {
                    problems.push(format!("layout \"{}\": \"fallback\" names \"{id}\", which is not a layout", layout.id))
                }
                _ => {}
            }
        }
        if !known(&settings.active_layout) {
            problems.push(format!("\"activeLayout\" names \"{}\", which is not a layout", settings.active_layout));
        }
        let mut rules = Vec::new();
        for (index, spec) in settings.schedule.iter().enumerate() {
            match Rule::parse(spec) {
                Ok(rule) if known(&rule.layout) => rules.push(rule),
                Ok(rule) => problems.push(format!("schedule rule {}: \"{}\" is not a layout", index + 1, rule.layout)),
                Err(problem) => problems.push(format!("schedule rule {}: {problem}", index + 1)),
            }
        }
        for (id, slice) in &settings.widgets {
            match (slice.as_object(), widgets::spec(id)) {
                (None, _) => problems.push(format!("\"widgets.{id}\" must be an object")),
                (Some(slice), Some(spec)) => {
                    problems.extend((spec.validate)(slice).into_iter().map(|problem| format!("\"widgets.{id}\": {problem}")))
                }
                (Some(_), None) => {}
            }
        }
        if problems.is_empty() {
            Ok(Config { settings, layouts, rules })
        } else {
            Err(problems)
        }
    }

    pub fn layout(&self, id: &str) -> Option<&Entry> {
        self.layouts.iter().find(|entry| entry.layout.id == id)
    }

    /// The id of the layout to show at `now`.
    pub fn resolve(&self, now: NaiveDateTime) -> &str {
        schedule::resolve(&self.rules, &self.settings.active_layout, self.settings.active_since, now)
    }
}

impl Default for Config {
    fn default() -> Self {
        Config::validate(Settings::default()).expect("default settings are valid")
    }
}

/// A secret typed into settings.json as plain text.
#[derive(Debug, PartialEq)]
pub struct PlainSecret {
    pub widget: String,
    pub field: String,
    /// The secret-store id it is moved to.
    pub id: String,
}

pub fn secret_id(widget: &str, field: &str) -> String {
    format!("{widget}.{field}")
}

/// Plain-text values in fields widgets declare as secret.
pub fn plain_secrets(settings: &Settings) -> Vec<PlainSecret> {
    let mut found = Vec::new();
    for spec in widgets::SPECS {
        let options = settings.widget_options(spec.id);
        for field in spec.secret_fields {
            if options.get(*field).is_some_and(Value::is_string) {
                found.push(PlainSecret {
                    widget: spec.id.to_string(),
                    field: field.to_string(),
                    id: secret_id(spec.id, field),
                });
            }
        }
    }
    found
}

/// Moves plain-text secrets into `store`, replacing each with a reference.
/// Returns the ones moved; a failed store leaves that value where it was.
pub fn seal_secrets(settings: &mut Settings, store: &dyn SecretStore) -> (Vec<PlainSecret>, Vec<String>) {
    let mut moved = Vec::new();
    let mut problems = Vec::new();
    for plain in plain_secrets(settings) {
        let Some(slice) = settings.widgets.get_mut(&plain.widget).and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(value) = slice.get(&plain.field).and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        match store.set(&plain.id, &value) {
            Ok(()) => {
                slice.insert(plain.field.clone(), secrets::reference(&plain.id));
                moved.push(plain);
            }
            Err(error) => problems.push(format!("couldn't store widgets.{}.{} securely: {error}", plain.widget, plain.field)),
        }
    }
    (moved, problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use serde_json::json;

    fn settings(value: Value) -> Settings {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn empty_file_means_defaults() {
        assert_eq!(settings(json!({})), Settings::default());
        assert!(Config::validate(Settings::default()).is_ok());
    }

    #[test]
    fn no_city_is_a_valid_unset_location_not_a_guess() {
        assert_eq!(Settings::default().location.city, "");
        assert!(Config::validate(settings(json!({ "location": { "city": " " } }))).is_ok());
    }

    #[test]
    fn updates_are_checked_and_installed_by_default_and_can_be_turned_off() {
        let parsed = settings(json!({}));
        assert!(parsed.updates.auto_check && parsed.updates.auto_install && !parsed.updates.prerelease);
        assert!(!serde_json::to_string(&parsed).unwrap().contains("updates"), "defaults aren't written");
        assert!(!settings(json!({ "updates": { "autoInstall": false } })).updates.auto_install);
    }

    #[test]
    fn units_are_metric_unless_asked_and_a_typo_is_an_error() {
        assert_eq!(settings(json!({})).units, Units::Metric);
        assert_eq!(settings(json!({ "units": "imperial" })).units, Units::Imperial);
        assert!(serde_json::from_value::<Settings>(json!({ "units": "freedom" })).is_err());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let parsed = settings(json!({ "futureThing": 1, "clock": { "hour24": false, "sparkle": true } }));
        assert!(!parsed.clock.hour24);
        assert!(!parsed.clock.seconds);
    }

    #[test]
    fn edited_builtin_and_custom_layouts_resolve() {
        let config = Config::validate(settings(json!({
            "activeLayout": "night",
            "layouts": [
                { "id": "night", "name": "Night", "tiles": [
                    { "widget": "time-weather", "col": 0, "row": 0, "cols": 13, "rows": 13, "options": { "variant": "clock" } }
                ] },
                { "id": "clock", "name": "Clock (mine)", "tiles": [] }
            ],
            "schedule": [ { "layout": "focus", "days": ["weekdays"], "from": "09:00", "to": "12:00" } ]
        })))
        .unwrap();
        assert_eq!(config.layout("clock").unwrap().origin, layout::Origin::Edited);
        assert_eq!(config.layout("night").unwrap().origin, layout::Origin::Custom);
        let monday_ten = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap().and_hms_opt(10, 0, 0).unwrap();
        assert_eq!(config.resolve(monday_ten), "focus");
        assert_eq!(config.resolve(monday_ten - chrono::Duration::hours(2)), "night");
    }

    #[test]
    fn every_problem_is_reported() {
        let problems = Config::validate(settings(json!({
            "version": 9,
            "location": { "city": " " },
            "idle": { "timeoutSeconds": 5 },
            "activeLayout": "nope",
            "layouts": [
                { "id": "a", "name": "A" },
                { "id": "a", "name": "A again" }
            ],
            "schedule": [
                { "layout": "missing", "from": "09:00", "to": "10:00" },
                { "layout": "a", "from": "late", "to": "10:00" }
            ],
            "widgets": { "todos": 3, "pomodoro": { "workMinutes": 0 } }
        })))
        .unwrap_err();
        let all = problems.join("\n");
        for expected in [
            "newer Dwell",
            "idle.timeoutSeconds\" is 5",
            "two layouts have the id \"a\"",
            "\"activeLayout\" names \"nope\"",
            "schedule rule 1: \"missing\" is not a layout",
            "schedule rule 2: time \"late\"",
            "\"widgets.todos\" must be an object",
            "\"widgets.pomodoro\": \"workMinutes\" is 0",
        ] {
            assert!(all.contains(expected), "missing {expected:?} in:\n{all}");
        }
    }

    #[test]
    fn a_fallback_must_name_another_layout() {
        let problems = Config::validate(settings(json!({
            "layouts": [
                { "id": "a", "name": "A", "fallback": "nope" },
                { "id": "b", "name": "B", "fallback": "b" },
                { "id": "c", "name": "C", "fallback": "clock" }
            ]
        })))
        .unwrap_err();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("\"nope\", which is not a layout"));
        assert!(problems[1].contains("names itself"));
    }

    #[test]
    fn a_wrong_theme_is_a_type_error_not_a_silent_default() {
        let error = serde_json::from_value::<Settings>(json!({ "theme": "light" })).unwrap_err();
        assert!(error.to_string().contains("light"));
    }

    #[test]
    fn plain_secrets_are_sealed_into_the_store() {
        let mut parsed = settings(json!({
            "widgets": {
                "calendar": { "provider": "ics", "icsUrl": "https://example.invalid/private.ics" },
                "todos": { "apiToken": { "secret": "todos.apiToken" } }
            }
        }));
        let store = MemoryStore::default();
        let (moved, problems) = seal_secrets(&mut parsed, &store);
        assert!(problems.is_empty());
        assert_eq!(moved, vec![PlainSecret { widget: "calendar".into(), field: "icsUrl".into(), id: "calendar.icsUrl".into() }]);
        assert_eq!(parsed.widgets["calendar"]["icsUrl"], json!({ "secret": "calendar.icsUrl" }));
        assert_eq!(parsed.widgets["calendar"]["provider"], "ics");
        assert_eq!(store.get("calendar.icsUrl").unwrap().as_deref(), Some("https://example.invalid/private.ics"));
        // References are left alone.
        assert_eq!(parsed.widgets["todos"]["apiToken"], json!({ "secret": "todos.apiToken" }));
        assert!(plain_secrets(&parsed).is_empty());
    }

    #[test]
    fn a_failed_seal_keeps_the_value_and_says_so() {
        let mut parsed = settings(json!({ "widgets": { "todos": { "apiToken": "abc" } } }));
        let (moved, problems) = seal_secrets(&mut parsed, &crate::secrets::NoSecrets);
        assert!(moved.is_empty());
        assert_eq!(problems.len(), 1);
        assert_eq!(parsed.widgets["todos"]["apiToken"], "abc");
    }
}
