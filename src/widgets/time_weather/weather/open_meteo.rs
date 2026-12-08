//! Open-Meteo, the default source: keyless, and fast. The city name is
//! geocoded once (the coordinates are cached with the last reading), then
//! one forecast call returns current conditions and five daily summaries.

use super::{percent_encode, Current, Day, Kind, Location, Report};
use chrono::NaiveDate;
use serde::Deserialize;

pub const SOURCE: &str = "Open-Meteo";

const FORECAST_DAYS: usize = 5;

pub struct Outcome {
    pub report: Result<Report, String>,
    /// Known even when the forecast call failed, so it can still be cached.
    pub location: Option<Location>,
}

pub fn fetch(agent: &ureq::Agent, city: &str, known: Option<&Location>) -> Outcome {
    let location = match known.filter(|place| place.query == city) {
        Some(place) => place.clone(),
        None => match geocode(agent, city) {
            Ok(place) => place,
            Err(err) => return Outcome { report: Err(err), location: None },
        },
    };
    let report = get(agent, &forecast_url(&location)).and_then(|body| parse_forecast(&body));
    Outcome { report, location: Some(location) }
}

fn get(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent
        .get(url)
        .header("User-Agent", super::USER_AGENT)
        .call()
        .map_err(|err| format!("Couldn't reach Open-Meteo: {err}"))?
        .body_mut()
        .read_to_string()
        .map_err(|err| format!("Couldn't read the Open-Meteo response: {err}"))
}

fn geocode(agent: &ureq::Agent, city: &str) -> Result<Location, String> {
    parse_geocode(city, &get(agent, &geocode_url(city))?)
}

/// Whether the place search knows `city`. `Err(None)` when it couldn't be
/// asked (offline), `Err(Some(message))` when it has no such place.
pub fn knows(agent: &ureq::Agent, city: &str) -> Result<(), Option<String>> {
    let body = get(agent, &geocode_url(city)).map_err(|_| None)?;
    match parse_geocode(city, &body) {
        Ok(_) => Ok(()),
        Err(message) if message.starts_with(NO_PLACE) => Err(Some(message)),
        Err(_) => Err(None),
    }
}

const NO_PLACE: &str = "No place called";

fn geocode_url(city: &str) -> String {
    format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=en&format=json",
        percent_encode(city.trim())
    )
}

fn forecast_url(place: &Location) -> String {
    // timezone=auto makes the daily rows the place's own calendar days, so
    // the first one is "today" there.
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.4}&longitude={:.4}\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,visibility,weather_code\
         &daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days={FORECAST_DAYS}",
        place.latitude, place.longitude
    )
}

fn parse_geocode(city: &str, body: &str) -> Result<Location, String> {
    let doc: GeoResponse =
        serde_json::from_str(body).map_err(|err| format!("Open-Meteo sent an unreadable place search: {err}"))?;
    // No match omits `results` entirely rather than sending an empty list.
    let hit = doc.results.into_iter().next().ok_or_else(|| format!("{NO_PLACE} \"{}\"", city.trim()))?;
    Ok(Location { query: city.to_string(), latitude: hit.latitude, longitude: hit.longitude })
}

pub fn parse_forecast(body: &str) -> Result<Report, String> {
    let doc: ForecastResponse =
        serde_json::from_str(body).map_err(|err| format!("Open-Meteo sent an unreadable forecast: {err}"))?;
    let now = doc.current.ok_or_else(|| "Open-Meteo returned no current conditions".to_string())?;
    let temp_c = now.temperature_2m.ok_or_else(|| "Open-Meteo returned no temperature".to_string())?;
    let code = now.weather_code.map(|code| code as i32);

    let current = Current {
        temp_c,
        feels_like_c: now.apparent_temperature,
        humidity: now.relative_humidity_2m.map(|value| value.round() as i32),
        wind_kph: now.wind_speed_10m,
        vis_km: now.visibility.map(|metres| metres / 1000.0),
        kind: code.map_or(Kind::Cloud, kind),
        condition: code.map(condition).unwrap_or_default().to_string(),
    };

    let days = match doc.daily {
        Some(daily) => daily
            .time
            .iter()
            .enumerate()
            .filter_map(|(index, date)| {
                let at = |values: &[Option<f64>]| values.get(index).copied().flatten();
                Some(Day {
                    date: NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?,
                    high: at(&daily.temperature_2m_max)?.round() as i32,
                    low: at(&daily.temperature_2m_min)?.round() as i32,
                    kind: at(&daily.weather_code).map_or(Kind::Cloud, |code| kind(code as i32)),
                })
            })
            .take(FORECAST_DAYS)
            .collect(),
        None => Vec::new(),
    };

    Ok(Report { current, days, source: SOURCE.to_string() })
}

