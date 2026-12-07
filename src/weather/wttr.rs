//! wttr.in, the fallback: one `?format=j1` document carries both the current
//! conditions and a three-day forecast.

use super::{Current, Day, Kind, Report};
use chrono::NaiveDate;
use serde::Deserialize;

pub const SOURCE: &str = "wttr.in";

pub fn fetch(agent: &ureq::Agent, city: &str) -> Result<Report, String> {
    let body = agent
        .get(&request_url(city))
        // wttr.in serves ANSI art to curl/wget user agents; any other agent
        // gets the JSON document.
        .header("User-Agent", super::USER_AGENT)
        .call()
        .map_err(|err| format!("Couldn't reach wttr.in: {err}"))?
        .body_mut()
        .read_to_string()
        .map_err(|err| format!("Couldn't read the wttr.in response: {err}"))?;
    parse(&body)
}

fn request_url(city: &str) -> String {
    // The location is the URL path; wttr.in expects "+" for spaces.
    let path: Vec<String> = city.trim().split(' ').map(super::percent_encode).collect();
    format!("https://wttr.in/{}?format=j1", path.join("+"))
}

/// Buckets World Weather Online condition codes (what wttr.in reports).
fn kind(code: i32) -> Kind {
    match code {
        113 => Kind::Sun,
        116 => Kind::Partly,
        119 | 122 => Kind::Cloud,
        143 | 248 | 260 => Kind::Fog,
        176 | 263 | 266 | 281 | 284 | 293 | 296 | 299 | 302 | 305 | 308 | 311 | 314 | 353 | 356 | 359 => Kind::Rain,
        179 | 182 | 185 | 227 | 230 | 317 | 320 | 323 | 326 | 329 | 332 | 335 | 338 | 350 | 362 | 365 | 368 | 371
        | 374 | 377 => Kind::Snow,
        386 | 389 | 392 | 395 => Kind::Thunder,
        _ => Kind::Cloud,
    }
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
        kind: number::<i32>(&now.weather_code).map_or(Kind::Cloud, kind),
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
                kind: headline.and_then(|h| number::<i32>(&h.weather_code)).map_or(Kind::Cloud, kind),
            })
        })
        .collect();

    Ok(Report { current, days, source: SOURCE.to_string() })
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
        assert_eq!(report.source, "wttr.in");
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
        assert_eq!(kind(389), Kind::Thunder);
        assert_eq!(kind(338), Kind::Snow);
        assert_eq!(kind(9999), Kind::Cloud);
    }
}
