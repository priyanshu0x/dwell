//! The time + weather widget (mockups/combined-widget-v2). Each variant has
//! a fixed design size and is centred in its tile; see the SPEC minimums.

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
};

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

        let wanted = tiles.iter().any(|tile| tile.variant.id != "clock");
        if !wanted && !force {
            return;
        }
        let city = env.settings.location.city.trim().to_string();
        let cache = &mut self.cache;
        if cache.loading {
            return;
        }
        if cache.city != city {
            *cache = WeatherCache { city: city.clone(), ..WeatherCache::default() };
            self.forecast_changed = true;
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
        data.set_place(settings.location.city.trim().to_uppercase().into());

        let now = chrono::Local::now();
        let clock = view::clock(now.naive_local(), settings.clock.hour24, settings.clock.seconds);
        data.set_time(clock.time.into());
        data.set_time_fit(clock.fit);
        data.set_weekday(clock.weekday.into());
        data.set_date(clock.date.into());
        data.set_date_pretty(clock.date_pretty.into());
        data.set_zone_short(view::zone_short(&self.zone_id).into());
        data.set_zone_long(view::zone_long(&self.zone_id, now.offset().local_minus_utc()).into());

        let cache = &self.cache;
        let feed = match (&cache.report, &cache.error) {
            (Some(report), error) => view::Feed::Ready {
                report,
                age: cache.fetched_at.map_or(Duration::ZERO, age_of),
                stale: error.is_some(),
            },
            (None, Some(error)) if !cache.loading => view::Feed::Failed(error),
            _ => view::Feed::Loading,
        };
        let weather = view::weather(feed);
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
                .map(|report| view::forecast(&report.days))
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