/// Buckets WMO weather interpretation codes.
fn kind(code: i32) -> Kind {
    match code {
        0 | 1 => Kind::Sun,
        2 => Kind::Partly,
        3 => Kind::Cloud,
        45 | 48 => Kind::Fog,
        51..=57 | 61..=67 | 80..=82 => Kind::Rain,
        71..=77 | 85 | 86 => Kind::Snow,
        95..=99 => Kind::Thunder,
        _ => Kind::Cloud,
    }
}

/// Short wording: it has to fit the Console variant's status pill.
fn condition(code: i32) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 => "Fog",
        48 => "Rime fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing drizzle",
        61 => "Light rain",
        63 => "Rain",
        65 => "Heavy rain",
        66 | 67 => "Freezing rain",
        71 => "Light snow",
        73 => "Snow",
        75 => "Heavy snow",
        77 => "Snow grains",
        80 | 81 => "Showers",
        82 => "Heavy showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96..=99 => "Thunder, hail",
        _ => "",
    }
}

#[derive(Deserialize)]
struct GeoResponse {
    #[serde(default)]
    results: Vec<GeoHit>,
}

#[derive(Deserialize)]
struct GeoHit {
    latitude: f64,
    longitude: f64,
}

#[derive(Deserialize)]
struct ForecastResponse {
    current: Option<ForecastCurrent>,
    daily: Option<ForecastDaily>,
}

// Open-Meteo sends null for a variable the chosen weather model lacks.
#[derive(Deserialize)]
struct ForecastCurrent {
    temperature_2m: Option<f64>,
    apparent_temperature: Option<f64>,
    relative_humidity_2m: Option<f64>,
    wind_speed_10m: Option<f64>,
    visibility: Option<f64>,
    weather_code: Option<f64>,
}

#[derive(Deserialize)]
struct ForecastDaily {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    weather_code: Vec<Option<f64>>,
    #[serde(default)]
    temperature_2m_max: Vec<Option<f64>>,
    #[serde(default)]
    temperature_2m_min: Vec<Option<f64>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from the live API (Berlin, December 2026).
    const FORECAST: &str = r#"{"latitude":52.528915,"longitude":13.423877,"generationtime_ms":0.479,"utc_offset_seconds":3600,"timezone":"Europe/Berlin","timezone_abbreviation":"GMT+1","elevation":46.0,"current_units":{"time":"iso8601","interval":"seconds","temperature_2m":"°C","apparent_temperature":"°C","relative_humidity_2m":"%","wind_speed_10m":"km/h","visibility":"m","weather_code":"wmo code"},"current":{"time":"2026-12-07T11:45","interval":900,"temperature_2m":1.2,"apparent_temperature":-2.3,"relative_humidity_2m":92,"wind_speed_10m":9.3,"visibility":19860.00,"weather_code":3},"daily_units":{"time":"iso8601","weather_code":"wmo code","temperature_2m_max":"°C","temperature_2m_min":"°C"},"daily":{"time":["2026-12-07","2026-12-08","2026-12-09","2026-12-10","2026-12-11"],"weather_code":[77,61,61,61,80],"temperature_2m_max":[1.8,6.1,5.6,6.5,3.3],"temperature_2m_min":[-0.8,0.7,0.6,2.7,0.6]}}"#;
    const GEOCODE: &str = r#"{"results":[{"id":2950159,"name":"Berlin","latitude":52.52437,"longitude":13.41053,"elevation":74.0,"feature_code":"PPLC","country_code":"DE","timezone":"Europe/Berlin","population":3426354,"country":"Germany","admin1":"State of Berlin"}],"generationtime_ms":0.113}"#;
    const NO_MATCH: &str = r#"{"generationtime_ms":0.039935112}"#;

