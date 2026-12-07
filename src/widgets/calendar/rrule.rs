//! RRULE (RFC 5545 3.3.10), the subset calendars actually send.
//!
//! Supported: `FREQ` = DAILY, WEEKLY, MONTHLY, YEARLY; `INTERVAL`, `COUNT`,
//! `UNTIL` (date, floating or UTC), `WKST`; `BYDAY` (plain weekdays for every
//! frequency, with an ordinal such as `2MO` / `-1FR` for MONTHLY, and for
//! YEARLY together with `BYMONTH`); `BYMONTHDAY` (also negative);
//! `BYMONTH`; `BYSETPOS` ("last weekday of the month").
//!
//! Not supported, so `parse` refuses the rule and the event shows its first
//! date only: SECONDLY / MINUTELY / HOURLY, `BYYEARDAY`, `BYWEEKNO`,
//! `BYHOUR` / `BYMINUTE` / `BYSECOND`, `BYDAY` ordinals within a whole year,
//! `RSCALE` / `SKIP`, and unknown parts.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    Date(NaiveDate),
    Floating(NaiveDateTime),
    Utc(NaiveDateTime),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub freq: Freq,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<Until>,
    /// (ordinal, weekday); ordinal 0 means every such weekday.
    pub by_day: Vec<(i32, Weekday)>,
    pub by_month_day: Vec<i32>,
    pub by_month: Vec<u32>,
    pub by_set_pos: Vec<i32>,
    pub week_start: Weekday,
}

/// Generating more than this many periods means the series is far older
/// than any window we show, or degenerate.
const MAX_PERIODS: u64 = 200_000;
const MAX_STARTS: usize = 20_000;

pub fn parse(text: &str) -> Result<Rule, String> {
    let mut rule = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
        by_month_day: Vec::new(),
        by_month: Vec::new(),
        by_set_pos: Vec::new(),
        week_start: Weekday::Mon,
    };
    let mut freq = None;
    for part in text.trim().split(';').filter(|part| !part.trim().is_empty()) {
        let (key, value) = part.split_once('=').ok_or_else(|| format!("\"{part}\" is not NAME=VALUE"))?;
        let key = key.trim().to_ascii_uppercase();
        let value = value.trim();
        let list = || value.split(',').map(str::trim).filter(|item| !item.is_empty());
        match key.as_str() {
            "FREQ" => {
                freq = Some(match value.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    other => return Err(format!("FREQ={other}")),
                })
            }
            "INTERVAL" => rule.interval = value.parse().ok().filter(|n| *n >= 1).ok_or("INTERVAL")?,
            "COUNT" => rule.count = Some(value.parse().ok().filter(|n| *n >= 1).ok_or("COUNT")?),
            "UNTIL" => rule.until = Some(parse_until(value).ok_or("UNTIL")?),
            "WKST" => rule.week_start = weekday(value).ok_or("WKST")?,
            "BYDAY" => {
                for item in list() {
                    let split = item.len().checked_sub(2).ok_or("BYDAY")?;
                    let day = weekday(&item[split..]).ok_or("BYDAY")?;
                    let ordinal = match &item[..split] {
                        "" => 0,
                        number => number.trim_start_matches('+').parse::<i32>().ok().filter(|n| *n != 0 && n.abs() <= 53).ok_or("BYDAY")?,
                    };
                    rule.by_day.push((ordinal, day));
                }
            }
            "BYMONTHDAY" => {
                for item in list() {
                    rule.by_month_day.push(item.parse().ok().filter(|n: &i32| *n != 0 && n.abs() <= 31).ok_or("BYMONTHDAY")?);
                }
            }
            "BYMONTH" => {
                for item in list() {
                    rule.by_month.push(item.parse().ok().filter(|n| (1..=12).contains(n)).ok_or("BYMONTH")?);
                }
            }
            "BYSETPOS" => {
                for item in list() {
                    rule.by_set_pos.push(item.parse().ok().filter(|n: &i32| *n != 0 && n.abs() <= 366).ok_or("BYSETPOS")?);
                }
            }
            // Vendor extensions don't change the dates.
            other if other.starts_with("X-") => {}
            other => return Err(other.to_string()),
        }
    }
    rule.freq = freq.ok_or("no FREQ")?;
    let ordinals = rule.by_day.iter().any(|(ordinal, _)| *ordinal != 0);
    match rule.freq {
        Freq::Daily | Freq::Weekly if ordinals => return Err("BYDAY ordinal".into()),
        Freq::Yearly if !rule.by_day.is_empty() && rule.by_month.is_empty() => return Err("BYDAY across a year".into()),
        _ => {}
    }
    Ok(rule)
}

