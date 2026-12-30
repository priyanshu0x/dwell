//! The settings screen's model: which rows it shows, and how what the user
//! entered becomes edits to settings.json and the secret store. No UI and
//! no disk here, so every rule is testable. The screen is a second way to
//! write the same file: it only touches the fields the user changed, and
//! hand edits keep working.

use super::{secret_id, Config, Units, IDLE_RANGE};
use crate::secrets::{self, SecretStore};
use crate::widgets::{self, FieldKind};
use chrono::NaiveDateTime;
use serde_json::{json, Map, Value};

/// What a row edits.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Section,
    City,
    Units,
    IdleMinutes,
    ShowShortcut,
    Layout,
    StartAtLogin,
    DesktopStyle,
    AutoCheck,
    AutoInstall,
    /// A switch in `clock`: "hour24", "seconds" or "date".
    Clock(&'static str),
    Widget { widget: &'static str, key: &'static str },
    /// A secret an installed custom widget declares; lives only in the
    /// secret store, under `custom::secret_id`.
    CustomSecret { widget: String, name: String },
    Link(Link),
}

/// The screen's tabs, in order; a row's `tab` indexes this.
pub const TABS: [&str; 4] = ["GENERAL", "WIDGETS", "LAYOUT", "UPDATES"];
pub const TAB_GENERAL: usize = 0;
pub const TAB_WIDGETS: usize = 1;
pub const TAB_LAYOUT: usize = 2;
pub const TAB_UPDATES: usize = 3;

/// An installed custom widget with something to set: its declared secrets.
/// (Custom widgets declare no options; those stay in settings.json.)
#[derive(Clone, Debug, PartialEq)]
pub struct CustomSection {
    pub id: String,
    pub name: String,
    /// `(NAME, description)`.
    pub secrets: Vec<(String, String)>,
}

/// Things the screen hands over to the file rather than editing itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Link {
    SettingsFile,
    Layouts,
    Guide,
    Privacy,
    StoreUpdates,
    /// The layout picker with live previews.
    ChooseLayout,
    /// The grid editor, on the layout on screen.
    ArrangeTiles,
    /// Asks for a newer version now; the answer replaces the row's help.
    CheckUpdates,
}

/// Under "Check now" until a check has something to say.
pub fn check_updates_help() -> String {
    format!("This is Dwell {}. Asks GitHub for a newer version now.", crate::update::version::current())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Section,
    Text,
    /// Never shows what is stored, only whether something is.
    Secret { saved: bool },
    /// `(value, label)` pairs.
    Choice(Vec<(String, String)>),
    Link,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub target: Target,
    pub label: String,
    pub help: String,
    pub placeholder: String,
    pub control: Control,
    /// The value when the screen opened: the text, or the chosen option.
    pub text: String,
    pub selected: usize,
    /// Index into `TABS`.
    pub tab: usize,
    /// The section a row belongs to on the Widgets tab: a widget id or a
    /// custom widget's layout id ("custom:<id>"). A tile's gear opens the
    /// screen on it. Empty elsewhere.
    pub anchor: String,
}

/// What the user has entered in one row so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub text: String,
    pub selected: usize,
    /// Secrets: remove the stored value on save.
    pub clear: bool,
}

impl Row {
    pub fn entry(&self) -> Entry {
        Entry { text: self.text.clone(), selected: self.selected, clear: false }
    }

    fn section(label: &str) -> Row {
        Row::new(Target::Section, label, Control::Section)
    }

    fn new(target: Target, label: &str, control: Control) -> Row {
        Row { target, label: label.to_string(), help: String::new(), placeholder: String::new(), control, text: String::new(), selected: 0, tab: TAB_GENERAL, anchor: String::new() }
    }

    fn text(target: Target, label: &str, value: &str, placeholder: &str, help: &str) -> Row {
        Row { text: value.to_string(), placeholder: placeholder.to_string(), help: help.to_string(), ..Row::new(target, label, Control::Text) }
    }

    fn switch(target: Target, label: &str, on: bool, help: &str) -> Row {
        let options = vec![("on".to_string(), "ON".to_string()), ("off".to_string(), "OFF".to_string())];
        Row { selected: usize::from(!on), help: help.to_string(), ..Row::new(target, label, Control::Choice(options)) }
    }

    fn link(link: Link, label: &str, button: &str, help: &str) -> Row {
        Row { text: button.to_string(), help: help.to_string(), ..Row::new(Target::Link(link), label, Control::Link) }
    }
}

/// The rows for the current settings. `start_at_login` is the real state
/// (the registry), which settings.json doesn't hold.
pub fn rows(config: &Config, secrets: &dyn SecretStore, start_at_login: bool, custom: &[CustomSection]) -> Vec<Row> {
    rows_for(config, secrets, start_at_login, custom, crate::STORE)
}

