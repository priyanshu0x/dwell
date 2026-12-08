//! Time-based layout switching.
//!
//! A rule says "show layout L on these weekdays from HH:MM to HH:MM". When
//! `to` is not after `from` the window runs past midnight into the next day
//! (`from == to` means a full 24 hours); `days` name the day the window
//! starts. When rules overlap, the one listed first wins.
//!
//! A manual choice (tray, `V`, the settings screen) wins until the next boundary,
//! i.e. the next moment any rule starts or ends. After that the rules decide
//! again, and outside every rule the last manual choice is shown.

use chrono::{Datelike, Duration, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};

/// A rule as written in settings.json.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleSpec {
    pub layout: String,
    /// Empty means every day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<String>,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub layout: String,
    /// Monday first.
    days: [bool; 7],
    from: NaiveTime,
    to: NaiveTime,
}

impl Rule {
    pub fn parse(spec: &RuleSpec) -> Result<Rule, String> {
        let mut days = [spec.days.is_empty(); 7];
        for name in &spec.days {
            match name.trim().to_lowercase().as_str() {
                "mon" | "monday" => days[0] = true,
                "tue" | "tuesday" => days[1] = true,
                "wed" | "wednesday" => days[2] = true,
                "thu" | "thursday" => days[3] = true,
                "fri" | "friday" => days[4] = true,
                "sat" | "saturday" => days[5] = true,
                "sun" | "sunday" => days[6] = true,
                "weekdays" => days[..5].iter_mut().for_each(|day| *day = true),
                "weekend" | "weekends" => days[5..].iter_mut().for_each(|day| *day = true),
                "daily" | "every day" => days = [true; 7],
                other => {
                    return Err(format!(
                        "unknown day \"{other}\" (use mon..sun, weekdays, weekend or daily)"
                    ))
                }
            }
        }
        Ok(Rule { layout: spec.layout.clone(), days, from: parse_time(&spec.from)?, to: parse_time(&spec.to)? })
    }

    /// Start and end of every window that starts within `span` days of `at`.
    fn windows_near(&self, at: NaiveDateTime, span: i64) -> impl Iterator<Item = (NaiveDateTime, NaiveDateTime)> + '_ {
        let length = if self.to > self.from {
            self.to - self.from
        } else {
            // Past midnight; equal times are a whole day.
            Duration::days(1) - (self.from - self.to)
        };
        (-span..=span).filter_map(move |offset| {
            let date = at.date() + Duration::days(offset);
            if !self.days[date.weekday().num_days_from_monday() as usize] {
                return None;
            }
            let start = date.and_time(self.from);
            Some((start, start + length))
        })
    }

    fn active_at(&self, at: NaiveDateTime) -> bool {
        self.windows_near(at, 1).any(|(start, end)| start <= at && at < end)
    }
}

/// "HH:MM", 00:00 to 24:00 (24:00 is midnight at the end of the day).
fn parse_time(text: &str) -> Result<NaiveTime, String> {
    let bad = || format!("time \"{text}\" is not HH:MM (00:00 to 24:00)");
    let (hours, minutes) = text.trim().split_once(':').ok_or_else(bad)?;
    let hours: u32 = hours.parse().map_err(|_| bad())?;
    let minutes: u32 = minutes.parse().map_err(|_| bad())?;
    if hours == 24 && minutes == 0 {
        return Ok(NaiveTime::MIN);
    }
    NaiveTime::from_hms_opt(hours, minutes, 0).ok_or_else(bad)
}

/// A week either way covers every window that can contain `at`.
const SEARCH_DAYS: i64 = 8;

fn boundaries(rules: &[Rule], at: NaiveDateTime) -> impl Iterator<Item = NaiveDateTime> + '_ {
    rules.iter().flat_map(move |rule| rule.windows_near(at, SEARCH_DAYS).flat_map(|(start, end)| [start, end]))
}

/// The latest moment at or before `at` when some rule started or ended.
pub fn last_boundary(rules: &[Rule], at: NaiveDateTime) -> Option<NaiveDateTime> {
    boundaries(rules, at).filter(|moment| *moment <= at).max()
}

/// The next moment after `at` when some rule starts or ends.
pub fn next_boundary(rules: &[Rule], at: NaiveDateTime) -> Option<NaiveDateTime> {
    boundaries(rules, at).filter(|moment| *moment > at).min()
}

