//! Weather for the configured city: Open-Meteo first, wttr.in when
//! Open-Meteo fails, plus the on-disk cache of the last good reading.

mod open_meteo;
mod wttr;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime};

const USER_AGENT: &str = "Dwell/1.0 (+https://dwell.app)";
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
    /// The provider that produced this reading, as shown in the widget.
    /// Caches written before Open-Meteo was added all came from wttr.in.
    #[serde(default = "wttr_source")]
    pub source: String,
}

fn wttr_source() -> String {
    wttr::SOURCE.to_string()
}

/// Geocoded coordinates for a configured city name, so Open-Meteo's place
/// search runs once per city rather than on every refresh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Location {
    /// The city exactly as configured; a different value means re-resolve.
    pub query: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// The last good reading, kept in the data directory so a fresh launch or
/// an offline one can show real numbers straight away.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub city: String,
    pub fetched_at: SystemTime,
    pub report: Report,
    #[serde(default)]
    pub location: Option<Location>,
}

pub const CACHE_FILE: &str = "weather-cache.json";

pub fn load_saved(path: &Path) -> Option<Saved> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Best effort: losing the cache only costs one "Loading" state next launch.
pub fn save(path: &Path, saved: &Saved) {
    if let Ok(text) = serde_json::to_string(saved) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

pub struct Fetched {
    pub report: Result<Report, String>,
    pub location: Option<Location>,
}

/// Blocking; run it off the UI thread.
pub fn fetch(city: &str, known: Option<&Location>) -> Fetched {
    let agent: ureq::Agent = crate::net::agent_config().timeout_global(Some(REQUEST_TIMEOUT)).build().into();

    let primary = open_meteo::fetch(&agent, city, known);
    let report = match primary.report {
        Ok(report) => Ok(report),
        Err(primary_error) => wttr::fetch(&agent, city).map_err(|_| primary_error),
    };
    Fetched { report, location: primary.location }
}

/// For the settings screen: is `city` a place the weather source can find?
/// Blocking. `Err(None)` means it couldn't be checked (offline).
pub fn knows_city(city: &str) -> Result<(), Option<String>> {
    let agent: ureq::Agent = crate::net::agent_config().timeout_global(Some(REQUEST_TIMEOUT)).build().into();
    open_meteo::knows(&agent, city)
}

/// Percent-encodes everything outside a conservative unreserved set, for
/// both URL paths and query values.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b',' | b'~' => out.push(byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_from_before_open_meteo_still_load() {
        let old = r#"{"city":"X","fetched_at":{"secs_since_epoch":1796635231,"nanos_since_epoch":0},
            "report":{"current":{"temp_c":20.0,"feels_like_c":null,"humidity":null,"wind_kph":null,
            "vis_km":null,"kind":"Sun","condition":"Sunny"},"days":[]}}"#;
        let saved: Saved = serde_json::from_str(old).unwrap();
        assert_eq!(saved.report.source, "wttr.in");
        assert_eq!(saved.location, None);
    }

    #[test]
    fn percent_encoding() {
        assert_eq!(percent_encode("New Delhi, IN"), "New%20Delhi,%20IN");
        assert_eq!(percent_encode("&x=1"), "%26x%3D1");
    }
}