fn rows_for(config: &Config, secrets: &dyn SecretStore, start_at_login: bool, custom: &[CustomSection], store: bool) -> Vec<Row> {
    let settings = &config.settings;
    let mut rows = Vec::new();
    let mut add = |tab: usize, anchor: &str, row: Row| rows.push(Row { tab, anchor: anchor.to_string(), ..row });

    add(
        TAB_GENERAL,
        "",
        Row::text(
            Target::IdleMinutes,
            "Open after",
            &minutes_text(settings.idle.timeout_seconds),
            "5",
            "Minutes without mouse or keyboard before the dashboard opens by itself.",
        ),
    );
    add(TAB_GENERAL, "", Row::text(
        Target::ShowShortcut, "Show shortcut", &settings.show_shortcut, "Off",
        "Type Ctrl+Alt+Space or Ctrl+Shift+D. Clear to disable. Your desktop may ask for approval.",
    ));
    add(TAB_GENERAL, "", Row::switch(Target::StartAtLogin, "Start at login", start_at_login, ""));
    let styles = [
        ("classic", "CLASSIC"),
        ("playful", "PLAYFUL · AUTO"),
        ("playfulDay", "PLAYFUL · DAY"),
        ("playfulNight", "PLAYFUL · NIGHT"),
    ];
    let style = json!(settings.desktop_style);
    add(TAB_GENERAL, "", Row {
        selected: styles.iter().position(|(id, _)| style == *id).unwrap_or_default(),
        help: if store {
            "Choose Desk in Layout for displays 20 inches and larger. Auto uses day from 06:00 to 18:00 local time."
        } else {
            "Four-tile dashboard on displays 20 inches and larger. Auto uses day from 06:00 to 18:00 local time."
        }.into(),
        ..Row::new(Target::DesktopStyle, "Desktop style", Control::Choice(
            styles.into_iter().map(|(id, label)| (id.to_string(), label.to_string())).collect()
        ))
    });
    add(TAB_GENERAL, "", Row::section("FILES AND HELP"));
    add(TAB_GENERAL, "", Row::link(Link::SettingsFile, "Everything else", "OPEN SETTINGS.JSON", "Schedule rules and the options this screen leaves out. Dwell reloads the file when you save it."));
    add(TAB_GENERAL, "", Row::link(Link::Guide, "Help", "OPEN THE GUIDE", "Every setting, with examples."));
    add(TAB_GENERAL, "", Row::link(Link::Privacy, "Privacy", "PRIVACY POLICY", "What stays on this device and what connected services receive."));

    for spec in widgets::SPECS.iter().filter(|spec| spec.available) {
        // The clock and weather tile's settings are app-wide fields (other
        // widgets read the city and the clock format too), so they are
        // listed here rather than in its spec.
        let own = spec.id == widgets::time_weather::SPEC.id;
        if spec.settings.is_empty() && !own {
            continue;
        }
        add(TAB_WIDGETS, spec.id, Row::section(&spec.name.to_uppercase()));
        if own {
            add(
                TAB_WIDGETS,
                spec.id,
                Row::text(Target::City, "City", settings.location.city.trim(), "Lisbon, or Springfield, US", "For the weather. Leave empty for a clock without weather."),
            );
            let units = vec![("metric".to_string(), "°C · KM/H".to_string()), ("imperial".to_string(), "°F · MPH".to_string())];
            add(TAB_WIDGETS, spec.id, Row { selected: usize::from(settings.units == Units::Imperial), ..Row::new(Target::Units, "Units", Control::Choice(units)) });
            add(TAB_WIDGETS, spec.id, Row::switch(Target::Clock("hour24"), "24-hour clock", settings.clock.hour24, ""));
            add(TAB_WIDGETS, spec.id, Row::switch(Target::Clock("seconds"), "Seconds", settings.clock.seconds, ""));
            add(TAB_WIDGETS, spec.id, Row::switch(Target::Clock("date"), "Date", settings.clock.date, ""));
        }
        let options = settings.widget_options(spec.id);
        for field in spec.settings {
            let target = Target::Widget { widget: spec.id, key: field.key };
            let stored = options.get(field.key);
            let mut row = match &field.kind {
                FieldKind::Text => Row::text(target, field.label, stored.and_then(Value::as_str).unwrap_or_default().trim(), "", ""),
                FieldKind::Secret => {
                    let saved = match stored {
                        Some(Value::String(text)) => !text.trim().is_empty(),
                        Some(other) => secrets::resolve(secrets, other).ok().flatten().is_some_and(|value| !value.trim().is_empty()),
                        None => false,
                    };
                    Row::new(target, field.label, Control::Secret { saved })
                }
                FieldKind::Choice(choices) => {
                    let mut options: Vec<(String, String)> = choices.iter().map(|(value, label)| (value.to_string(), label.to_string())).collect();
                    let current = stored.and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
                    let selected = match current {
                        None => 0,
                        Some(current) => options.iter().position(|(value, _)| value.eq_ignore_ascii_case(current)).unwrap_or_else(|| {
                            // A value typed by hand that the screen doesn't
                            // offer stays selected, so Save doesn't change it.
                            options.push((current.to_string(), current.to_uppercase()));
                            options.len() - 1
                        }),
                    };
                    Row { selected, ..Row::new(target, field.label, Control::Choice(options)) }
                }
                FieldKind::Number { default, .. } => Row::text(target, field.label, &number_text(stored.and_then(as_number).unwrap_or(*default)), "", ""),
                FieldKind::Switch(default) => Row::switch(target, field.label, stored.and_then(as_switch).unwrap_or(*default), ""),
            };
            if !field.placeholder.is_empty() {
                row.placeholder = field.placeholder.to_string();
            }
            row.help = match &field.kind {
                FieldKind::Number { min, max, .. } if field.help.is_empty() => format!("{} to {}.", number_text(*min), number_text(*max)),
                FieldKind::Number { min, max, .. } => format!("{} {} to {}.", field.help, number_text(*min), number_text(*max)),
                _ => field.help.to_string(),
            };
            add(TAB_WIDGETS, spec.id, row);
        }
    }
    for section in custom.iter().filter(|section| !section.secrets.is_empty()) {
        let anchor = crate::custom::layout_id(&section.id);
        add(TAB_WIDGETS, &anchor, Row::section(&format!("{} · CUSTOM", section.name.to_uppercase())));
        for (name, about) in &section.secrets {
            let saved = matches!(secrets.get(&crate::custom::secret_id(&section.id, name)), Ok(Some(value)) if !value.trim().is_empty());
            let target = Target::CustomSecret { widget: section.id.clone(), name: name.clone() };
            add(TAB_WIDGETS, &anchor, Row { help: about.clone(), ..Row::new(target, name, Control::Secret { saved }) });
        }
    }

    let layouts: Vec<(String, String)> = config.layouts.iter().map(|entry| (entry.layout.id.clone(), entry.layout.name.to_uppercase())).collect();
    let active = layouts.iter().position(|(id, _)| *id == settings.active_layout).unwrap_or(0);
    add(
        TAB_LAYOUT,
        "",
        Row {
            selected: active,
            help: "V on the dashboard switches too. A schedule rule can take over at its next start time.".to_string(),
            ..Row::new(Target::Layout, "Layout", Control::Choice(layouts))
        },
    );
    add(TAB_LAYOUT, "", Row::link(Link::ChooseLayout, "See them", "CHOOSE LAYOUT…", "Shows each layout on the dashboard so you can pick by looking."));
    add(TAB_LAYOUT, "", Row::link(Link::ArrangeTiles, "Tiles", "MOVE AND RESIZE TILES…", "Edits the layout on screen on its grid: drag tiles, resize them, add and remove widgets."));
    add(TAB_LAYOUT, "", Row::link(Link::Layouts, "By hand", "EDIT IN SETTINGS.JSON", "Copies the layout on screen into settings.json. Schedule rules are edited there too."));

    if store {
        let help = format!("Dwell {}. Microsoft Store manages updates for this installation.", crate::update::version::current());
        add(TAB_UPDATES, "", Row::link(Link::StoreUpdates, "Updates", "OPEN MICROSOFT STORE", &help));
        return rows;
    }
    add(TAB_UPDATES, "", Row::link(Link::CheckUpdates, "Check now", "CHECK FOR UPDATES", &check_updates_help()));
    add(TAB_UPDATES, "", Row::switch(Target::AutoCheck, "Check for updates", settings.updates.auto_check, "A few times a day, in the background."));
    add(
        TAB_UPDATES,
        "",
        Row::switch(
            Target::AutoInstall,
            "Install by itself",
            settings.updates.auto_install,
            "Downloads, verifies and installs a new version with no click, while the dashboard is hidden and no focus round is running. OFF: Dwell tells you and waits for Update in the tray.",
        ),
    );
    rows
}

