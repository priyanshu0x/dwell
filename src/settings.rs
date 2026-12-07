//! Reads the settings file the Kotlin app owns (`~/.screensaver/settings.json`)
//! so both builds honour the same city, clock format and idle timeout.
//!
//! Only the widget variant is ever written back, and it is patched into the
//! parsed document rather than re-serialised from a typed model, so fields
//! this port doesn't know about survive untouched.

use serde_json::{Map, Value};
use std::path::PathBuf;
use std::time::SystemTime;

const CLOCK_WIDGET_ID: &str = "com.droidslife.screensaver.clock";
const WEATHER_WIDGET_ID: &str = "com.droidslife.screensaver.weather";
pub const FALLBACK_CITY: &str = "Rewari";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Sidecar,
    Console,
    Clock,
    Weather,
}

impl Variant {
    pub const ALL: [Variant; 4] = [Variant::Sidecar, Variant::Console, Variant::Clock, Variant::Weather];

    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Variant {
        Self::ALL.get(index.max(0) as usize).copied().unwrap_or(Variant::Sidecar)
    }

    pub fn next(self) -> Variant {
        Self::from_index((self.index() + 1) % Self::ALL.len() as i32)
    }

    /// Config values as the Kotlin widget writes them. `developer` is its
    /// legacy name for the console variant.
    pub fn from_config(value: &str) -> Variant {
        match value {
            "console" | "developer" => Variant::Console,
            "clock" => Variant::Clock,
            "weather" => Variant::Weather,
            _ => Variant::Sidecar,
        }
    }

    pub fn config_value(self) -> &'static str {
        match self {
            Variant::Sidecar => "sidecar",
            Variant::Console => "console",
            Variant::Clock => "clock",
            Variant::Weather => "weather",
        }
    }

    pub fn needs_weather(self) -> bool {
        self != Variant::Clock
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub is_24_hour: bool,
    pub show_seconds: bool,
    pub show_date: bool,
    pub idle_timeout_secs: u64,
    pub tray_icon_enabled: bool,
    pub suppress_when_fullscreen: bool,
    pub right_click_hides: bool,
    pub variant: Variant,
    pub city: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            is_24_hour: true,
            show_seconds: false,
            show_date: true,
            idle_timeout_secs: 5 * 60,
            tray_icon_enabled: true,
            suppress_when_fullscreen: true,
            right_click_hides: true,
            variant: Variant::Sidecar,
            city: FALLBACK_CITY.to_string(),
        }
    }
}

impl Settings {
    pub fn from_json(root: &Value) -> Settings {
        let defaults = Settings::default();
        let flag = |key: &str, fallback: bool| root.get(key).and_then(Value::as_bool).unwrap_or(fallback);

        // `idleTimeoutMinutes` is the pre-seconds field; same clamp as the
        // Kotlin migration.
        let idle_timeout_secs = root
            .get("idleTimeoutSeconds")
            .and_then(Value::as_u64)
            .or_else(|| {
                root.get("idleTimeoutMinutes")
                    .and_then(Value::as_u64)
                    .map(|minutes| (minutes * 60).clamp(30, 240 * 60))
            })
            .unwrap_or(defaults.idle_timeout_secs);

        let widget_text = |widget: &str, key: &str| -> String {
            root.get("widgetConfigs")
                .and_then(|configs| configs.get(widget))
                .and_then(|config| config.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_string()
        };

        // Clock city wins, then the Weather widget's, then the app fallback.
        // Entries may be "City|Area/Zone"; only the city part is used here.
        let city = [widget_text(CLOCK_WIDGET_ID, "city"), widget_text(WEATHER_WIDGET_ID, "city")]
            .into_iter()
            .map(|raw| raw.split('|').next().unwrap_or_default().trim().to_string())
            .find(|city| !city.is_empty())
            .unwrap_or(defaults.city);

        Settings {
            is_24_hour: flag("is24HourFormat", defaults.is_24_hour),
            show_seconds: flag("showSeconds", defaults.show_seconds),
            show_date: flag("showDate", defaults.show_date),
            idle_timeout_secs,
            tray_icon_enabled: flag("trayIconEnabled", defaults.tray_icon_enabled),
            suppress_when_fullscreen: flag("suppressWhenFullscreen", defaults.suppress_when_fullscreen),
            right_click_hides: flag("rightClickHidesDashboard", defaults.right_click_hides),
            variant: Variant::from_config(&widget_text(CLOCK_WIDGET_ID, "variant")),
            city,
        }
    }
}

pub fn path() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".screensaver").join("settings.json")
}