/// The layout to show at `now`. `chosen` is the last manual choice, made at
/// `chosen_at` (None: never chosen by hand, e.g. a fresh or imported file).
pub fn resolve<'a>(rules: &'a [Rule], chosen: &'a str, chosen_at: Option<NaiveDateTime>, now: NaiveDateTime) -> &'a str {
    let manual_still_wins = match (chosen_at, last_boundary(rules, now)) {
        (Some(at), Some(boundary)) => at >= boundary,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if manual_still_wins {
        return chosen;
    }
    rules.iter().find(|rule| rule.active_at(now)).map_or(chosen, |rule| rule.layout.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn rule(layout: &str, days: &[&str], from: &str, to: &str) -> Rule {
        Rule::parse(&RuleSpec {
            layout: layout.to_string(),
            days: days.iter().map(|day| day.to_string()).collect(),
            from: from.to_string(),
            to: to.to_string(),
        })
        .unwrap()
    }

    /// 2026-12-07 is a Monday.
    fn at(day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(hour, minute, 0).unwrap()
    }

    #[test]
    fn rules_apply_on_their_days_and_hours() {
        let rules = [rule("focus", &["weekdays"], "09:00", "12:00")];
        assert_eq!(resolve(&rules, "clock", None, at(7, 10, 0)), "focus");
        assert_eq!(resolve(&rules, "clock", None, at(7, 8, 59)), "clock");
        // The end is exclusive.
        assert_eq!(resolve(&rules, "clock", None, at(7, 12, 0)), "clock");
        // Saturday.
        assert_eq!(resolve(&rules, "clock", None, at(12, 10, 0)), "clock");
    }

    #[test]
    fn first_listed_rule_wins_an_overlap() {
        let rules = [rule("focus", &[], "09:00", "12:00"), rule("everyday", &[], "08:00", "18:00")];
        assert_eq!(resolve(&rules, "clock", None, at(7, 10, 0)), "focus");
        assert_eq!(resolve(&rules, "clock", None, at(7, 8, 30)), "everyday");
        assert_eq!(resolve(&rules, "clock", None, at(7, 13, 0)), "everyday");
    }

    #[test]
    fn windows_cross_midnight_from_their_start_day() {
        // Friday night into Saturday morning.
        let rules = [rule("clock", &["fri"], "22:00", "06:00")];
        assert_eq!(resolve(&rules, "sidecar", None, at(11, 23, 0)), "clock");
        assert_eq!(resolve(&rules, "sidecar", None, at(12, 5, 59)), "clock");
        assert_eq!(resolve(&rules, "sidecar", None, at(12, 6, 0)), "sidecar");
        // Thursday night is not covered.
        assert_eq!(resolve(&rules, "sidecar", None, at(10, 23, 0)), "sidecar");
        // Early Friday belongs to Thursday's (absent) window.
        assert_eq!(resolve(&rules, "sidecar", None, at(11, 3, 0)), "sidecar");
    }

    #[test]
    fn equal_times_mean_the_whole_day() {
        let rules = [rule("weather", &["sun"], "00:00", "00:00")];
        assert_eq!(resolve(&rules, "sidecar", None, at(13, 0, 0)), "weather");
        assert_eq!(resolve(&rules, "sidecar", None, at(13, 23, 59)), "weather");
        assert_eq!(resolve(&rules, "sidecar", None, at(14, 0, 0)), "sidecar");
        let midnight = [rule("weather", &[], "00:00", "24:00")];
        assert_eq!(resolve(&midnight, "sidecar", None, at(9, 15, 0)), "weather");
    }

    #[test]
    fn manual_choice_wins_until_the_next_boundary() {
        let rules = [rule("focus", &["weekdays"], "09:00", "12:00")];
        // Switched by hand at 10:00 during the focus window.
        let chosen_at = Some(at(7, 10, 0));
        assert_eq!(resolve(&rules, "clock", chosen_at, at(7, 11, 59)), "clock");
        // 12:00 ends the window: a boundary, so the rules decide again, and
        // outside every rule the manual choice is what remains.
        assert_eq!(resolve(&rules, "clock", chosen_at, at(7, 12, 30)), "clock");
        // Tuesday 09:00 starts a window: the override has expired.
        assert_eq!(resolve(&rules, "clock", chosen_at, at(8, 9, 30)), "focus");
    }

    #[test]
    fn manual_choice_before_a_window_expires_when_it_starts() {
        let rules = [rule("focus", &[], "09:00", "12:00")];
        let chosen_at = Some(at(7, 8, 0));
        assert_eq!(resolve(&rules, "weather", chosen_at, at(7, 8, 59)), "weather");
        assert_eq!(resolve(&rules, "weather", chosen_at, at(7, 9, 0)), "focus");
    }

    #[test]
    fn manual_choice_without_rules_always_wins() {
        assert_eq!(resolve(&[], "clock", Some(at(7, 8, 0)), at(9, 8, 0)), "clock");
        assert_eq!(resolve(&[], "clock", None, at(9, 8, 0)), "clock");
    }

    #[test]
    fn boundaries_include_starts_and_ends() {
        let rules = [rule("clock", &["fri"], "22:00", "06:00")];
        assert_eq!(next_boundary(&rules, at(11, 12, 0)), Some(at(11, 22, 0)));
        assert_eq!(next_boundary(&rules, at(11, 22, 0)), Some(at(12, 6, 0)));
        assert_eq!(last_boundary(&rules, at(12, 7, 0)), Some(at(12, 6, 0)));
        assert_eq!(next_boundary(&[], at(11, 12, 0)), None);
    }

    #[test]
    fn bad_rules_are_reported() {
        let spec = |days: &[&str], from: &str| RuleSpec {
            layout: "x".into(),
            days: days.iter().map(|day| day.to_string()).collect(),
            from: from.into(),
            to: "10:00".into(),
        };
        assert!(Rule::parse(&spec(&["funday"], "09:00")).unwrap_err().contains("funday"));
        assert!(Rule::parse(&spec(&[], "9am")).unwrap_err().contains("9am"));
        assert!(Rule::parse(&spec(&[], "24:30")).is_err());
        assert!(Rule::parse(&spec(&["Monday", "SAT"], "9:05")).is_ok());
    }
}
