//! One-time import from the Kotlin app's `~/.screensaver/settings.json`,
//! run when Dwell has no settings file of its own. The Kotlin file is only
//! ever read, and never again once Dwell's file exists.
//!
//! Kotlin secrets live in Credential Manager as `ScreenSaverApp:<id>`, where
//! `<id>` is the string the widget config holds (for example
//! `widget.com.droidslife.screensaver.todos.apiToken`). The calendar's ICS
//! URL was stored in plain text in the config itself.

use super::{secret_id, Settings, DEFAULT_LAYOUT, FALLBACK_CITY};
use crate::secrets::{self, SecretStore};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const KOTLIN_PREFIX: &str = "com.droidslife.screensaver.";
const KOTLIN_SECRET_REF: &str = "widget.";

pub fn kotlin_settings_path() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join(".screensaver").join("settings.json")
}

/// The Kotlin app's per-widget storage (`~/.screensaver/widget-data`).
pub fn kotlin_widget_data_path() -> PathBuf {
    kotlin_settings_path().with_file_name("widget-data")
}

/// Copies the Kotlin app's local todo list into Dwell's own file. Part of
/// the first-run import only; returns the note for migration.txt.
pub fn import_local_todos(widget_data: &Path, data_dir: &Path) -> String {
    use crate::widgets::todos::local;
    let target = data_dir.join(local::FILE);
    if target.exists() {
        return format!("Local todos: {} already exists; nothing imported.", local::FILE);
    }
    match local::read_kotlin(widget_data) {
        Ok(None) => "Local todos: the Kotlin app had no local list.".to_string(),
        Ok(Some(tasks)) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |age| age.as_millis() as i64);
            match local::save(&target, &tasks, now) {
                Ok(()) => format!("Local todos: imported {} task(s) into {}.", tasks.len(), local::FILE),
                Err(error) => format!("Local todos: couldn't write {}: {error}", local::FILE),
            }
        }
        Err(problem) => format!("Local todos: not imported, {problem}."),
    }
}

/// Copies the Kotlin app's pomodoro history (completed rounds per day) into
/// Dwell's log. Part of the first-run import only; returns the note for
/// migration.txt. The Kotlin running timer is not carried over.
pub fn import_pomodoro_log(widget_data: &Path, data_dir: &Path) -> String {
    use crate::widgets::pomodoro::ledger;
    let target = data_dir.join(ledger::FILE);
    if target.exists() {
        return format!("Pomodoro log: {} already exists; nothing imported.", ledger::FILE);
    }
    match ledger::read_kotlin(widget_data) {
        Ok(None) => "Pomodoro log: the Kotlin app had no pomodoro history.".to_string(),
        Ok(Some(log)) => match ledger::save(&target, &log) {
            Ok(()) => format!("Pomodoro log: imported {} completed round(s) into {}.", log.sessions.len(), ledger::FILE),
            Err(error) => format!("Pomodoro log: couldn't write {}: {error}", ledger::FILE),
        },
        Err(problem) => format!("Pomodoro log: not imported, {problem}."),
    }
}

pub struct Outcome {
    pub settings: Settings,
    /// What was imported and what was not, for migration.txt. Never
    /// contains secret values.
    pub notes: Vec<String>,
}

