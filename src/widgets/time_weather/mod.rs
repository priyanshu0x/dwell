//! The time + weather widget (mockups/combined-widget-v2). Each variant
//! fills its tile; the mockup sizes are the SPEC minimums.

mod view;
mod weather;

use super::{Env, TileUse, VariantSpec, Widget, WidgetSpec};
use crate::{Dashboard, ForecastDay, TimeWeatherView, WeatherData};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const SPEC: WidgetSpec = WidgetSpec {
    id: "time-weather",
    name: "Time + weather",
    available: true,
    // Natural sizes 604 x 748 / 670 / 580 / 640, rounded up to whole steps.
    variants: &[
        VariantSpec { id: "sidecar", min_cols: 13, min_rows: 16 },
        VariantSpec { id: "console", min_cols: 13, min_rows: 15 },
        VariantSpec { id: "clock", min_cols: 13, min_rows: 13 },
        VariantSpec { id: "weather", min_cols: 13, min_rows: 14 },
    ],
    // Reserved for the WeatherAPI.com provider, which isn't ported yet.
    secret_fields: &["weatherApiKey"],
    validate: super::accept_any,
    // The city and units are shared settings, not this widget's.
    settings: &[],
};

/// For the settings screen. Blocking: run it off the UI thread.
pub fn knows_city(city: &str) -> Result<(), Option<String>> {
    weather::knows_city(city)
}

/// Long enough that reopening the dashboard reuses the last reading.
const WEATHER_TTL: Duration = Duration::from_secs(10 * 60);
/// Back-off after a failed fetch so an outage isn't retried every second.
const WEATHER_RETRY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct WeatherCache {
    city: String,
    report: Option<weather::Report>,
    location: Option<weather::Location>,
    fetched_at: Option<SystemTime>,
    last_attempt: Option<Instant>,
    loading: bool,
    error: Option<String>,
}

pub struct TimeWeather {
    zone_id: String,
    cache: WeatherCache,
    restored: bool,
    /// Filled by the fetch thread, drained on the UI thread in `update`.
    inbox: Arc<Mutex<Option<(String, weather::Fetched)>>>,
    forecast_changed: bool,
}

impl TimeWeather {
    pub fn new() -> TimeWeather {
        TimeWeather {
            zone_id: view::canonical_zone(iana_time_zone::get_timezone().unwrap_or_default()),
            cache: WeatherCache::default(),
            restored: false,
            inbox: Arc::new(Mutex::new(None)),
            forecast_changed: true,
        }
    }

    fn restore(&mut self, env: &Env) {
        self.restored = true;
        if let Some(saved) = weather::load_saved(&env.data_dir.join(weather::CACHE_FILE)) {
            self.cache = WeatherCache {
                city: saved.city,
                report: Some(saved.report),
                location: saved.location,
                fetched_at: Some(saved.fetched_at),
                ..WeatherCache::default()
            };
            self.forecast_changed = true;
        }
    }

    fn collect(&mut self, env: &Env) {
        let Some((city, fetched)) = self.inbox.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        let cache = &mut self.cache;
        // The city changed while this request was in flight.
        if cache.city != city {
            return;
        }
        cache.loading = false;
        if fetched.location.is_some() {
            cache.location = fetched.location;
        }
        match fetched.report {
            Ok(report) => {
                let fetched_at = SystemTime::now();
                if env.persist {
                    let saved = weather::Saved {
                        city: city.clone(),
                        fetched_at,
                        report: report.clone(),
                        location: cache.location.clone(),
                    };
                    weather::save(&env.data_dir.join(weather::CACHE_FILE), &saved);
                }
                cache.report = Some(report);
                cache.fetched_at = Some(fetched_at);
                cache.error = None;
            }
            Err(message) => cache.error = Some(message),
        }
        self.forecast_changed = true;
    }
}

/// A clock that was set backwards reads as "just fetched", never as an error.
fn age_of(at: SystemTime) -> Duration {
    at.elapsed().unwrap_or_default()
}