fn as_number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn as_switch(value: &Value) -> Option<bool> {
    value.as_bool().or_else(|| match value.as_str().map(str::trim) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    })
}

/// 25 -> "25", 0.5 -> "0.5".
fn number_text(number: f64) -> String {
    let text = format!("{number:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A typed number within a field's range, as the JSON value to store.
fn parse_number(text: &str, min: f64, max: f64, whole: bool, example: f64) -> Result<Value, String> {
    let fix = || format!("Use {} from {} to {}, for example {}", if whole { "a whole number" } else { "a number" }, number_text(min), number_text(max), number_text(example));
    let number: f64 = text.trim().replace(',', ".").parse().map_err(|_| fix())?;
    if !(min..=max).contains(&number) || (whole && number.fract() != 0.0) {
        return Err(fix());
    }
    Ok(if number.fract() == 0.0 { json!(number as i64) } else { json!(number) })
}

fn minutes_text(seconds: u64) -> String {
    if seconds % 60 == 0 {
        (seconds / 60).to_string()
    } else {
        let text = format!("{:.2}", seconds as f64 / 60.0);
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// "5", "2.5", "5 min", "90 s" -> seconds.
fn parse_idle(text: &str) -> Result<u64, String> {
    let fix = || format!("Use a number of minutes from {} to {}, for example 5", minutes_text(*IDLE_RANGE.start()), minutes_text(*IDLE_RANGE.end()));
    let text = text.trim().to_ascii_lowercase();
    let digits: String = text.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
    let number: f64 = digits.replace(',', ".").parse().map_err(|_| fix())?;
    let seconds = match text[digits.len()..].trim() {
        "" | "m" | "min" | "mins" | "minute" | "minutes" => number * 60.0,
        "s" | "sec" | "secs" | "second" | "seconds" => number,
        _ => return Err(fix()),
    };
    let seconds = seconds.round() as u64;
    if IDLE_RANGE.contains(&seconds) {
        Ok(seconds)
    } else {
        Err(fix())
    }
}

/// One change to the settings document.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Set(Vec<String>, Value),
    Remove(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum SecretOp {
    Set { id: String, value: String },
    Delete { id: String },
}

/// Everything a press on Save should do, worked out before any of it is done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub edits: Vec<Edit>,
    /// With the row each belongs to, for an error next to that field.
    pub secrets: Vec<(usize, SecretOp)>,
    pub start_at_login: Option<bool>,
    /// A new city to look up before saving, and its row.
    pub city: Option<(usize, String)>,
    /// Widgets whose stored secret changes.
    pub resecreted: Vec<&'static str>,
    /// A custom widget's secret changes.
    pub custom_secrets: bool,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        *self == Plan::default()
    }
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

/// Turns the entries into a plan, or says what is wrong next to each field
/// (row index, message). Only rows that differ from when the screen opened
/// produce anything.
pub fn plan(rows: &[Row], entries: &[Entry], config: &Config, now: NaiveDateTime) -> Result<Plan, Vec<(usize, String)>> {
    let mut plan = Plan::default();
    let mut problems = Vec::new();
    for (index, (row, entry)) in rows.iter().zip(entries).enumerate() {
        let typed = entry.text.trim();
        let chosen = |options: &[(String, String)]| options.get(entry.selected).map(|(value, _)| value.clone());
        let moved = entry.selected != row.selected;
        match (&row.target, &row.control) {
            (Target::City, _) if typed != row.text => {
                plan.edits.push(Edit::Set(path(&["location", "city"]), json!(typed)));
                if !typed.is_empty() {
                    plan.city = Some((index, typed.to_string()));
                }
            }
            (Target::ShowShortcut, _) if typed != row.text => match crate::hotkey::Chord::parse(typed) {
                Ok(chord) => plan.edits.push(Edit::Set(path(&["showShortcut"]), json!(chord.map(|c| c.label()).unwrap_or_default()))),
                Err(problem) => problems.push((index, problem.into())),
            },
            (Target::IdleMinutes, _) if typed != row.text => match parse_idle(typed) {
                Ok(seconds) => plan.edits.push(Edit::Set(path(&["idle", "timeoutSeconds"]), json!(seconds))),
                Err(problem) => problems.push((index, problem)),
            },
            (Target::Units, Control::Choice(options)) if moved => {
                if let Some(value) = chosen(options) {
                    plan.edits.push(Edit::Set(path(&["units"]), json!(value)));
                }
            }
            (Target::DesktopStyle, Control::Choice(options)) if moved => {
                if let Some(value) = chosen(options) {
                    plan.edits.push(Edit::Set(path(&["desktopStyle"]), json!(value)));
                }
            }
            (Target::Layout, Control::Choice(options)) if moved => {
                if let Some(id) = chosen(options) {
                    plan.edits.push(Edit::Set(path(&["activeLayout"]), json!(id)));
                    // A choice by hand wins until the next schedule boundary.
                    plan.edits.push(Edit::Set(path(&["activeSince"]), serde_json::to_value(now).unwrap_or_default()));
                }
            }
            (Target::StartAtLogin, _) if moved => plan.start_at_login = Some(entry.selected == 0),
            (Target::AutoCheck, _) if moved => plan.edits.push(Edit::Set(path(&["updates", "autoCheck"]), json!(entry.selected == 0))),
            (Target::AutoInstall, _) if moved => plan.edits.push(Edit::Set(path(&["updates", "autoInstall"]), json!(entry.selected == 0))),
            (Target::Clock(key), _) if moved => plan.edits.push(Edit::Set(path(&["clock", key]), json!(entry.selected == 0))),
            (Target::CustomSecret { widget, name }, Control::Secret { saved }) => {
                let id = crate::custom::secret_id(widget, name);
                if !typed.is_empty() {
                    plan.secrets.push((index, SecretOp::Set { id, value: typed.to_string() }));
                    plan.custom_secrets = true;
                } else if *saved && entry.clear {
                    plan.secrets.push((index, SecretOp::Delete { id }));
                    plan.custom_secrets = true;
                }
            }
            (Target::Widget { widget, key }, control) => {
                let at = path(&["widgets", widget, key]);
                let field = widgets::spec(widget).and_then(|spec| spec.settings.iter().find(|field| field.key == *key));
                match (control, field.map(|field| &field.kind)) {
                    (Control::Choice(_), Some(FieldKind::Switch(_))) if moved => plan.edits.push(Edit::Set(at, json!(entry.selected == 0))),
                    (Control::Text, Some(FieldKind::Number { min, max, whole, default })) if typed != row.text => {
                        if typed.is_empty() {
                            plan.edits.push(Edit::Remove(at));
                        } else {
                            match parse_number(typed, *min, *max, *whole, *default) {
                                Ok(value) => plan.edits.push(Edit::Set(at, value)),
                                Err(problem) => problems.push((index, problem)),
                            }
                        }
                    }
                    (Control::Choice(options), _) if moved => {
                        if let Some(value) = chosen(options) {
                            plan.edits.push(Edit::Set(at, json!(value)));
                        }
                    }
                    (Control::Text, _) if typed != row.text => match field.map_or(Ok(()), |field| if typed.is_empty() { Ok(()) } else { (field.check)(typed) }) {
                        Ok(()) if typed.is_empty() => plan.edits.push(Edit::Remove(at)),
                        Ok(()) => plan.edits.push(Edit::Set(at, json!(typed))),
                        Err(problem) => problems.push((index, problem)),
                    },
                    (Control::Secret { .. }, _) if !typed.is_empty() => match field.map_or(Ok(()), |field| (field.check)(typed)) {
                        Ok(()) => {
                            // Keep an id the file already names.
                            let id = config
                                .settings
                                .widget_options(widget)
                                .get(*key)
                                .and_then(secrets::referenced_id)
                                .map_or_else(|| secret_id(widget, key), str::to_string);
                            plan.edits.push(Edit::Set(at, secrets::reference(&id)));
                            plan.secrets.push((index, SecretOp::Set { id, value: typed.to_string() }));
                            plan.resecreted.push(widget);
                        }
                        Err(problem) => problems.push((index, problem)),
                    },
                    (Control::Secret { saved: true }, _) if entry.clear => {
                        if let Some(id) = config.settings.widget_options(widget).get(*key).and_then(secrets::referenced_id) {
                            plan.secrets.push((index, SecretOp::Delete { id: id.to_string() }));
                        }
                        plan.edits.push(Edit::Remove(at));
                        plan.resecreted.push(widget);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if problems.is_empty() {
        Ok(plan)
    } else {
        Err(problems)
    }
}

/// Applies edits to a settings document. Objects on the way are created;
/// anything else that is in the way is replaced.
pub fn apply(root: &mut Map<String, Value>, edits: &[Edit]) {
    for edit in edits {
        let (at, value) = match edit {
            Edit::Set(at, value) => (at, Some(value)),
            Edit::Remove(at) => (at, None),
        };
        let Some((last, parents)) = at.split_last() else { continue };
        let mut object = &mut *root;
        let mut reachable = true;
        for part in parents {
            if value.is_none() && !object.get(part).is_some_and(Value::is_object) {
                reachable = false;
                break;
            }
            let child = object.entry(part.clone()).or_insert_with(|| json!({}));
            if !child.is_object() {
                *child = json!({});
            }
            object = child.as_object_mut().expect("just made an object");
        }
        match value {
            Some(value) if reachable => {
                object.insert(last.clone(), value.clone());
            }
            None if reachable => {
                object.remove(last);
            }
            _ => {}
        }
    }
}

/// The settings as they would be after `edits`, checked like a hand edit.
pub fn preview(config: &Config, edits: &[Edit]) -> Result<Config, Vec<String>> {
    let mut root = match serde_json::to_value(&config.settings) {
        Ok(Value::Object(root)) => root,
        _ => return Err(vec!["the current settings couldn't be read back".to_string()]),
    };
    apply(&mut root, edits);
    let settings = serde_json::from_value(Value::Object(root)).map_err(|error| vec![error.to_string()])?;
    Config::validate(settings)
}

/// What to do about start at login, which lives in the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginChange {
    Keep,
    Write(bool),
    /// `--dev` never changes the machine.
    SkipDev,
}

pub fn login_change(wanted: Option<bool>, persist: bool) -> LoginChange {
    match wanted {
        None => LoginChange::Keep,
        Some(_) if !persist => LoginChange::SkipDev,
        Some(on) => LoginChange::Write(on),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use crate::settings::Settings;

    fn config(value: Value) -> Config {
        Config::validate(serde_json::from_value::<Settings>(value).unwrap()).unwrap()
    }

    fn now() -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 8).unwrap().and_hms_opt(10, 0, 0).unwrap()
    }

    fn at(rows: &[Row], target: Target) -> usize {
        rows.iter().position(|row| row.target == target).unwrap()
    }

    fn widget(widget: &'static str, key: &'static str) -> Target {
        Target::Widget { widget, key }
    }

    struct Screen {
        config: Config,
        rows: Vec<Row>,
        entries: Vec<Entry>,
    }

    impl Screen {
        fn open(value: Value, secrets: &MemoryStore) -> Screen {
            let config = config(value);
            let rows = rows_for(&config, secrets, false, &[], false);
            let entries = rows.iter().map(Row::entry).collect();
            Screen { config, rows, entries }
        }

        fn type_in(&mut self, target: Target, text: &str) -> usize {
            let index = at(&self.rows, target);
            self.entries[index].text = text.to_string();
            index
        }

        fn pick(&mut self, target: Target, value: &str) -> usize {
            let index = at(&self.rows, target);
            let Control::Choice(options) = &self.rows[index].control else { panic!("not a choice") };
            self.entries[index].selected = options.iter().position(|(option, _)| option == value).unwrap();
            index
        }

        fn plan(&self) -> Result<Plan, Vec<(usize, String)>> {
            plan(&self.rows, &self.entries, &self.config, now())
        }
    }

    #[test]
    fn an_untouched_screen_changes_nothing() {
        let secrets = MemoryStore::with(&[("todos.apiToken", "abc")]);
        let screen = Screen::open(
            json!({ "location": { "city": "Lisbon" }, "widgets": { "todos": { "provider": "jira", "apiToken": { "secret": "todos.apiToken" } } } }),
            &secrets,
        );
        assert!(screen.plan().unwrap().is_empty());
        // The hand-typed provider is offered, not silently replaced.
        let provider = &screen.rows[at(&screen.rows, widget("todos", "provider"))];
        assert_eq!(provider.control, Control::Choice(vec![("local".into(), "THIS PC".into()), ("todoist".into(), "TODOIST".into()), ("jira".into(), "JIRA".into())]));
        assert_eq!(provider.selected, 2);
    }

    #[test]
    fn rows_come_from_the_widget_specs_and_never_carry_a_secret() {
        let secrets = MemoryStore::with(&[("todos.apiToken", "tok-123"), ("calendar.icsUrl", "https://example.invalid/private.ics")]);
        let screen = Screen::open(
            json!({ "widgets": { "todos": { "apiToken": { "secret": "todos.apiToken" } }, "calendar": { "icsUrl": { "secret": "calendar.icsUrl" } } } }),
            &secrets,
        );
        for spec in widgets::SPECS {
            for field in spec.settings {
                assert!(screen.rows.iter().any(|row| row.target == widget(spec.id, field.key)), "{}.{}", spec.id, field.key);
                if matches!(field.kind, FieldKind::Secret) {
                    assert!(spec.secret_fields.contains(&field.key), "{}.{} must be a declared secret", spec.id, field.key);
                }
            }
        }
        let token = &screen.rows[at(&screen.rows, widget("todos", "apiToken"))];
        assert_eq!(token.control, Control::Secret { saved: true });
        let shown = format!("{:?}", screen.rows);
        assert!(!shown.contains("tok-123") && !shown.contains("private.ics"));
        let unset = Screen::open(json!({}), &MemoryStore::default());
        assert_eq!(unset.rows[at(&unset.rows, widget("calendar", "icsUrl"))].control, Control::Secret { saved: false });
    }

    #[test]
    fn shortcut_edits_are_validated_and_can_be_cleared() {
        let mut form = Screen::open(json!({}), &MemoryStore::default());
        assert_eq!(form.config.settings.show_shortcut, crate::hotkey::DEFAULT);
        form.type_in(Target::ShowShortcut, "Alt+");
        assert!(form.plan().is_err());
        for (typed, expected) in [(" ctrl + shift + d ", "Ctrl+Shift+D"), ("", "")] {
            form.type_in(Target::ShowShortcut, typed);
            assert_eq!(preview(&form.config, &form.plan().unwrap().edits).unwrap().settings.show_shortcut, expected);
        }
    }

    #[test]
    fn desktop_style_does_not_change_the_grid_or_legacy_theme() {
        for id in ["classic", "playful", "playfulDay", "playfulNight"] {
            let mut form = Screen::open(json!({ "activeLayout": "developer" }), &MemoryStore::default());
            form.pick(Target::DesktopStyle, id);
            let plan = form.plan().unwrap();
            let mut expected = form.config.clone();
            expected.settings.desktop_style = serde_json::from_value(json!(id)).unwrap();
            assert_eq!(preview(&form.config, &plan.edits).unwrap(), expected);
            assert_eq!(plan.is_empty(), id == "classic");
        }
    }

    #[test]
    fn general_changes_become_edits_to_their_fields_only() {
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        let city = screen.type_in(Target::City, "  Lisbon ");
        screen.pick(Target::Units, "imperial");
        screen.type_in(Target::IdleMinutes, "2.5");
        screen.pick(Target::Layout, "focus");
        screen.pick(Target::AutoInstall, "on");
        screen.pick(Target::StartAtLogin, "on");
        let plan = screen.plan().unwrap();
        assert_eq!(plan.city, Some((city, "Lisbon".to_string())));
        assert_eq!(plan.start_at_login, Some(true));
        assert!(plan.secrets.is_empty());
        let after = preview(&screen.config, &plan.edits).unwrap().settings;
        assert_eq!((after.location.city.as_str(), after.units, after.idle.timeout_seconds), ("Lisbon", Units::Imperial, 150));
        assert_eq!((after.active_layout.as_str(), after.active_since), ("focus", Some(now())));
        assert!(after.updates.auto_install && after.updates.auto_check);
        // Start at login is the registry's, never the file's.
        assert!(!format!("{:?}", plan.edits).to_lowercase().contains("login"));
    }

    #[test]
    fn store_offers_only_managed_updates_and_links_to_privacy() {
        let rows = rows_for(&config(json!({})), &MemoryStore::default(), false, &[], true);
        let targets: Vec<_> = rows.iter().filter(|row| row.tab == TAB_UPDATES).map(|row| &row.target).collect();
        assert_eq!(targets, [&Target::Link(Link::StoreUpdates)]);
        assert!(rows.iter().any(|row| row.target == Target::Link(Link::Privacy)));
    }

    #[test]
    fn every_row_is_on_a_tab_and_each_widget_has_its_own_section() {
        let custom = [CustomSection { id: "hn".into(), name: "Hacker News".into(), secrets: vec![("token".into(), "API token".into())] }];
        let rows = rows_for(&config(json!({})), &MemoryStore::default(), false, &custom, false);
        assert!(rows.iter().all(|row| row.tab < TABS.len()));
        for tab in 0..TABS.len() {
            assert!(rows.iter().any(|row| row.tab == tab && row.control != Control::Section), "{} is empty", TABS[tab]);
        }
        // Anchors are what a tile's gear asks for; only the Widgets tab has them.
        assert!(rows.iter().all(|row| row.anchor.is_empty() == (row.tab != TAB_WIDGETS)));
        for id in ["time-weather", "calendar", "todos", "pomodoro", "custom:hn"] {
            let section: Vec<&Row> = rows.iter().filter(|row| row.anchor == id).collect();
            assert!(section.len() > 1 && section[0].control == Control::Section, "{id}");
        }
        assert_eq!(rows[at(&rows, Target::City)].anchor, "time-weather");
        assert_eq!((rows[at(&rows, Target::Layout)].tab, rows[at(&rows, Target::AutoInstall)].tab), (TAB_LAYOUT, TAB_UPDATES));
        assert_eq!(rows[at(&rows, Target::Link(Link::ChooseLayout))].tab, TAB_LAYOUT);
        assert_eq!(rows[at(&rows, Target::Link(Link::ArrangeTiles))].tab, TAB_LAYOUT);
    }

    #[test]
    fn a_number_is_checked_against_its_range_and_stored_as_a_number() {
        let path = || vec!["widgets".to_string(), "pomodoro".to_string(), "workMinutes".to_string()];
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        screen.type_in(widget("pomodoro", "workMinutes"), " 50 ");
        assert_eq!(screen.plan().unwrap().edits, vec![Edit::Set(path(), json!(50))]);

        let row = screen.type_in(widget("pomodoro", "workMinutes"), "lots");
        let problems = screen.plan().unwrap_err();
        assert_eq!(problems[0].0, row);
        assert!(problems[0].1.contains("for example"), "{}", problems[0].1);
        screen.type_in(widget("pomodoro", "workMinutes"), "25");
        screen.type_in(widget("pomodoro", "cyclesUntilLongBreak"), "2.5");
        assert_eq!(screen.plan().unwrap_err().len(), 1, "a whole number is asked for");

        // Emptied: the option leaves the file and the default applies again.
        let mut screen = Screen::open(json!({ "widgets": { "pomodoro": { "workMinutes": 50 } } }), &MemoryStore::default());
        screen.type_in(widget("pomodoro", "workMinutes"), "");
        assert_eq!(screen.plan().unwrap().edits, vec![Edit::Remove(path())]);
    }

    #[test]
    fn switches_write_a_boolean_only_when_moved() {
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        screen.pick(widget("pomodoro", "enableSound"), "off");
        screen.pick(Target::Clock("seconds"), "on");
        let edits = screen.plan().unwrap().edits;
        assert!(edits.contains(&Edit::Set(path(&["widgets", "pomodoro", "enableSound"]), json!(false))), "{edits:?}");
        assert!(edits.contains(&Edit::Set(path(&["clock", "seconds"]), json!(true))), "{edits:?}");
        assert_eq!(edits.len(), 2);
        assert!(preview(&screen.config, &edits).unwrap().settings.clock.seconds);
    }

    #[test]
    fn a_custom_widgets_secret_goes_to_the_store_and_never_to_the_file() {
        let custom = [CustomSection { id: "hn".into(), name: "Hacker News".into(), secrets: vec![("token".into(), "API token".into())] }];
        let config = config(json!({}));
        let secrets = MemoryStore::with(&[("widget.hn.token", "old-value")]);
        let rows = rows(&config, &secrets, false, &custom);
        let row = at(&rows, Target::CustomSecret { widget: "hn".into(), name: "token".into() });
        assert_eq!(rows[row].control, Control::Secret { saved: true });
        assert!(!format!("{rows:?}").contains("old-value"));
        let mut entries: Vec<Entry> = rows.iter().map(Row::entry).collect();
        assert!(plan(&rows, &entries, &config, now()).unwrap().is_empty());
        entries[row].text = " new-value ".into();
        let plan = plan(&rows, &entries, &config, now()).unwrap();
        assert_eq!(plan.secrets, vec![(row, SecretOp::Set { id: "widget.hn.token".into(), value: "new-value".into() })]);
        assert!(plan.edits.is_empty() && plan.custom_secrets);
    }

    #[test]
    fn a_cleared_city_is_saved_without_a_lookup() {
        let mut screen = Screen::open(json!({ "location": { "city": "Lisbon" } }), &MemoryStore::default());
        screen.type_in(Target::City, " ");
        let plan = screen.plan().unwrap();
        assert_eq!(plan.city, None);
        assert_eq!(preview(&screen.config, &plan.edits).unwrap().settings.location.city, "");
    }

    #[test]
    fn a_widget_text_option_is_set_when_typed_and_removed_when_emptied() {
        let path = || vec!["widgets".to_string(), "todos".to_string(), "filter".to_string()];
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        screen.type_in(widget("todos", "filter"), " today | overdue ");
        assert_eq!(screen.plan().unwrap().edits, vec![Edit::Set(path(), json!("today | overdue"))]);

        let mut screen = Screen::open(json!({ "widgets": { "todos": { "filter": "today" } } }), &MemoryStore::default());
        screen.type_in(widget("todos", "filter"), "");
        assert_eq!(screen.plan().unwrap().edits, vec![Edit::Remove(path())]);
    }

    #[test]
    fn idle_time_reads_minutes_and_says_the_range() {
        assert_eq!(parse_idle("5"), Ok(300));
        assert_eq!(parse_idle(" 0,5 "), Ok(30));
        assert_eq!(parse_idle("10 min"), Ok(600));
        assert_eq!(parse_idle("90s"), Ok(90));
        for bad in ["", "soon", "0", "0.1", "999", "5 hours"] {
            let problem = parse_idle(bad).unwrap_err();
            assert!(problem.contains("0.5 to 240") && problem.contains("for example"), "{bad}: {problem}");
        }
        assert_eq!((minutes_text(300), minutes_text(30), minutes_text(90)), ("5".to_string(), "0.5".to_string(), "1.5".to_string()));
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        let row = screen.type_in(Target::IdleMinutes, "never");
        assert_eq!(screen.plan().unwrap_err()[0].0, row);
    }

    #[test]
    fn a_typed_secret_goes_to_the_store_and_the_file_gets_a_reference() {
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        let row = screen.type_in(widget("todos", "apiToken"), " tok-456 ");
        screen.pick(widget("todos", "provider"), "todoist");
        let plan = screen.plan().unwrap();
        assert_eq!(plan.secrets, vec![(row, SecretOp::Set { id: "todos.apiToken".into(), value: "tok-456".into() })]);
        assert_eq!(plan.resecreted, vec!["todos"]);
        assert!(!format!("{:?}", plan.edits).contains("tok-456"), "the file must never see the value");
        let after = preview(&screen.config, &plan.edits).unwrap().settings;
        assert_eq!(after.widgets["todos"], json!({ "provider": "todoist", "apiToken": { "secret": "todos.apiToken" } }));
    }

    #[test]
    fn replacing_and_clearing_a_secret_keep_the_id_the_file_names() {
        let secrets = MemoryStore::with(&[("mine", "old")]);
        let stored = json!({ "widgets": { "todos": { "apiToken": { "secret": "mine" } } } });
        let mut screen = Screen::open(stored.clone(), &secrets);
        let row = screen.type_in(widget("todos", "apiToken"), "new");
        assert_eq!(screen.plan().unwrap().secrets, vec![(row, SecretOp::Set { id: "mine".into(), value: "new".into() })]);

        let mut screen = Screen::open(stored, &secrets);
        screen.entries[row].clear = true;
        let plan = screen.plan().unwrap();
        assert_eq!(plan.secrets, vec![(row, SecretOp::Delete { id: "mine".into() })]);
        assert_eq!(preview(&screen.config, &plan.edits).unwrap().settings.widgets["todos"], json!({}));
        // Typing a new value wins over a pressed Clear.
        screen.entries[row].text = "newer".into();
        assert!(matches!(screen.plan().unwrap().secrets[0].1, SecretOp::Set { .. }));
    }

    #[test]
    fn a_calendar_link_is_checked_before_anything_is_saved() {
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        let row = screen.type_in(widget("calendar", "icsUrl"), "http://calendar.example.invalid/made-up/basic.ics");
        let problems = screen.plan().unwrap_err();
        assert_eq!(problems[0].0, row);
        assert!(problems[0].1.contains("https://") && !problems[0].1.contains("example.invalid"), "{}", problems[0].1);
        screen.type_in(widget("calendar", "icsUrl"), "webcal://calendar.example.invalid/made-up/basic.ics");
        assert_eq!(screen.plan().unwrap().secrets.len(), 1);
    }

    #[test]
    fn edits_keep_everything_else_in_the_document() {
        let mut root = json!({ "zeta": 1, "widgets": { "todos": { "filter": "today", "apiToken": "plain" }, "mine": { "x": 1 } }, "updates": 7 });
        let root = root.as_object_mut().unwrap();
        apply(
            root,
            &[
                Edit::Set(path(&["widgets", "todos", "provider"]), json!("todoist")),
                Edit::Remove(path(&["widgets", "todos", "apiToken"])),
                Edit::Remove(path(&["widgets", "calendar", "icsUrl"])),
                Edit::Set(path(&["updates", "autoCheck"]), json!(false)),
                Edit::Set(path(&["units"]), json!("imperial")),
            ],
        );
        assert_eq!(
            Value::Object(root.clone()),
            json!({ "zeta": 1, "widgets": { "todos": { "filter": "today", "provider": "todoist" }, "mine": { "x": 1 } }, "updates": { "autoCheck": false }, "units": "imperial" })
        );
        assert!(!root["widgets"].as_object().unwrap().contains_key("calendar"), "a removal must not create its parents");
    }

    #[test]
    fn start_at_login_is_written_only_when_changed_and_never_from_dev() {
        assert_eq!(login_change(None, true), LoginChange::Keep);
        assert_eq!(login_change(Some(true), true), LoginChange::Write(true));
        assert_eq!(login_change(Some(false), true), LoginChange::Write(false));
        assert_eq!(login_change(Some(true), false), LoginChange::SkipDev);
        let mut screen = Screen::open(json!({}), &MemoryStore::default());
        assert_eq!(screen.plan().unwrap().start_at_login, None);
        screen.pick(Target::StartAtLogin, "on");
        screen.pick(Target::StartAtLogin, "off");
        assert_eq!(screen.plan().unwrap().start_at_login, None, "back to where it was is no change");
    }
}