/// Builds Dwell settings from the Kotlin document. Secrets are read from
/// `kotlin` and written to `dwell`; settings only get references.
pub fn from_kotlin(root: &Value, kotlin: &dyn SecretStore, dwell: &dyn SecretStore) -> Outcome {
    let mut settings = Settings::default();
    let mut notes = Vec::new();
    let flag = |key: &str, fallback: bool| root.get(key).and_then(Value::as_bool).unwrap_or(fallback);
    let config = |widget: &str| -> Map<String, Value> {
        root.get("widgetConfigs")
            .and_then(|configs| configs.get(format!("{KOTLIN_PREFIX}{widget}")))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    let text = |config: &Map<String, Value>, key: &str| -> String {
        config.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string()
    };

    let clock = config("clock");
    let weather = config("weather");
    // Clock city wins, then the Weather widget's. Entries may be
    // "City|Area/Zone"; the zone part is derived again from the system.
    settings.location.city = [text(&clock, "city"), text(&weather, "city")]
        .into_iter()
        .map(|raw| raw.split('|').next().unwrap_or_default().trim().to_string())
        .find(|city| !city.is_empty())
        .unwrap_or_else(|| FALLBACK_CITY.to_string());

    settings.clock.hour24 = flag("is24HourFormat", settings.clock.hour24);
    settings.clock.seconds = flag("showSeconds", settings.clock.seconds);
    settings.clock.date = flag("showDate", settings.clock.date);
    settings.idle.timeout_seconds = root
        .get("idleTimeoutSeconds")
        .and_then(Value::as_u64)
        .or_else(|| root.get("idleTimeoutMinutes").and_then(Value::as_u64).map(|minutes| minutes * 60))
        .map_or(settings.idle.timeout_seconds, |seconds| seconds.clamp(30, 240 * 60));
    settings.idle.suppress_when_fullscreen = flag("suppressWhenFullscreen", settings.idle.suppress_when_fullscreen);
    settings.tray_icon = flag("trayIconEnabled", settings.tray_icon);
    settings.right_click_hides = flag("rightClickHidesDashboard", settings.right_click_hides);
    notes.push(format!(
        "Imported: city, 12/24-hour clock, seconds, date, idle timeout ({} s), fullscreen suppression, tray icon, right-click-hides.",
        settings.idle.timeout_seconds
    ));

    // The Rust port's four built-in single-widget layouts are the Kotlin
    // time + weather widget's four variants.
    settings.active_layout = match text(&clock, "variant").as_str() {
        "console" | "developer" => "console",
        "clock" => "clock",
        "weather" => "weather",
        _ => DEFAULT_LAYOUT,
    }
    .to_string();
    notes.push(format!("Layout: \"{}\", from the time + weather widget's variant.", settings.active_layout));
    if root.get("isDarkTheme").and_then(Value::as_bool) == Some(false) {
        notes.push("Theme: the light theme isn't ported yet; using dark.".to_string());
    }

    let mut time_weather = Map::new();
    let target = Target { widget: "time-weather", field: "weatherApiKey", label: "WeatherAPI.com key" };
    let widget_key = [weather.get("apiKey"), clock.get("apiKey")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|id| !id.is_empty());
    let legacy_id = root.get("weatherApiKeySecretId").and_then(Value::as_str).filter(|id| !id.is_empty());
    if let Some(kotlin_id) = widget_key {
        import(&target, Kind::KotlinSecret(kotlin_id), kotlin, dwell, &mut time_weather, &mut notes);
    } else if let Some(Ok(Some(legacy))) = legacy_id.map(|id| kotlin.get(id)) {
        // The app-wide key from before keys moved into widget configs. Every
        // Kotlin file names it, so an empty entry is not worth a note.
        import(&target, Kind::Plain(&legacy), kotlin, dwell, &mut time_weather, &mut notes);
    }
    let provider = text(&clock, "provider");
    let provider = if provider.is_empty() { text(&weather, "provider") } else { provider };
    if !provider.is_empty() && provider != "wttr" {
        notes.push(format!(
            "Weather provider \"{provider}\" isn't ported; Dwell uses Open-Meteo with wttr.in as the fallback."
        ));
    }
    if !time_weather.is_empty() {
        settings.widgets.insert("time-weather".into(), Value::Object(time_weather));
    }

    // Kotlin's Todoist token is a Secret field (the config holds its
    // Credential Manager id); the ICS URL was an ordinary text field.
    let secret_fields: [(&str, &str, bool); 2] = [("todos", "apiToken", true), ("calendar", "icsUrl", false)];
    for widget in ["todos", "calendar", "pomodoro"] {
        let source = config(widget);
        if source.is_empty() {
            continue;
        }
        let mut slice = Map::new();
        for (key, value) in &source {
            let secret = secret_fields.iter().find(|(owner, field, _)| *owner == widget && field == key);
            if let Some((_, field, by_id)) = secret {
                let Some(text) = value.as_str().map(str::trim).filter(|text| !text.is_empty()) else {
                    continue;
                };
                let label = format!("{widget}.{field}");
                let target = Target { widget, field, label: &label };
                let kind = if *by_id { Kind::KotlinSecret(text) } else { Kind::Plain(text) };
                import(&target, kind, kotlin, dwell, &mut slice, &mut notes);
            } else if value.as_str().is_some_and(|text| text.starts_with(KOTLIN_SECRET_REF)) {
                notes.push(format!("{widget}.{key}: an unrecognised secret reference; not imported."));
            } else {
                slice.insert(key.clone(), value.clone());
            }
        }
        settings.widgets.insert(widget.to_string(), Value::Object(slice));
    }
    notes.push(
        "Not imported: profiles (replaced by layouts), dashboard modes, variants and border styles, the console grid \
         and widget order, the expenses and idle-counter widgets and their keys, backend sync settings, \
         start-with-system (Dwell keeps its own login entry), and widget data under ~/.screensaver/widget-data \
         other than the local todo list and the pomodoro history (caches are rebuilt; the Todoist list comes from \
         Todoist; a running Kotlin pomodoro timer starts over)."
            .to_string(),
    );
    Outcome { settings, notes }
}

struct Target<'a> {
    widget: &'a str,
    field: &'a str,
    /// How the notes name it.
    label: &'a str,
}