    #[test]
    fn parses_current_conditions() {
        let report = parse_forecast(FORECAST).unwrap();
        assert_eq!(report.source, "Open-Meteo");
        assert_eq!(
            report.current,
            Current {
                temp_c: 1.2,
                feels_like_c: Some(-2.3),
                humidity: Some(92),
                wind_kph: Some(9.3),
                vis_km: Some(19.86),
                kind: Kind::Cloud,
                condition: "Overcast".to_string(),
            }
        );
    }

    #[test]
    fn parses_five_forecast_days() {
        let days = parse_forecast(FORECAST).unwrap().days;
        assert_eq!(days.len(), 5);
        assert_eq!(days[0].date, NaiveDate::from_ymd_opt(2026, 12, 7).unwrap());
        assert_eq!((days[0].high, days[0].low, days[0].kind), (2, -1, Kind::Snow));
        assert_eq!((days[1].high, days[1].low, days[1].kind), (6, 1, Kind::Rain));
        assert_eq!(days[4].kind, Kind::Rain);
    }

    #[test]
    fn null_readings_are_missing_not_zero() {
        let body = r#"{"current":{"temperature_2m":20.5,"apparent_temperature":null,"relative_humidity_2m":null,
            "wind_speed_10m":null,"visibility":null,"weather_code":null},
            "daily":{"time":["2026-12-07","2026-12-08"],"weather_code":[null,0],
            "temperature_2m_max":[null,10.4],"temperature_2m_min":[1,2]}}"#;
        let report = parse_forecast(body).unwrap();
        assert_eq!(report.current.feels_like_c, None);
        assert_eq!(report.current.vis_km, None);
        assert_eq!(report.current.kind, Kind::Cloud);
        assert_eq!(report.current.condition, "");
        // A day without a high is dropped rather than shown as 0°.
        assert_eq!(report.days.len(), 1);
        assert_eq!((report.days[0].high, report.days[0].kind), (10, Kind::Sun));
    }

    #[test]
    fn missing_current_block_is_an_error() {
        assert!(parse_forecast(r#"{"daily":{"time":[]}}"#).is_err());
        assert!(parse_forecast(r#"{"error":true,"reason":"Latitude must be in range"}"#).is_err());
        assert!(parse_forecast("<html>").is_err());
    }

    #[test]
    fn geocode_takes_the_first_hit_and_remembers_the_query() {
        let place = parse_geocode("Berlin", GEOCODE).unwrap();
        assert_eq!(place, Location { query: "Berlin".into(), latitude: 52.52437, longitude: 13.41053 });
        assert_eq!(parse_geocode(" Atlantis ", NO_MATCH).unwrap_err(), "No place called \"Atlantis\"");
    }

    #[test]
    fn urls_encode_the_city_and_round_coordinates() {
        assert_eq!(
            geocode_url("São Paulo"),
            "https://geocoding-api.open-meteo.com/v1/search?name=S%C3%A3o%20Paulo&count=1&language=en&format=json"
        );
        let url = forecast_url(&Location { query: "x".into(), latitude: 52.524371, longitude: -13.4 });
        assert!(url.starts_with("https://api.open-meteo.com/v1/forecast?latitude=52.5244&longitude=-13.4000&current="));
        assert!(url.ends_with("&timezone=auto&forecast_days=5"));
    }

    #[test]
    fn wmo_codes_map_to_icon_buckets() {
        let cases = [
            (0, Kind::Sun),
            (1, Kind::Sun),
            (2, Kind::Partly),
            (3, Kind::Cloud),
            (45, Kind::Fog),
            (48, Kind::Fog),
            (51, Kind::Rain),
            (57, Kind::Rain),
            (63, Kind::Rain),
            (67, Kind::Rain),
            (71, Kind::Snow),
            (77, Kind::Snow),
            (81, Kind::Rain),
            (86, Kind::Snow),
            (95, Kind::Thunder),
            (99, Kind::Thunder),
            (42, Kind::Cloud),
        ];
        for (code, expected) in cases {
            assert_eq!(kind(code), expected, "WMO {code}");
        }
    }

    #[test]
    fn every_documented_code_has_a_short_label() {
        for code in [0, 1, 2, 3, 45, 48, 51, 53, 55, 56, 57, 61, 63, 65, 66, 67, 71, 73, 75, 77, 80, 81, 82, 85, 86, 95, 96, 99] {
            let label = condition(code);
            assert!(!label.is_empty() && label.len() <= 16, "WMO {code}: {label:?}");
        }
    }
}
