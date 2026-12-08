//! Turns clock and weather state into the exact strings the widget shows.
//! Kept free of UI types so the wording and number formatting are testable.

use super::weather::{Day, Kind, Report};
use crate::settings::Units;
use chrono::{Datelike, NaiveDateTime, Timelike};
use std::time::Duration;

const MISSING: &str = "—";

#[derive(Debug, PartialEq)]
pub struct ClockView {
    pub time: String,
    /// Font scale that keeps wider strings (seconds, AM/PM) inside the slot
    /// a five-glyph "HH:MM" fills.
    pub fit: f32,
    pub weekday: String,
    pub date: String,
    pub date_pretty: String,
}

pub fn clock(now: NaiveDateTime, is_24_hour: bool, show_seconds: bool) -> ClockView {
    let time = format_time(now.hour(), now.minute(), now.second(), is_24_hour, show_seconds);
    let weekday = now.format("%a").to_string();
    let date = format!("{} {}", now.format("%b"), now.day());
    ClockView {
        fit: (5.0 / time.chars().count() as f32).min(1.0),
        time,
        date_pretty: format!("{weekday} · {date}"),
        weekday: weekday.to_uppercase(),
        date: date.to_uppercase(),
    }
}

pub fn format_time(hour: u32, minute: u32, second: u32, is_24_hour: bool, show_seconds: bool) -> String {
    let shown_hour = match (is_24_hour, hour % 12) {
        (true, _) => hour,
        (false, 0) => 12,
        (false, h) => h,
    };
    let mut text = format!("{shown_hour:02}:{minute:02}");
    if show_seconds {
        text.push_str(&format!(":{second:02}"));
    }
    if !is_24_hour {
        text.push_str(if hour < 12 { " AM" } else { " PM" });
    }
    text
}

/// "Asia/Kolkata" → "KOLKATA", for the console header.
pub fn zone_short(zone_id: &str) -> String {
    // chrono has no abbreviation data; these zones never change offset, so a fixed label is safe.
    let fixed = match zone_id {
        "Asia/Kolkata" => Some("IST"),
        "Asia/Tokyo" => Some("JST"),
        "Asia/Seoul" => Some("KST"),
        "Asia/Singapore" => Some("SGT"),
        "Asia/Dubai" => Some("GST"),
        "UTC" | "Etc/UTC" => Some("UTC"),
        _ => None,
    };
    if let Some(label) = fixed {
        return label.to_string();
    }
    let tail = zone_id.rsplit('/').next().unwrap_or_default().replace('_', " ");
    if tail.trim().is_empty() {
        "LOCAL".to_string()
    } else {
        tail.to_uppercase()
    }
}

/// Windows still reports a few pre-rename IANA ids.
pub fn canonical_zone(zone_id: String) -> String {
    match zone_id.as_str() {
        "Asia/Calcutta" => "Asia/Kolkata".to_string(),
        "Asia/Saigon" => "Asia/Ho_Chi_Minh".to_string(),
        "Asia/Katmandu" => "Asia/Kathmandu".to_string(),
        "Asia/Rangoon" => "Asia/Yangon".to_string(),
        "Europe/Kiev" => "Europe/Kyiv".to_string(),
        _ => zone_id,
    }
}

/// "Asia/Kolkata", +19800 → "Asia / Kolkata · GMT+5:30".
pub fn zone_long(zone_id: &str, utc_offset_secs: i32) -> String {
    let sign = if utc_offset_secs < 0 { '-' } else { '+' };
    let minutes = utc_offset_secs.abs() / 60;
    let offset = match (minutes / 60, minutes % 60) {
        (hours, 0) => format!("GMT{sign}{hours}"),
        (hours, rest) => format!("GMT{sign}{hours}:{rest:02}"),
    };
    let name = zone_id.replace('_', " ").replace('/', " / ");
    if name.trim().is_empty() {
        offset
    } else {
        format!("{name} · {offset}")
    }
}

/// What blocks the weather part, in the tile's words; empty when nothing does.
#[derive(Debug, Default, PartialEq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub action: String,
}

/// No city configured: the clock still runs, the weather part asks.
pub fn location_notice() -> Notice {
    Notice {
        title: "Set your location".to_string(),
        body: "Weather needs a city. Add it as \"location\" › \"city\" in settings.json; the clock works without it.".to_string(),
        action: "Open settings.json".to_string(),
    }
}