enum Kind<'a> {
    /// The id of a Kotlin Credential Manager entry.
    KotlinSecret(&'a str),
    /// A secret the Kotlin app kept in plain text.
    Plain(&'a str),
}

/// Copies one secret into Dwell's store and puts a reference in `slice`.
fn import(
    target: &Target,
    kind: Kind,
    kotlin: &dyn SecretStore,
    dwell: &dyn SecretStore,
    slice: &mut Map<String, Value>,
    notes: &mut Vec<String>,
) {
    let label = target.label;
    let value = match kind {
        Kind::Plain(value) => value.to_string(),
        Kind::KotlinSecret(kotlin_id) => match kotlin.get(kotlin_id) {
            Ok(Some(secret)) if !secret.trim().is_empty() => secret,
            Ok(_) => {
                notes.push(format!("{label}: the Kotlin app has nothing stored under ScreenSaverApp:{kotlin_id}; not imported."));
                return;
            }
            Err(error) => {
                notes.push(format!("{label}: couldn't read ScreenSaverApp:{kotlin_id} ({error}); enter it again."));
                return;
            }
        },
    };
    let id = secret_id(target.widget, target.field);
    match dwell.set(&id, &value) {
        Ok(()) => {
            slice.insert(target.field.to_string(), secrets::reference(&id));
            notes.push(format!("{label}: moved to the secret store as \"{id}\"."));
        }
        // Never fall back to plain text in the settings file.
        Err(error) => notes.push(format!("{label}: couldn't be stored securely ({error}); enter it again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use crate::settings::Config;
    use serde_json::json;

    /// Shaped like a real Kotlin file; every value is made up.
    fn sample() -> Value {
        json!({
            "activeProfileId": "current",
            "profiles": [ { "id": "work", "name": "Work", "description": "x", "kind": "BuiltIn", "version": 1,
                "settings": { "mode": "Console", "enabledWidgetIds": ["com.droidslife.screensaver.clock"] } } ],
            "isDarkTheme": true,
            "is24HourFormat": false,
            "enabledWidgetIds": ["com.droidslife.screensaver.clock", "com.droidslife.screensaver.todos"],
            "widgetConfigs": {
                "com.droidslife.screensaver.weather": {
                    "city": "Springfield",
                    "provider": "weatherapi",
                    "apiKey": "widget.com.droidslife.screensaver.weather.apiKey"
                },
                "com.droidslife.screensaver.todos": {
                    "provider": "todoist",
                    "apiToken": "widget.com.droidslife.screensaver.todos.apiToken",
                    "hideDone": true
                },
                "com.droidslife.screensaver.expenses": {
                    "backendUrl": "https://expenses.example.invalid",
                    "fastiflyApiKey": "widget.com.droidslife.screensaver.expenses.fastiflyApiKey"
                },
                "com.droidslife.screensaver.clock": { "variant": "developer", "provider": "weatherapi" },
                "com.droidslife.screensaver.calendar": {
                    "provider": "ics",
                    "icsUrl": "https://calendar.example.invalid/private-feed/basic.ics",
                    "heatmap": true
                },
                "com.droidslife.screensaver.pomodoro": { "workMinutes": 25 }
            },
            "widgetSecretVersions": { "widget.com.droidslife.screensaver.weather.apiKey": 3 },
            "idleTimeoutSeconds": 420,
            "trayIconEnabled": true,
            "startWithSystem": false,
            "backendBaseUrl": "",
            "backendApiKeySecretId": "backend.apiKey",
            "weatherApiKeySecretId": "weather.apiKey",
            "mode": "Console",
            "showSeconds": true,
            "showDate": false,
            "widgetLayouts": { "com.droidslife.screensaver.clock": { "col": 0, "row": 0, "cols": 4, "rows": 4 } },
            "rightClickHidesDashboard": false,
            "suppressWhenFullscreen": false
        })
    }

    fn kotlin_store() -> MemoryStore {
        MemoryStore::with(&[
            ("widget.com.droidslife.screensaver.weather.apiKey", "made-up-weather-key"),
            ("widget.com.droidslife.screensaver.todos.apiToken", "made-up-todoist-token"),
            ("widget.com.droidslife.screensaver.expenses.fastiflyApiKey", "made-up-expenses-key"),
        ])
    }

    #[test]
    fn imports_preferences_and_picks_the_layout() {
        let outcome = from_kotlin(&sample(), &kotlin_store(), &MemoryStore::default());
        let settings = &outcome.settings;
        assert_eq!(settings.location.city, "Springfield");
        assert!(!settings.clock.hour24);
        assert!(settings.clock.seconds);
        assert!(!settings.clock.date);
        assert_eq!(settings.idle.timeout_seconds, 420);
        assert!(!settings.idle.suppress_when_fullscreen);
        assert!(!settings.right_click_hides);
        assert_eq!(settings.active_layout, "console");
        assert_eq!(settings.active_since, None);
        assert!(settings.layouts.is_empty());
        assert!(Config::validate(settings.clone()).is_ok());
    }

    #[test]
    fn secrets_move_to_the_store_and_only_references_remain() {
        let dwell = MemoryStore::default();
        let outcome = from_kotlin(&sample(), &kotlin_store(), &dwell);
        let widgets = &outcome.settings.widgets;
        assert_eq!(widgets["todos"], json!({ "provider": "todoist", "apiToken": { "secret": "todos.apiToken" }, "hideDone": true }));
        assert_eq!(widgets["calendar"]["icsUrl"], json!({ "secret": "calendar.icsUrl" }));
        assert_eq!(widgets["calendar"]["provider"], "ics");
        assert_eq!(widgets["time-weather"], json!({ "weatherApiKey": { "secret": "time-weather.weatherApiKey" } }));
        assert_eq!(widgets["pomodoro"], json!({ "workMinutes": 25 }));
        assert!(!widgets.contains_key("expenses"));

        assert_eq!(dwell.ids(), vec!["calendar.icsUrl", "time-weather.weatherApiKey", "todos.apiToken"]);
        assert_eq!(dwell.get("todos.apiToken").unwrap().as_deref(), Some("made-up-todoist-token"));
        assert_eq!(dwell.get("calendar.icsUrl").unwrap().as_deref(), Some("https://calendar.example.invalid/private-feed/basic.ics"));

        let written = serde_json::to_string(&outcome.settings).unwrap();
        for secret in ["made-up", "private-feed", "expenses.example"] {
            assert!(!written.contains(secret), "{secret} leaked into settings");
        }
        let notes = outcome.notes.join("\n");
        for secret in ["made-up", "private-feed"] {
            assert!(!notes.contains(secret), "{secret} leaked into the notes");
        }
        assert!(notes.contains("weatherapi"), "{notes}");
    }

    #[test]
    fn unreadable_kotlin_secrets_are_reported_not_invented() {
        let dwell = MemoryStore::default();
        let outcome = from_kotlin(&sample(), &MemoryStore::default(), &dwell);
        assert!(!outcome.settings.widgets["todos"].as_object().unwrap().contains_key("apiToken"));
        // The plain ICS URL needs no Kotlin store.
        assert_eq!(dwell.ids(), vec!["calendar.icsUrl"]);
        assert!(outcome.notes.iter().any(|note| note.contains("todos.apiToken") && note.contains("not imported")));
    }

    #[test]
    fn a_store_that_refuses_keeps_secrets_out_of_the_file() {
        let outcome = from_kotlin(&sample(), &kotlin_store(), &crate::secrets::NoSecrets);
        let written = serde_json::to_string(&outcome.settings).unwrap();
        assert!(!written.contains("private-feed"));
        assert!(!written.contains("\"secret\""));
        assert!(outcome.notes.iter().any(|note| note.contains("calendar.icsUrl") && note.contains("enter it again")));
    }

    #[test]
    fn sparse_and_legacy_files_import() {
        let outcome = from_kotlin(
            &json!({ "idleTimeoutMinutes": 0, "widgetConfigs": { "com.droidslife.screensaver.clock": { "city": "Shelbyville|America/Chicago", "variant": "clock" } } }),
            &MemoryStore::default(),
            &MemoryStore::default(),
        );
        assert_eq!(outcome.settings.location.city, "Shelbyville");
        assert_eq!(outcome.settings.idle.timeout_seconds, 30);
        assert_eq!(outcome.settings.active_layout, "clock");
        assert!(outcome.settings.widgets.is_empty());

        let empty = from_kotlin(&json!({}), &MemoryStore::default(), &MemoryStore::default());
        assert_eq!(empty.settings.location.city, FALLBACK_CITY);
        assert_eq!(empty.settings.active_layout, DEFAULT_LAYOUT);
    }

    #[test]
    fn local_todos_are_imported_once_and_never_overwrite() {
        use crate::widgets::todos::local;
        let root = std::env::temp_dir().join(format!("dwell-migrate-todos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (kotlin, dwell) = (root.join("widget-data"), root.join("dwell"));
        assert!(import_local_todos(&kotlin, &dwell).contains("no local list"));

        let folder = kotlin.join(local::KOTLIN_DIR);
        std::fs::create_dir_all(&folder).unwrap();
        let list = r#"[{"id":"todo-1","text":"Made-up chore","done":false,"createdAt":1,"updatedAt":1}]"#;
        std::fs::write(folder.join(format!("{}.json", local::KOTLIN_KEY_HASH)), serde_json::to_string(list).unwrap()).unwrap();
        let note = import_local_todos(&kotlin, &dwell);
        assert!(note.contains("imported 1 task"), "{note}");
        assert!(!note.contains("Made-up chore"), "task titles stay out of migration.txt");
        assert_eq!(local::load(&dwell.join(local::FILE)).unwrap().unwrap()[0].title, "Made-up chore");

        assert!(import_local_todos(&kotlin, &dwell).contains("already exists"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pomodoro_history_is_imported_once_and_never_overwrites() {
        use crate::widgets::pomodoro::ledger;
        let root = std::env::temp_dir().join(format!("dwell-migrate-pomodoro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (kotlin, dwell) = (root.join("widget-data"), root.join("dwell"));
        assert!(import_pomodoro_log(&kotlin, &dwell).contains("no pomodoro history"));

        let folder = kotlin.join(ledger::KOTLIN_DIR);
        std::fs::create_dir_all(&folder).unwrap();
        let history = r#"{"days":{"2026-12-06":{"sessions":[{"startEpochMillis":1765000000000,"label":"Made-up label","durationSeconds":1500}]}}}"#;
        std::fs::write(folder.join(format!("{}.json", ledger::KOTLIN_KEY_HASH)), serde_json::to_string(history).unwrap()).unwrap();
        let note = import_pomodoro_log(&kotlin, &dwell);
        assert!(note.contains("imported 1 completed round"), "{note}");
        let saved = std::fs::read_to_string(dwell.join(ledger::FILE)).unwrap();
        assert!(!saved.contains("Made-up label"), "labels aren't kept");
        assert_eq!(ledger::load(&dwell.join(ledger::FILE)).unwrap().unwrap().sessions[0].seconds, 1500);

        assert!(import_pomodoro_log(&kotlin, &dwell).contains("already exists"));
        std::fs::write(folder.join(format!("{}.json", ledger::KOTLIN_KEY_HASH)), "not json").unwrap();
        std::fs::remove_file(dwell.join(ledger::FILE)).unwrap();
        assert!(import_pomodoro_log(&kotlin, &dwell).contains("not imported"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_legacy_app_wide_weather_key_is_used_when_widgets_have_none() {
        let kotlin = MemoryStore::with(&[("weather.apiKey", "made-up-legacy-key")]);
        let dwell = MemoryStore::default();
        from_kotlin(&json!({ "weatherApiKeySecretId": "weather.apiKey" }), &kotlin, &dwell);
        assert_eq!(dwell.get("time-weather.weatherApiKey").unwrap().as_deref(), Some("made-up-legacy-key"));
    }
}