impl Widget for TimeWeather {
    fn spec(&self) -> &'static WidgetSpec {
        &SPEC
    }

    fn update(&mut self, env: &Env, tiles: &[TileUse], force: bool) {
        if !self.restored {
            self.restore(env);
        }
        self.collect(env);

        let city = env.settings.location.city.trim().to_string();
        let cache = &mut self.cache;
        if cache.loading {
            return;
        }
        // Also when the city is cleared, so no other place's reading stays up.
        if cache.city != city {
            *cache = WeatherCache { city: city.clone(), ..WeatherCache::default() };
            self.forecast_changed = true;
        }
        let wanted = tiles.iter().any(|tile| tile.variant.id != "clock");
        // No city, no request: the tile asks for one instead of guessing.
        if city.is_empty() || (!wanted && !force) {
            return;
        }
        let fresh = cache.fetched_at.is_some_and(|at| age_of(at) < WEATHER_TTL);
        let backing_off = cache.last_attempt.is_some_and(|at| at.elapsed() < WEATHER_RETRY);
        if !force && (backing_off || (fresh && cache.error.is_none())) {
            return;
        }
        cache.loading = true;
        cache.last_attempt = Some(Instant::now());
        let known = cache.location.clone();
        let inbox = self.inbox.clone();
        let wake = env.wake.clone();
        std::thread::spawn(move || {
            let fetched = weather::fetch(&city, known.as_ref());
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some((city, fetched));
            }
            wake.wake();
        });
    }

    fn render(&mut self, ui: &Dashboard, env: &Env, _tiles: &[TileUse], full: bool) {
        let settings = env.settings;
        let data = ui.global::<TimeWeatherView>();
        data.set_show_date(settings.clock.date);
        let city = settings.location.city.trim();
        data.set_place(city.to_uppercase().into());
        let notice = if city.is_empty() { view::location_notice() } else { view::Notice::default() };
        data.set_notice(notice.title.into());
        data.set_notice_body(notice.body.into());
        data.set_notice_action(notice.action.into());

        let now = chrono::Local::now();
        let clock = view::clock(now.naive_local(), settings.clock.hour24, settings.clock.seconds);
        data.set_full_date(now.format("%A, %-d %B").to_string().into());
        data.set_night(!(6..18).contains(&chrono::Timelike::hour(&now)));
        data.set_city(city.into());
        data.set_hours(chrono::Timelike::hour(&now) as i32);
        data.set_minutes(chrono::Timelike::minute(&now) as i32);
        data.set_time(clock.time.into());
        data.set_time_fit(clock.fit);
        let (font, weight, fit) = crate::win::clock_digits();
        if data.get_digits_font() != font {
            data.set_digits_font(font.into());
            data.set_digits_weight(weight);
            data.set_digits_fit(fit);
        }
        data.set_weekday(clock.weekday.into());
        data.set_date(clock.date.into());
        data.set_date_pretty(clock.date_pretty.into());
        data.set_zone_short(view::zone_short(&self.zone_id).into());
        data.set_zone_long(view::zone_long(&self.zone_id, now.offset().local_minus_utc()).into());

        let cache = &self.cache;
        let feed = match (&cache.report, &cache.error) {
            _ if city.is_empty() => view::Feed::Unset,
            (Some(report), error) => view::Feed::Ready {
                report,
                age: cache.fetched_at.map_or(Duration::ZERO, age_of),
                stale: error.is_some(),
            },
            (None, Some(error)) if !cache.loading => view::Feed::Failed(error),
            _ => view::Feed::Loading,
        };
        let weather = view::weather(feed, settings.units);
        data.set_status(weather.status.into());
        data.set_weather(WeatherData {
            live: weather.live,
            temp: weather.temp.into(),
            condition: weather.condition.into(),
            quiet: weather.quiet.into(),
            feels: weather.feels.into(),
            humidity: weather.humidity.into(),
            wind: weather.wind.into(),
            visibility: weather.visibility.into(),
            source: weather.source.into(),
            details: weather.details.into(),
            subtitle: weather.subtitle.into(),
            sync: weather.sync.into(),
            kind: weather.kind as i32,
        });

        // Replacing the model rebuilds the day cards; only do it when the
        // forecast may have changed.
        if full || self.forecast_changed {
            self.forecast_changed = false;
            let days: Vec<ForecastDay> = cache
                .report
                .as_ref()
                .filter(|_| !city.is_empty())
                .map(|report| view::forecast(&report.days, settings.units))
                .unwrap_or_default()
                .into_iter()
                .map(|day| ForecastDay {
                    name: day.name.into(),
                    high: day.high.into(),
                    low: day.low.into(),
                    kind: day.kind as i32,
                    today: day.today,
                })
                .collect();
            data.set_days(ModelRc::new(VecModel::from(days)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use crate::settings::Settings;
    use crate::widgets::Wake;
    use serde_json::Map;

    #[test]
    fn without_a_city_nothing_is_fetched_and_no_old_reading_shows() {
        let dir = std::env::temp_dir().join(format!("dwell-time-weather-unset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let report = weather::Report {
            current: weather::Current {
                temp_c: 20.0,
                feels_like_c: None,
                humidity: None,
                wind_kph: None,
                vis_km: None,
                kind: weather::Kind::Sun,
                condition: "Sunny".into(),
            },
            days: Vec::new(),
            source: "Open-Meteo".into(),
        };
        let saved = weather::Saved { city: "Springfield".into(), fetched_at: SystemTime::now(), report, location: None };
        weather::save(&dir.join(weather::CACHE_FILE), &saved);

        let (settings, options, secrets, wake) = (Settings::default(), Map::new(), MemoryStore::default(), Wake::new(|| {}));
        let env = Env { settings: &settings, options: &options, secrets: &secrets, data_dir: &dir, persist: false, daemon: false, wake: &wake };
        let tiles: Vec<TileUse> = SPEC.variants.iter().map(|variant| TileUse { variant, options: &options }).collect();
        let mut widget = TimeWeather::new();
        widget.update(&env, &tiles, true);
        assert!(!widget.cache.loading && widget.cache.last_attempt.is_none(), "no request without a city");
        assert!(widget.cache.report.is_none(), "another city's reading must not stay up");
        let _ = std::fs::remove_dir_all(dir);
    }
}