/// What the widget knows about the weather right now.
pub enum Feed<'a> {
    /// No city is configured, so nothing is fetched.
    Unset,
    Loading,
    /// `stale` means the latest refresh failed and this is the last good reading.
    Ready { report: &'a Report, age: Duration, stale: bool },
    Failed(&'a str),
}

#[derive(Debug, PartialEq)]
pub struct WeatherView {
    pub live: bool,
    pub temp: String,
    pub condition: String,
    pub quiet: String,
    pub feels: String,
    pub humidity: String,
    pub wind: String,
    pub visibility: String,
    pub source: String,
    pub details: String,
    pub subtitle: String,
    pub sync: String,
    pub kind: Kind,
    /// Footer warning; empty when everything is healthy.
    pub status: String,
}

/// Readings are fetched and cached in metric and converted here, so both
/// weather sources agree and switching units needs no new request.
fn degrees(celsius: f64, units: Units) -> String {
    match units {
        // Truncates toward zero, matching the Kotlin widget.
        Units::Metric => format!("{}°", celsius as i64),
        Units::Imperial => format!("{}°", (celsius * 9.0 / 5.0 + 32.0).round() as i64),
    }
}

const MILES_PER_KM: f64 = 0.621371;

fn speed(kph: f64, units: Units) -> String {
    match units {
        Units::Metric => format!("{} km/h", kph as i64),
        Units::Imperial => format!("{} mph", (kph * MILES_PER_KM).round() as i64),
    }
}

pub fn weather(feed: Feed, units: Units) -> WeatherView {
    match feed {
        Feed::Unset => placeholder("No location", "", "Set your location", "location not set"),
        Feed::Loading => placeholder("Loading", "", "Fetching weather...", "syncing…"),
        Feed::Failed(message) => {
            let subtitle = if message.trim().is_empty() { "Couldn't load weather" } else { message };
            placeholder("Unavailable", "weather unavailable", subtitle, "weather offline")
        }
        Feed::Ready { report, age, stale } => {
            let now = &report.current;
            let condition = if now.condition.is_empty() { "Weather".to_string() } else { now.condition.clone() };
            let feels = now.feels_like_c.map(|value| degrees(value, units));
            let humidity = now.humidity.map(|value| format!("{value}%"));
            let facts: Vec<String> = [
                feels.as_ref().map(|value| format!("feels {value}")),
                humidity.as_ref().map(|value| format!("humidity {value}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            let facts = facts.join(" · ");

            WeatherView {
                live: !stale,
                temp: degrees(now.temp_c, units),
                quiet: format!("{} outside", condition.to_lowercase()),
                details: capitalize(&facts),
                subtitle: if facts.is_empty() { condition.clone() } else { format!("{condition} · {facts}") },
                condition,
                feels: feels.unwrap_or_else(|| MISSING.to_string()),
                humidity: humidity.unwrap_or_else(|| MISSING.to_string()),
                wind: now.wind_kph.map_or(MISSING.to_string(), |value| speed(value, units)),
                visibility: now.vis_km.map_or(MISSING.to_string(), |km| format_visibility(km, units)),
                source: if stale { "Cache".to_string() } else { report.source.clone() },
                sync: if stale { "showing cached".to_string() } else { format_age(age) },
                kind: now.kind,
                status: if stale { "Weather offline - showing last update".to_string() } else { String::new() },
            }
        }
    }
}

fn placeholder(condition: &str, quiet: &str, subtitle: &str, sync: &str) -> WeatherView {
    WeatherView {
        live: false,
        temp: MISSING.to_string(),
        condition: condition.to_string(),
        quiet: quiet.to_string(),
        feels: MISSING.to_string(),
        humidity: MISSING.to_string(),
        wind: MISSING.to_string(),
        visibility: MISSING.to_string(),
        // No provider has answered yet, so there is none to name.
        source: MISSING.to_string(),
        details: String::new(),
        subtitle: subtitle.to_string(),
        sync: sync.to_string(),
        kind: Kind::Cloud,
        status: String::new(),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn format_visibility(km: f64, units: Units) -> String {
    let (value, unit) = match units {
        Units::Metric => (km, "km"),
        Units::Imperial => (km * MILES_PER_KM, "mi"),
    };
    if value >= 10.0 {
        format!("{} {unit}", value as i64)
    } else {
        format!("{:.1} {unit}", (value * 10.0).trunc() / 10.0)
    }
}

fn format_age(age: Duration) -> String {
    match age.as_secs() {
        0..=4 => "synced just now".to_string(),
        secs @ 5..=59 => format!("synced {secs}s ago"),
        secs @ 60..=3599 => format!("synced {}m ago", secs / 60),
        secs => format!("synced {}h ago", secs / 3600),
    }
}

#[derive(Debug, PartialEq)]
pub struct DayView {
    pub name: String,
    pub high: String,
    pub low: String,
    pub kind: Kind,
    pub today: bool,
}

pub fn forecast(days: &[Day], units: Units) -> Vec<DayView> {
    days.iter()
        .take(5)
        .enumerate()
        .map(|(index, day)| DayView {
            name: if index == 0 { "TODAY".to_string() } else { day.date.format("%a").to_string().to_uppercase() },
            high: degrees(day.high as f64, units),
            low: degrees(day.low as f64, units),
            kind: day.kind,
            today: index == 0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::weather::Current;
    use chrono::NaiveDate;

    fn report() -> Report {
        Report {
            current: Current {
                temp_c: 29.7,
                feels_like_c: Some(28.2),
                humidity: Some(48),
                wind_kph: Some(6.9),
                vis_km: Some(3.86),
                kind: Kind::Fog,
                condition: "Mist".to_string(),
            },
            days: vec![
                Day { date: NaiveDate::from_ymd_opt(2026, 5, 29).unwrap(), high: 45, low: 30, kind: Kind::Sun },
                Day { date: NaiveDate::from_ymd_opt(2026, 5, 30).unwrap(), high: 42, low: 24, kind: Kind::Rain },
            ],
            source: "Open-Meteo".to_string(),
        }
    }

    #[test]
    fn time_formats() {
        assert_eq!(format_time(4, 53, 9, true, false), "04:53");
        assert_eq!(format_time(16, 53, 9, true, true), "16:53:09");
        assert_eq!(format_time(0, 5, 0, false, false), "12:05 AM");
        assert_eq!(format_time(12, 5, 0, false, false), "12:05 PM");
        assert_eq!(format_time(23, 5, 7, false, true), "11:05:07 PM");
    }

    #[test]
    fn clock_strings_and_fit() {
        let now = NaiveDate::from_ymd_opt(2026, 5, 29).unwrap().and_hms_opt(4, 53, 0).unwrap();
        let plain = clock(now, true, false);
        assert_eq!(plain.time, "04:53");
        assert_eq!(plain.fit, 1.0);
        assert_eq!((plain.weekday.as_str(), plain.date.as_str()), ("FRI", "MAY 29"));
        assert_eq!(plain.date_pretty, "Fri · May 29");
        assert_eq!(clock(now, true, true).fit, 5.0 / 8.0);
    }

    #[test]
    fn zone_labels() {
        assert_eq!(zone_short("Asia/Kolkata"), "IST");
        assert_eq!(zone_short("Europe/Berlin"), "BERLIN");
        assert_eq!(canonical_zone("Asia/Calcutta".into()), "Asia/Kolkata");
        assert_eq!(zone_short("America/New_York"), "NEW YORK");
        assert_eq!(zone_short(""), "LOCAL");
        assert_eq!(zone_long("Asia/Kolkata", 19800), "Asia / Kolkata · GMT+5:30");
        assert_eq!(zone_long("America/New_York", -18000), "America / New York · GMT-5");
        assert_eq!(zone_long("", 0), "GMT+0");
    }

    #[test]
    fn live_weather_wording() {
        let report = report();
        let view = weather(Feed::Ready { report: &report, age: Duration::from_secs(12), stale: false }, Units::Metric);
        assert!(view.live);
        assert_eq!(view.temp, "29°");
        assert_eq!(view.quiet, "mist outside");
        assert_eq!(view.feels, "28°");
        assert_eq!(view.humidity, "48%");
        assert_eq!(view.wind, "6 km/h");
        assert_eq!(view.visibility, "3.8 km");
        assert_eq!(view.details, "Feels 28° · humidity 48%");
        assert_eq!(view.subtitle, "Mist · feels 28° · humidity 48%");
        assert_eq!(view.sync, "synced 12s ago");
        assert_eq!(view.source, "Open-Meteo");
        let mut fallback = report.clone();
        fallback.source = "wttr.in".to_string();
        let view = weather(Feed::Ready { report: &fallback, age: Duration::ZERO, stale: false }, Units::Metric);
        assert_eq!(view.source, "wttr.in");
        assert_eq!(view.status, "");
    }

    #[test]
    fn stale_weather_is_flagged_not_hidden() {
        let report = report();
        let view = weather(Feed::Ready { report: &report, age: Duration::from_secs(900), stale: true }, Units::Metric);
        assert!(!view.live);
        assert_eq!(view.temp, "29°");
        assert_eq!(view.source, "Cache");
        assert_eq!(view.sync, "showing cached");
        assert_eq!(view.status, "Weather offline - showing last update");
    }

    #[test]
    fn missing_optional_readings_show_a_dash() {
        let mut report = report();
        report.current.feels_like_c = None;
        report.current.humidity = None;
        report.current.wind_kph = None;
        report.current.vis_km = Some(12.9);
        report.current.condition = String::new();
        let view = weather(Feed::Ready { report: &report, age: Duration::ZERO, stale: false }, Units::Metric);
        assert_eq!((view.feels.as_str(), view.humidity.as_str(), view.wind.as_str()), ("—", "—", "—"));
        assert_eq!(view.visibility, "12 km");
        assert_eq!(view.details, "");
        assert_eq!(view.subtitle, "Weather");
        assert_eq!(view.sync, "synced just now");
    }

    #[test]
    fn loading_and_failed_placeholders() {
        let loading = weather(Feed::Loading, Units::Metric);
        assert_eq!((loading.temp.as_str(), loading.condition.as_str()), ("—", "Loading"));
        assert_eq!(loading.source, "—");
        let failed = weather(Feed::Failed(""), Units::Metric);
        assert_eq!(failed.condition, "Unavailable");
        assert_eq!(failed.subtitle, "Couldn't load weather");
        assert_eq!(weather(Feed::Failed("No route"), Units::Metric).subtitle, "No route");
    }

    #[test]
    fn an_unset_location_asks_for_one_and_shows_no_numbers() {
        let unset = weather(Feed::Unset, Units::Metric);
        assert!(!unset.live);
        assert_eq!((unset.temp.as_str(), unset.condition.as_str(), unset.source.as_str()), ("—", "No location", "—"));
        assert_eq!(unset.status, "");
        let notice = location_notice();
        assert!(notice.body.contains("\"location\" › \"city\"") && notice.body.contains("settings.json"));
        assert!(!notice.action.is_empty(), "the fix must be one click away");
    }

    #[test]
    fn imperial_units_convert_every_reading() {
        let report = report();
        let view = weather(Feed::Ready { report: &report, age: Duration::ZERO, stale: false }, Units::Imperial);
        // 29.7 °C, feels 28.2 °C, 6.9 km/h, 3.86 km.
        assert_eq!((view.temp.as_str(), view.feels.as_str()), ("85°", "83°"));
        assert_eq!((view.wind.as_str(), view.visibility.as_str()), ("4 mph", "2.3 mi"));
        assert_eq!(view.subtitle, "Mist · feels 83° · humidity 48%");
        let days = forecast(&report.days, Units::Imperial);
        assert_eq!((days[0].high.as_str(), days[0].low.as_str()), ("113°", "86°"));
        assert_eq!(degrees(-40.0, Units::Imperial), "-40°");
    }

    #[test]
    fn sync_age_buckets() {
        assert_eq!(format_age(Duration::from_secs(59)), "synced 59s ago");
        assert_eq!(format_age(Duration::from_secs(60)), "synced 1m ago");
        assert_eq!(format_age(Duration::from_secs(7200)), "synced 2h ago");
    }

    #[test]
    fn forecast_names_today_then_weekdays() {
        let days = forecast(&report().days, Units::Metric);
        assert_eq!(days[0].name, "TODAY");
        assert!(days[0].today);
        assert_eq!((days[0].high.as_str(), days[0].low.as_str()), ("45°", "30°"));
        assert_eq!(days[1].name, "SAT");
        assert!(!days[1].today);
    }
}
