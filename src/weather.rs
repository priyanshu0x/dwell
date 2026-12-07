//! wttr.in client: one `?format=j1` document carries both the current
//! conditions and a three-day forecast.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime};

pub const SOURCE_LABEL: &str = "wttr.in";

// wttr.in is community-run and regularly takes several seconds to answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// Icon buckets; the numeric values are the `kind` the UI switches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Sun = 0,
    Partly = 1,
    Cloud = 2,
    Fog = 3,
    Rain = 4,
    Snow = 5,
    Thunder = 6,
}

impl Kind {
    /// Buckets World Weather Online condition codes (what wttr.in reports).
    pub fn from_wwo(code: i32) -> Kind {
        match code {
            113 => Kind::Sun,
            116 => Kind::Partly,
            119 | 122 => Kind::Cloud,
            143 | 248 | 260 => Kind::Fog,
            176 | 263 | 266 | 281 | 284 | 293 | 296 | 299 | 302 | 305 | 308 | 311 | 314 | 353 | 356 | 359 => Kind::Rain,
            179 | 182 | 185 | 227 | 230 | 317 | 320 | 323 | 326 | 329 | 332 | 335 | 338 | 350 | 362 | 365 | 368
            | 371 | 374 | 377 => Kind::Snow,
            386 | 389 | 392 | 395 => Kind::Thunder,
            _ => Kind::Cloud,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Current {
    pub temp_c: f64,
    pub feels_like_c: Option<f64>,
    pub humidity: Option<i32>,
    pub wind_kph: Option<f64>,
    pub vis_km: Option<f64>,
    pub kind: Kind,
    pub condition: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Day {
    pub date: NaiveDate,
    pub high: i32,
    pub low: i32,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub current: Current,
    pub days: Vec<Day>,
}

/// The last good reading, kept beside the settings file so a fresh launch or
/// an offline one can show real numbers straight away.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub city: String,
    pub fetched_at: SystemTime,
    pub report: Report,
}

fn saved_path() -> std::path::PathBuf {
    crate::settings::path().with_file_name("weather-cache-rs.json")
}

pub fn load_saved() -> Option<Saved> {
    let text = std::fs::read_to_string(saved_path()).ok()?;
    serde_json::from_str(&text).ok()
}

/// Best effort: losing the cache only costs one "Loading" state next launch.
pub fn save(saved: &Saved) {
    if let Ok(text) = serde_json::to_string(saved) {
        let _ = std::fs::write(saved_path(), text);
    }
}

pub fn fetch(city: &str) -> Result<Report, String> {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .tls_config(tls)
        .build()
        .into();

    let body = agent
        .get(&request_url(city))
        // wttr.in serves ANSI art to curl/wget user agents; any other agent
        // gets the JSON document.
        .header("User-Agent", "Dwell/1.0 (+https://dwell.app)")
        .call()
        .map_err(|err| format!("Couldn't reach wttr.in: {err}"))?
        .body_mut()
        .read_to_string()
        .map_err(|err| format!("Couldn't read the wttr.in response: {err}"))?;
    parse(&body)
}

fn request_url(city: &str) -> String {
    // The location is the URL path; wttr.in expects "+" for spaces.
    let mut path = String::new();
    for byte in city.trim().bytes() {
        match byte {
            b' ' => path.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b',' | b'~' => path.push(byte as char),
            other => path.push_str(&format!("%{other:02X}")),
        }
    }
    format!("https://wttr.in/{path}?format=j1")
}

pub fn parse(body: &str) -> Result<Report, String> {
    let doc: WttrResponse =
        serde_json::from_str(body).map_err(|err| format!("wttr.in sent an unreadable response: {err}"))?;
    let now = doc
        .current_condition
        .first()
        .ok_or_else(|| "wttr.in returned no current conditions".to_string())?;

    let current = Current {
        temp_c: now.temp_c.trim().parse().unwrap_or(0.0),
        feels_like_c: number(&now.feels_like_c),
        humidity: number(&now.humidity),
        wind_kph: number(&now.windspeed_kmph),
        vis_km: number(&now.visibility),
        kind: number::<i32>(&now.weather_code).map_or(Kind::Cloud, Kind::from_wwo),
        condition: now.weather_desc.first().map(|d| d.value.trim().to_string()).unwrap_or_default(),
    };

    let days = doc
        .weather
        .iter()
        .filter_map(|day| {
            // Noon is the headline condition; sparse hourly data falls back
            // to the first sample.
            let headline = day.hourly.iter().find(|h| h.time == "1200").or_else(|| day.hourly.first());
            Some(Day {
                date: NaiveDate::parse_from_str(day.date.trim(), "%Y-%m-%d").ok()?,
                high: rounded(&day.maxtemp_c),
                low: rounded(&day.mintemp_c),
                kind: headline
                    .and_then(|h| number::<i32>(&h.weather_code))
                    .map_or(Kind::Cloud, Kind::from_wwo),
            })
        })
        .collect();

    Ok(Report { current, days })
}

fn number<T: std::str::FromStr>(raw: &Option<String>) -> Option<T> {
    raw.as_deref().and_then(|text| text.trim().parse().ok())
}

fn rounded(raw: &str) -> i32 {
    raw.trim().parse::<f64>().map_or(0, |value| value.round() as i32)
}

// wttr.in encodes every number as a string; only the fields the widget
// shows are declared.

#[derive(Deserialize)]
struct WttrResponse {
    #[serde(default)]
    current_condition: Vec<WttrCurrent>,
    #[serde(default)]
    weather: Vec<WttrDay>,
}

#[derive(Deserialize)]
struct WttrCurrent {
    #[serde(rename = "temp_C", default)]
    temp_c: String,
    #[serde(rename = "FeelsLikeC")]
    feels_like_c: Option<String>,
    humidity: Option<String>,
    #[serde(rename = "windspeedKmph")]
    windspeed_kmph: Option<String>,
    visibility: Option<String>,
    #[serde(rename = "weatherCode")]
    weather_code: Option<String>,
    #[serde(rename = "weatherDesc", default)]
    weather_desc: Vec<WttrValue>,
}

#[derive(Deserialize)]
struct WttrDay {
    date: String,
    #[serde(rename = "maxtempC", default)]
    maxtemp_c: String,
    #[serde(rename = "mintempC", default)]
    mintemp_c: String,
    #[serde(default)]
    hourly: Vec<WttrHourly>,
}

#[derive(Deserialize)]
struct WttrHourly {
    #[serde(default)]
    time: String,
    #[serde(rename = "weatherCode")]
    weather_code: Option<String>,
}

#[derive(Deserialize)]
struct WttrValue {
    value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "current_condition": [{
            "temp_C": "29", "FeelsLikeC": "28", "humidity": "48",
            "windspeedKmph": "6", "visibility": "3", "weatherCode": "143",
            "weatherDesc": [{ "value": " Mist " }]
        }],
        "weather": [
            { "date": "2026-05-29", "maxtempC": "45", "mintempC": "30",
              "hourly": [ { "time": "0", "weatherCode": "116" }, { "time": "1200", "weatherCode": "113" } ] },
            { "date": "2026-05-30", "maxtempC": "41.6", "mintempC": "24",
              "hourly": [ { "time": "0", "weatherCode": "296" } ] },
            { "date": "not-a-date", "maxtempC": "1", "mintempC": "1", "hourly": [] }
        ]
    }"#;

    #[test]
    fn parses_current_conditions() {
        let report = parse(SAMPLE).unwrap();
        assert_eq!(
            report.current,
            Current {
                temp_c: 29.0,
                feels_like_c: Some(28.0),
                humidity: Some(48),
                wind_kph: Some(6.0),
                vis_km: Some(3.0),
                kind: Kind::Fog,
                condition: "Mist".to_string(),
            }
        );
    }

    #[test]
    fn forecast_uses_noon_then_first_sample_and_skips_bad_dates() {
        let days = parse(SAMPLE).unwrap().days;
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].kind, Kind::Sun);
        assert_eq!((days[0].high, days[0].low), (45, 30));
        assert_eq!(days[1].kind, Kind::Rain);
        assert_eq!(days[1].high, 42);
    }

    #[test]
    fn missing_current_conditions_is_an_error() {
        assert!(parse(r#"{ "current_condition": [], "weather": [] }"#).is_err());
        assert!(parse("Unknown location").is_err());
    }

    #[test]
    fn url_encodes_the_city_as_a_path() {
        assert_eq!(request_url("New Delhi"), "https://wttr.in/New+Delhi?format=j1");
        assert_eq!(request_url("São Paulo"), "https://wttr.in/S%C3%A3o+Paulo?format=j1");
        assert_eq!(request_url("a/b?c"), "https://wttr.in/a%2Fb%3Fc?format=j1");
    }

    #[test]
    fn unknown_codes_fall_back_to_cloud() {
        assert_eq!(Kind::from_wwo(389), Kind::Thunder);
        assert_eq!(Kind::from_wwo(338), Kind::Snow);
        assert_eq!(Kind::from_wwo(9999), Kind::Cloud);
    }
}