fn parse_until(value: &str) -> Option<Until> {
    let date = NaiveDate::parse_from_str(value.get(..8)?, "%Y%m%d").ok()?;
    let rest = &value[8..];
    if rest.is_empty() {
        return Some(Until::Date(date));
    }
    let (time, utc) = match rest.strip_suffix(['Z', 'z']) {
        Some(time) => (time, true),
        None => (rest, false),
    };
    let time = chrono::NaiveTime::parse_from_str(time.strip_prefix(['T', 't'])?, "%H%M%S").ok()?;
    let at = date.and_time(time);
    Some(if utc { Until::Utc(at) } else { Until::Floating(at) })
}

pub fn weekday(code: &str) -> Option<Weekday> {
    Some(match code.trim().to_ascii_uppercase().as_str() {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 { NaiveDate::from_ymd_opt(year + 1, 1, 1) } else { NaiveDate::from_ymd_opt(year, month + 1, 1) };
    next.and_then(|next| next.pred_opt()).map_or(28, |last| last.day())
}

pub fn weekdays_in_month(year: i32, month: u32, day: Weekday) -> Vec<NaiveDate> {
    (1..=days_in_month(year, month))
        .filter_map(|n| NaiveDate::from_ymd_opt(year, month, n))
        .filter(|date| date.weekday() == day)
        .collect()
}

pub struct Expansion {
    /// Wall-clock starts in the series' own zone, from DTSTART on, sorted.
    pub starts: Vec<NaiveDateTime>,
    /// Stopped by a safety limit before reaching `horizon`.
    pub truncated: bool,
}

/// The starts of a series up to `horizon` (inclusive), beginning with
/// DTSTART itself, which RFC 5545 always counts as the first instance.
/// Periods that end before `from` may be skipped when no COUNT needs them;
/// the caller filters to its window. `to_utc` places a wall-clock start for
/// a UTC `UNTIL`.
pub fn expand(
    rule: &Rule,
    start: NaiveDateTime,
    horizon: NaiveDateTime,
    from: NaiveDateTime,
    to_utc: &dyn Fn(NaiveDateTime) -> NaiveDateTime,
) -> Expansion {
    let mut starts = Vec::new();
    let mut expansion = Expansion { starts: Vec::new(), truncated: false };
    if start > horizon {
        return expansion;
    }
    starts.push(start);
    let mut emitted: u64 = 1;
    let done = |emitted: u64| rule.count.is_some_and(|count| emitted >= count as u64);
    if done(emitted) {
        expansion.starts = starts;
        return expansion;
    }
    let interval = rule.interval as i64;
    // Skip whole periods before the window when nothing needs counting.
    let skip = if rule.count.is_some() || from <= start {
        0
    } else {
        let gap = from.date() - start.date();
        let periods = match rule.freq {
            Freq::Daily => gap.num_days() / interval,
            Freq::Weekly => gap.num_days() / (7 * interval),
            Freq::Monthly => months_between(start.date(), from.date()) / interval,
            Freq::Yearly => (from.year() - start.year()) as i64 / interval,
        };
        (periods - 2).max(0) as u64
    };
    let week_one = week_start(start.date(), rule.week_start);
    for period in skip.. {
        if period - skip > MAX_PERIODS || starts.len() >= MAX_STARTS {
            expansion.truncated = true;
            break;
        }
        let step = period as i64 * interval;
        let (first_day, mut days) = match rule.freq {
            Freq::Daily => {
                let Some(day) = start.date().checked_add_signed(Duration::days(step)) else { break };
                (day, daily(rule, day))
            }
            Freq::Weekly => {
                let Some(monday) = week_one.checked_add_signed(Duration::days(7 * step)) else { break };
                (monday, weekly(rule, monday, start.date()))
            }
            Freq::Monthly => {
                let Some((year, month)) = add_months(start.date(), step) else { break };
                let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else { break };
                (first, monthly(rule, year, month, start.date()))
            }
            Freq::Yearly => {
                let year = start.year() as i64 + step;
                let Some(first) = i32::try_from(year).ok().and_then(|year| NaiveDate::from_ymd_opt(year, 1, 1)) else { break };
                (first, yearly(rule, first.year(), start.date()))
            }
        };
        if first_day > horizon.date() {
            break;
        }
        days.sort_unstable();
        days.dedup();
        let days = set_positions(days, &rule.by_set_pos);
        for day in days {
            let at = day.and_time(start.time());
            if at <= start {
                continue;
            }
            let past_until = match rule.until {
                Some(Until::Date(last)) => day > last,
                Some(Until::Floating(last)) => at > last,
                Some(Until::Utc(last)) if start.time() == chrono::NaiveTime::MIN && last.time() == chrono::NaiveTime::MIN => day > last.date(),
                Some(Until::Utc(last)) => to_utc(at) > last,
                None => false,
            };
            if past_until || at > horizon {
                expansion.starts = starts;
                return expansion;
            }
            starts.push(at);
            emitted += 1;
            if done(emitted) {
                expansion.starts = starts;
                return expansion;
            }
        }
    }
    expansion.starts = starts;
    expansion
}

fn months_between(a: NaiveDate, b: NaiveDate) -> i64 {
    (b.year() as i64 - a.year() as i64) * 12 + b.month() as i64 - a.month() as i64
}

fn add_months(date: NaiveDate, months: i64) -> Option<(i32, u32)> {
    let index = date.year() as i64 * 12 + date.month0() as i64 + months;
    Some((i32::try_from(index.div_euclid(12)).ok()?, index.rem_euclid(12) as u32 + 1))
}

fn week_start(date: NaiveDate, first: Weekday) -> NaiveDate {
    let back = (7 + date.weekday().num_days_from_monday() - first.num_days_from_monday()) % 7;
    date - Duration::days(back as i64)
}

fn month_ok(rule: &Rule, day: NaiveDate) -> bool {
    rule.by_month.is_empty() || rule.by_month.contains(&day.month())
}

fn month_day_ok(rule: &Rule, day: NaiveDate) -> bool {
    let last = days_in_month(day.year(), day.month()) as i32;
    rule.by_month_day.is_empty()
        || rule.by_month_day.iter().any(|n| if *n > 0 { *n == day.day() as i32 } else { last + 1 + n == day.day() as i32 })
}

fn weekday_ok(rule: &Rule, day: NaiveDate) -> bool {
    rule.by_day.is_empty() || rule.by_day.iter().any(|(_, weekday)| *weekday == day.weekday())
}

fn daily(rule: &Rule, day: NaiveDate) -> Vec<NaiveDate> {
    if month_ok(rule, day) && month_day_ok(rule, day) && weekday_ok(rule, day) {
        vec![day]
    } else {
        Vec::new()
    }
}

fn weekly(rule: &Rule, week: NaiveDate, start: NaiveDate) -> Vec<NaiveDate> {
    (0..7)
        .map(|offset| week + Duration::days(offset))
        .filter(|day| {
            let on_day = if rule.by_day.is_empty() { day.weekday() == start.weekday() } else { weekday_ok(rule, *day) };
            on_day && month_ok(rule, *day) && month_day_ok(rule, *day)
        })
        .collect()
}

/// Days of one month picked by BYMONTHDAY and/or BYDAY; the start's day of
/// the month when neither is given (skipped where the month is too short).
fn days_of_month(rule: &Rule, year: i32, month: u32, start: NaiveDate) -> Vec<NaiveDate> {
    let last = days_in_month(year, month) as i32;
    let by_month_day: Vec<NaiveDate> = rule
        .by_month_day
        .iter()
        .filter_map(|n| {
            let day = if *n > 0 { *n } else { last + 1 + n };
            (day >= 1 && day <= last).then(|| NaiveDate::from_ymd_opt(year, month, day as u32)).flatten()
        })
        .collect();
    let by_day: Vec<NaiveDate> = rule
        .by_day
        .iter()
        .flat_map(|(ordinal, weekday)| {
            let all = weekdays_in_month(year, month, *weekday);
            match *ordinal {
                0 => all,
                n if n > 0 => all.get(n as usize - 1).copied().into_iter().collect(),
                n => all.len().checked_sub(n.unsigned_abs() as usize).and_then(|at| all.get(at).copied()).into_iter().collect(),
            }
        })
        .collect();
    match (rule.by_month_day.is_empty(), rule.by_day.is_empty()) {
        (false, false) => by_month_day.into_iter().filter(|day| by_day.contains(day)).collect(),
        (false, true) => by_month_day,
        (true, false) => by_day,
        (true, true) => NaiveDate::from_ymd_opt(year, month, start.day()).into_iter().collect(),
    }
}

fn monthly(rule: &Rule, year: i32, month: u32, start: NaiveDate) -> Vec<NaiveDate> {
    if !rule.by_month.is_empty() && !rule.by_month.contains(&month) {
        return Vec::new();
    }
    days_of_month(rule, year, month, start)
}

fn yearly(rule: &Rule, year: i32, start: NaiveDate) -> Vec<NaiveDate> {
    let months = if rule.by_month.is_empty() { vec![start.month()] } else { rule.by_month.clone() };
    months.into_iter().flat_map(|month| days_of_month(rule, year, month, start)).collect()
}

fn set_positions(days: Vec<NaiveDate>, positions: &[i32]) -> Vec<NaiveDate> {
    if positions.is_empty() {
        return days;
    }
    let mut picked: Vec<NaiveDate> = positions
        .iter()
        .filter_map(|position| {
            let at = if *position > 0 { *position as usize - 1 } else { days.len().checked_sub(position.unsigned_abs() as usize)? };
            days.get(at).copied()
        })
        .collect();
    picked.sort_unstable();
    picked.dedup();
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    fn run(rule: &str, start: &str, horizon: &str) -> Vec<String> {
        let rule = parse(rule).unwrap();
        expand(&rule, at(start), at(horizon), at(start), &|local| local).starts.iter().map(|s| s.format("%Y-%m-%d %H:%M").to_string()).collect()
    }

    fn dates(rule: &str, start: &str, horizon: &str) -> Vec<String> {
        run(rule, start, horizon).into_iter().map(|s| s[..10].to_string()).collect()
    }

    #[test]
    fn unsupported_parts_are_refused_not_guessed() {
        for rule in [
            "FREQ=HOURLY",
            "FREQ=YEARLY;BYWEEKNO=20",
            "FREQ=YEARLY;BYYEARDAY=100",
            "FREQ=DAILY;BYHOUR=9,17",
            "FREQ=YEARLY;BYDAY=20MO",
            "FREQ=WEEKLY;BYDAY=1MO",
            "INTERVAL=2",
            "FREQ=MONTHLY;RSCALE=HEBREW",
            "FREQ=DAILY;BYMONTH=13",
        ] {
            assert!(parse(rule).is_err(), "{rule}");
        }
        assert!(parse("FREQ=WEEKLY;X-NAME=1;").is_ok());
    }

    #[test]
    fn daily_with_interval_and_count() {
        assert_eq!(dates("FREQ=DAILY;INTERVAL=2;COUNT=3", "2026-06-01 09:00", "2027-01-01 00:00"), ["2026-06-01", "2026-06-03", "2026-06-05"]);
    }

    #[test]
    fn weekly_byday_counts_dtstart_first() {
        // June 1 2026 is a Monday.
        let got = dates("FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=6", "2026-06-01 09:00", "2027-01-01 00:00");
        assert_eq!(got, ["2026-06-01", "2026-06-03", "2026-06-05", "2026-06-08", "2026-06-10", "2026-06-12"]);
    }

    #[test]
    fn biweekly_respects_week_start() {
        // Every other week on Tue and Sun. With WKST=MO the Sunday belongs to
        // the same week as the Tuesday before it; with WKST=SU to the next.
        let monday = dates("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO", "1997-08-05 09:00", "1998-01-01 00:00");
        assert_eq!(monday, ["1997-08-05", "1997-08-10", "1997-08-19", "1997-08-24"]);
        let sunday = dates("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU", "1997-08-05 09:00", "1998-01-01 00:00");
        assert_eq!(sunday, ["1997-08-05", "1997-08-17", "1997-08-19", "1997-08-31"]);
    }

    #[test]
    fn monthly_ordinal_weekdays() {
        // Second Tuesday and last Friday of each month.
        assert_eq!(dates("FREQ=MONTHLY;BYDAY=2TU;COUNT=3", "2026-01-13 10:00", "2027-01-01 00:00"), ["2026-01-13", "2026-02-10", "2026-03-10"]);
        assert_eq!(dates("FREQ=MONTHLY;BYDAY=-1FR;COUNT=3", "2026-01-30 10:00", "2027-01-01 00:00"), ["2026-01-30", "2026-02-27", "2026-03-27"]);
    }

    #[test]
    fn monthly_on_the_31st_skips_short_months() {
        assert_eq!(dates("FREQ=MONTHLY;COUNT=4", "2026-01-31 10:00", "2027-01-01 00:00"), ["2026-01-31", "2026-03-31", "2026-05-31", "2026-07-31"]);
        assert_eq!(dates("FREQ=MONTHLY;BYMONTHDAY=-1;COUNT=3", "2026-01-31 10:00", "2027-01-01 00:00"), ["2026-01-31", "2026-02-28", "2026-03-31"]);
    }

    #[test]
    fn last_weekday_of_the_month_with_setpos() {
        let got = dates("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=3", "2026-01-30 17:00", "2027-01-01 00:00");
        // Jan 30 (Fri), Feb 27 (Fri), Mar 31 (Tue).
        assert_eq!(got, ["2026-01-30", "2026-02-27", "2026-03-31"]);
    }

    #[test]
    fn yearly_birthdays_and_leap_days() {
        assert_eq!(dates("FREQ=YEARLY", "2020-07-14 00:00", "2023-01-01 00:00"), ["2020-07-14", "2021-07-14", "2022-07-14"]);
        assert_eq!(dates("FREQ=YEARLY", "2024-02-29 00:00", "2029-01-01 00:00"), ["2024-02-29", "2028-02-29"]);
        // US Thanksgiving.
        assert_eq!(dates("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH", "2025-11-27 12:00", "2027-01-01 00:00"), ["2025-11-27", "2026-11-26"]);
    }

    #[test]
    fn until_is_inclusive_and_understands_utc() {
        assert_eq!(dates("FREQ=DAILY;UNTIL=20260604", "2026-06-01 09:00", "2027-01-01 00:00").len(), 4);
        assert_eq!(dates("FREQ=DAILY;UNTIL=20260604T090000", "2026-06-01 09:00", "2027-01-01 00:00").len(), 4);
        // A UTC UNTIL compared through the zone: 09:00 at UTC+2 is 07:00 UTC.
        let rule = parse("FREQ=DAILY;UNTIL=20260603T070000Z").unwrap();
        let got = expand(&rule, at("2026-06-01 09:00"), at("2027-01-01 00:00"), at("2026-06-01 09:00"), &|local| local - Duration::hours(2));
        assert_eq!(got.starts.len(), 3);
    }

    #[test]
    fn old_series_still_reach_today() {
        // Kotlin capped expansion at 366 steps from DTSTART, so a daily
        // standup from 2019 never reached 2026.
        let rule = parse("FREQ=DAILY").unwrap();
        let got = expand(&rule, at("2019-01-07 09:30"), at("2026-12-09 00:00"), at("2026-12-07 00:00"), &|local| local);
        let tail: Vec<String> = got.starts.iter().rev().take(2).map(|s| s.to_string()).collect();
        assert_eq!(tail, ["2026-12-08 09:30:00", "2026-12-07 09:30:00"]);
        assert!(!got.truncated);
        // A COUNT is honoured from the very first instance.
        let counted = parse("FREQ=WEEKLY;COUNT=10").unwrap();
        assert_eq!(expand(&counted, at("2019-01-07 09:30"), at("2026-12-09 00:00"), at("2026-12-07 00:00"), &|l| l).starts.len(), 10);
    }

    #[test]
    fn daily_byday_is_a_filter() {
        assert_eq!(dates("FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR;COUNT=6", "2026-06-05 09:00", "2027-01-01 00:00"), [
            "2026-06-05",
            "2026-06-08",
            "2026-06-09",
            "2026-06-10",
            "2026-06-11",
            "2026-06-12"
        ]);
    }
}