pub fn modified() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|meta| meta.modified()).ok()
}

/// Missing or unreadable settings fall back to defaults, like the Kotlin codec.
pub fn load() -> Settings {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|root| Settings::from_json(&root))
        .unwrap_or_default()
}

pub fn save_variant(variant: Variant) -> std::io::Result<()> {
    let path = path();
    let mut root = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<Value>(&text)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Object(Map::new()),
        Err(err) => return Err(err),
    };
    set_variant(&mut root, variant)?;

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write-then-rename so a crash can't leave the shared file truncated.
    let staged = path.with_extension("json.tmp");
    std::fs::write(&staged, serde_json::to_string_pretty(&root)?)?;
    std::fs::rename(&staged, &path)
}

fn set_variant(root: &mut Value, variant: Variant) -> std::io::Result<()> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "settings.json has an unexpected shape");
    let configs = root
        .as_object_mut()
        .ok_or_else(invalid)?
        .entry("widgetConfigs")
        .or_insert_with(|| Value::Object(Map::new()));
    let clock = configs
        .as_object_mut()
        .ok_or_else(invalid)?
        .entry(CLOCK_WIDGET_ID)
        .or_insert_with(|| Value::Object(Map::new()));
    clock
        .as_object_mut()
        .ok_or_else(invalid)?
        .insert("variant".to_string(), Value::String(variant.config_value().to_string()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_document_uses_defaults() {
        assert_eq!(Settings::from_json(&json!({})), Settings::default());
    }

    #[test]
    fn reads_fields_and_prefers_clock_city() {
        let settings = Settings::from_json(&json!({
            "is24HourFormat": false,
            "showSeconds": true,
            "idleTimeoutSeconds": 90,
            "widgetConfigs": {
                "com.droidslife.screensaver.clock": { "variant": "developer", "city": " Pune |Asia/Kolkata" },
                "com.droidslife.screensaver.weather": { "city": "Rewari" }
            }
        }));
        assert!(!settings.is_24_hour);
        assert!(settings.show_seconds);
        assert_eq!(settings.idle_timeout_secs, 90);
        assert_eq!(settings.variant, Variant::Console);
        assert_eq!(settings.city, "Pune");
    }

    #[test]
    fn falls_back_to_weather_city_then_default() {
        let weather_only = Settings::from_json(&json!({
            "widgetConfigs": {
                "com.droidslife.screensaver.clock": { "city": "" },
                "com.droidslife.screensaver.weather": { "city": "Delhi" }
            }
        }));
        assert_eq!(weather_only.city, "Delhi");
        assert_eq!(Settings::from_json(&json!({ "widgetConfigs": {} })).city, FALLBACK_CITY);
    }

    #[test]
    fn migrates_legacy_idle_minutes() {
        assert_eq!(Settings::from_json(&json!({ "idleTimeoutMinutes": 2 })).idle_timeout_secs, 120);
        assert_eq!(Settings::from_json(&json!({ "idleTimeoutMinutes": 0 })).idle_timeout_secs, 30);
    }

    #[test]
    fn variant_patch_keeps_unknown_fields() {
        let mut root = json!({
            "profiles": [{ "id": "current" }],
            "widgetConfigs": {
                "com.droidslife.screensaver.clock": { "provider": "weatherapi", "variant": "console" },
                "com.droidslife.screensaver.todos": { "x": 1 }
            }
        });
        set_variant(&mut root, Variant::Weather).unwrap();
        assert_eq!(
            root,
            json!({
                "profiles": [{ "id": "current" }],
                "widgetConfigs": {
                    "com.droidslife.screensaver.clock": { "provider": "weatherapi", "variant": "weather" },
                    "com.droidslife.screensaver.todos": { "x": 1 }
                }
            })
        );
    }

    #[test]
    fn variant_patch_creates_missing_objects() {
        let mut root = json!({});
        set_variant(&mut root, Variant::Clock).unwrap();
        assert_eq!(root["widgetConfigs"][CLOCK_WIDGET_ID]["variant"], "clock");
    }

    #[test]
    fn variant_cycles_through_all_four() {
        let mut variant = Variant::Sidecar;
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(variant);
            variant = variant.next();
        }
        assert_eq!(seen, Variant::ALL);
        assert_eq!(variant, Variant::Sidecar);
    }
}
