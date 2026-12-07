//! Turns parsed events into the occurrences that touch a window of days:
//! recurrences expanded in the event's own time zone, EXDATEs removed,
//! RDATEs added, RECURRENCE-ID overrides swapped in, cancelled events and
//! instances dropped. Timed occurrences come out in UTC, all-day ones as
//! dates, so the result doesn't depend on the viewer's zone until shown.

use super::ics::{Calendar, Event, Moment, Tz};
use super::rrule;
use super::zone::{self, Rules, Zone};
use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum When {
    /// `end` is exclusive.
    AllDay { first: NaiveDate, end: NaiveDate },
    /// UTC.
    Timed { start: NaiveDateTime, end: NaiveDateTime },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    pub title: String,
    pub location: String,
    pub when: When,
    /// Counts toward how busy a day is (not `TRANSP:TRANSPARENT`).
    pub busy: bool,
}

/// What couldn't be shown exactly; the tile says so instead of guessing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caveats {
    /// Series whose RRULE uses parts Dwell doesn't expand: only their
    /// first date (and RDATEs) are shown.
    pub unsupported_rules: usize,
    /// TZIDs that matched nothing; shown as local time.
    pub unknown_zones: BTreeSet<String>,
    /// Series cut short by a safety limit.
    pub truncated: usize,
}

pub struct Expanded {
    pub occurrences: Vec<Occurrence>,
    pub caveats: Caveats,
}

struct Zones<'a> {
    calendar: &'a Calendar,
    local: &'a Zone,
    known: HashMap<String, Option<Rc<Zone>>>,
    unknown: BTreeSet<String>,
}

impl<'a> Zones<'a> {
    fn named(&mut self, tzid: &str) -> Option<Rc<Zone>> {
        if let Some(known) = self.known.get(tzid) {
            return known.clone();
        }
        let found = self
            .calendar
            .zone_rules(tzid)
            .and_then(|rules| Rules::from_observances(rules.to_vec()))
            .map(Zone::Rules)
            .or_else(|| zone::simple(tzid))
            .or_else(|| zone::windows(tzid))
            .map(Rc::new);
        if found.is_none() {
            self.unknown.insert(tzid.to_string());
        }
        self.known.insert(tzid.to_string(), found.clone());
        found
    }

    fn to_utc(&mut self, at: NaiveDateTime, tz: &Tz) -> NaiveDateTime {
        match tz {
            Tz::Utc => at,
            Tz::Floating => self.local.to_utc(at),
            Tz::Named(id) => match self.named(id) {
                Some(zone) => zone.to_utc(at),
                None => self.local.to_utc(at),
            },
        }
    }
}

/// Every occurrence that overlaps the local days `[from, to)`.
pub fn expand(calendar: &Calendar, from: NaiveDate, to: NaiveDate, local: &Zone) -> Expanded {
    let mut zones = Zones { calendar, local, known: HashMap::new(), unknown: BTreeSet::new() };
    let window = Window {
        from,
        to,
        from_utc: local.to_utc(from.and_time(NaiveTime::MIN)),
        to_utc: local.to_utc(to.and_time(NaiveTime::MIN)),
    };
    let mut caveats = Caveats::default();
    let mut out = Vec::new();

    let mut overrides: HashMap<&str, Vec<(usize, &Event)>> = HashMap::new();
    for (index, event) in calendar.events.iter().enumerate() {
        if let (Some(uid), Some(_)) = (&event.uid, &event.recurrence_id) {
            overrides.entry(uid.as_str()).or_default().push((index, event));
        }
    }
    let mut used: BTreeSet<usize> = BTreeSet::new();
    let mut cancelled_series: BTreeSet<&str> = BTreeSet::new();

    for event in calendar.events.iter().filter(|event| event.recurrence_id.is_none()) {
        if event.cancelled {
            if let Some(uid) = &event.uid {
                cancelled_series.insert(uid);
            }
            continue;
        }
        let Some(start) = &event.start else { continue };
        let own: Vec<(usize, &Event)> = event.uid.as_deref().and_then(|uid| overrides.get(uid)).cloned().unwrap_or_default();
        if event.rrules.is_empty() && event.rdates.is_empty() {
            if let Some(when) = single(event, &mut zones) {
                push(&mut out, event, when, &window);
            }
            continue;
        }
        series(event, start, &own, &mut used, &mut zones, &window, &mut caveats, &mut out);
    }
    // Overrides whose original instance wasn't generated (moved in from
    // outside the expanded range, or a series we couldn't expand).
    for (index, event) in calendar.events.iter().enumerate() {
        let orphan = event.recurrence_id.is_some() && !used.contains(&index);
        let series_gone = event.uid.as_deref().is_some_and(|uid| cancelled_series.contains(uid));
        if orphan && !event.cancelled && !series_gone {
            if let Some(when) = single(event, &mut zones) {
                push(&mut out, event, when, &window);
            }
        }
    }
    caveats.unknown_zones = zones.unknown;
    out.sort_by(|a, b| sort_key(&a.when).cmp(&sort_key(&b.when)).then_with(|| a.title.cmp(&b.title)));
    Expanded { occurrences: out, caveats }
}

struct Window {
    from: NaiveDate,
    to: NaiveDate,
    from_utc: NaiveDateTime,
    to_utc: NaiveDateTime,
}

impl Window {
    fn overlaps(&self, when: &When) -> bool {
        match when {
            When::AllDay { first, end } => *first < self.to && *end > self.from,
            // A zero-length event at the window start still counts.
            When::Timed { start, end } => *start < self.to_utc && (*end > self.from_utc || *start >= self.from_utc),
        }
    }
}

fn sort_key(when: &When) -> (NaiveDateTime, bool) {
    match when {
        When::AllDay { first, .. } => (first.and_time(NaiveTime::MIN), false),
        When::Timed { start, .. } => (*start, true),
    }
}

fn push(out: &mut Vec<Occurrence>, event: &Event, when: When, window: &Window) {
    if window.overlaps(&when) {
        let title = if event.summary.is_empty() { "(No title)".to_string() } else { event.summary.clone() };
        out.push(Occurrence { title, location: event.location.clone(), when, busy: !event.free });
    }
}

/// Days an all-day event covers, at least one.
fn all_day_length(event: &Event, first: NaiveDate) -> i64 {
    let days = match (&event.end, &event.duration) {
        (Some(end), _) => (end.date() - first).num_days(),
        (None, Some(span)) => span.days + i64::from(span.seconds > 0),
        (None, None) => 1,
    };
    days.max(1)
}

/// A non-recurring event (or an override).
fn single(event: &Event, zones: &mut Zones) -> Option<When> {
    match event.start.as_ref()? {
        Moment::Date(first) => Some(When::AllDay { first: *first, end: *first + Duration::days(all_day_length(event, *first)) }),
        Moment::Time(at, tz) => {
            let start = zones.to_utc(*at, tz);
            let end = timed_end(event, *at, tz, start, None, zones);
            Some(When::Timed { start, end })
        }
    }
}

/// End of a timed instance starting at wall-clock `local` (`utc`). With
/// DTEND the master's exact length carries over to every instance; with
/// DURATION days are nominal and the rest exact; with neither the event is
/// a moment.
fn timed_end(event: &Event, local: NaiveDateTime, tz: &Tz, utc: NaiveDateTime, length: Option<Duration>, zones: &mut Zones) -> NaiveDateTime {
    if let Some(length) = length {
        return utc + length;
    }
    let end = match (&event.end, &event.duration) {
        (Some(Moment::Time(end, end_tz)), _) => zones.to_utc(*end, end_tz),
        (Some(Moment::Date(_)), _) | (None, None) => utc,
        (None, Some(span)) => zones.to_utc(local + Duration::days(span.days), tz) + Duration::seconds(span.seconds),
    };
    end.max(utc)
}

#[allow(clippy::too_many_arguments)]
fn series(
    event: &Event,
    start: &Moment,
    own: &[(usize, &Event)],
    used: &mut BTreeSet<usize>,
    zones: &mut Zones,
    window: &Window,
    caveats: &mut Caveats,
    out: &mut Vec<Occurrence>,
) {
    let (anchor, tz, all_day) = match start {
        Moment::Date(date) => (date.and_time(NaiveTime::MIN), Tz::Floating, true),
        Moment::Time(at, tz) => (*at, tz.clone(), false),
    };
    // Wall-clock bounds in the series' zone, padded for zone differences
    // and for instances that started earlier and are still running.
    let span_days = match (all_day, &event.end, &event.duration) {
        (true, _, _) => all_day_length(event, anchor.date()),
        (false, Some(end), _) => (end.date() - anchor.date()).num_days().max(0) + 1,
        (false, None, Some(span)) => span.days + 1,
        _ => 1,
    };
    let horizon = window.to.and_time(NaiveTime::MIN) + Duration::days(2);
    let from = window.from.and_time(NaiveTime::MIN) - Duration::days(span_days + 2);

    // The zone the series repeats in; resolved once for all its instances.
    let named = match &tz {
        Tz::Named(id) => zones.named(id),
        _ => None,
    };
    let utc_zone = Zone::Fixed(0);
    let local_zone = zones.local;
    let series_zone: &Zone = match &tz {
        Tz::Utc => &utc_zone,
        Tz::Floating => local_zone,
        Tz::Named(_) => named.as_deref().unwrap_or(local_zone),
    };
    let to_utc = |local: NaiveDateTime| if all_day { local } else { series_zone.to_utc(local) };

    let mut starts: Vec<NaiveDateTime> = Vec::new();
    let mut unsupported = false;
    for text in &event.rrules {
        match rrule::parse(text) {
            Ok(rule) => {
                let expansion = rrule::expand(&rule, anchor, horizon, from, &to_utc);
                if expansion.truncated {
                    caveats.truncated += 1;
                }
                starts.extend(expansion.starts);
            }
            Err(_) => unsupported = true,
        }
    }
    if unsupported {
        caveats.unsupported_rules += 1;
        // Shown once, on its first date, never as guessed repeats.
        starts = vec![anchor];
    }
    // RDATEs, in the series' wall-clock.
    for rdate in &event.rdates {
        let local = match (rdate, all_day) {
            (Moment::Date(date), _) => date.and_time(anchor.time()),
            (Moment::Time(at, _), true) => at.date().and_time(NaiveTime::MIN),
            (Moment::Time(at, rdate_tz), false) => series_zone.from_utc(zones.to_utc(*at, rdate_tz)),
        };
        starts.push(local);
    }
    starts.sort_unstable();
    starts.dedup();

    // EXDATEs: by exact instant, or by day when given as a date.
    let mut ex_instants = BTreeSet::new();
    let mut ex_days = BTreeSet::new();
    for exdate in &event.exdates {
        match exdate {
            Moment::Date(date) => {
                ex_days.insert(*date);
            }
            Moment::Time(at, _) if all_day => {
                ex_days.insert(at.date());
            }
            Moment::Time(at, ex_tz) => {
                ex_instants.insert(zones.to_utc(*at, ex_tz));
            }
        }
    }

    let master_utc = to_utc(anchor);
    let length = match (&event.end, all_day) {
        (Some(Moment::Time(end, end_tz)), false) => Some((zones.to_utc(*end, end_tz) - master_utc).max(Duration::zero())),
        _ => None,
    };
    let days = all_day_length(event, anchor.date());
    let recurrence_ids: Vec<Option<NaiveDateTime>> = own
        .iter()
        .map(|(_, over)| match &over.recurrence_id {
            Some(Moment::Time(at, rid_tz)) if !all_day => Some(zones.to_utc(*at, rid_tz)),
            _ => None,
        })
        .collect();

    for local in starts {
        let utc = to_utc(local);
        if ex_days.contains(&local.date()) || (!all_day && ex_instants.contains(&utc)) {
            continue;
        }
        // RECURRENCE-ID names the instance's original start.
        let replaced = own.iter().zip(&recurrence_ids).find(|((_, over), rid_utc)| match (&over.recurrence_id, rid_utc) {
            (_, Some(rid_utc)) => *rid_utc == utc,
            (Some(rid), None) => rid.date() == local.date(),
            (None, None) => false,
        });
        let replaced = replaced.map(|(found, _)| found);
        if let Some((index, over)) = replaced {
            used.insert(*index);
            if !over.cancelled {
                if let Some(when) = single(over, zones) {
                    push(out, over, when, window);
                }
            }
            continue;
        }
        let when = if all_day {
            When::AllDay { first: local.date(), end: local.date() + Duration::days(days) }
        } else {
            When::Timed { start: utc, end: timed_end(event, local, &tz, utc, length, zones) }
        };
        push(out, event, when, window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::calendar::ics;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    /// Wraps VEVENT bodies (and any extra blocks) into a feed.
    fn feed(body: &str) -> Calendar {
        let text = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}\r\nEND:VCALENDAR\r\n", body.trim().replace('\n', "\r\n"));
        ics::parse(text.as_bytes())
    }

    /// The viewer sits at UTC+5:30 (no DST) unless a test says otherwise.
    fn run(calendar: &Calendar, from: &str, to: &str) -> Expanded {
        expand(calendar, day(from), day(to), &Zone::Fixed(19_800))
    }

    fn starts(expanded: &Expanded) -> Vec<String> {
        expanded
            .occurrences
            .iter()
            .map(|occurrence| match &occurrence.when {
                When::AllDay { first, end } => format!("{first}..{end}"),
                When::Timed { start, end } => format!("{} {}-{}Z", start.date(), start.format("%H:%M"), end.format("%H:%M")),
            })
            .collect()
    }

    const NEW_YORK: &str = "BEGIN:VTIMEZONE
TZID:America/New_York
BEGIN:DAYLIGHT
TZOFFSETFROM:-0500
TZOFFSETTO:-0400
DTSTART:20070311T020000
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU
END:DAYLIGHT
BEGIN:STANDARD
TZOFFSETFROM:-0400
TZOFFSETTO:-0500
DTSTART:20071104T020000
RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU
END:STANDARD
END:VTIMEZONE";

    #[test]
    fn utc_floating_and_zoned_times() {
        let calendar = feed(&format!(
            "{NEW_YORK}
BEGIN:VEVENT
UID:utc
DTSTART:20260601T140000Z
DTEND:20260601T150000Z
SUMMARY:Made-up UTC call
END:VEVENT
BEGIN:VEVENT
UID:floating
DTSTART:20260601T090000
SUMMARY:Floating
END:VEVENT
BEGIN:VEVENT
UID:zoned
DTSTART;TZID=America/New_York:20260601T090000
DTEND;TZID=America/New_York:20260601T100000
SUMMARY:Zoned
END:VEVENT"
        ));
        let got = run(&calendar, "2026-06-01", "2026-06-02");
        // Floating 09:00 at UTC+5:30 is 03:30Z; New York 09:00 EDT is 13:00Z.
        assert_eq!(starts(&got), ["2026-06-01 03:30-03:30Z", "2026-06-01 13:00-14:00Z", "2026-06-01 14:00-15:00Z"]);
        assert!(got.caveats.unknown_zones.is_empty());
    }

    #[test]
    fn weekly_series_keeps_its_wall_clock_across_dst() {
        let calendar = feed(&format!(
            "{NEW_YORK}
BEGIN:VEVENT
UID:standup
DTSTART;TZID=America/New_York:20260302T090000
DTEND;TZID=America/New_York:20260302T091500
RRULE:FREQ=WEEKLY;BYDAY=MO
SUMMARY:Standup
END:VEVENT"
        ));
        let got = run(&calendar, "2026-03-02", "2026-03-10");
        // 09:00 EST = 14:00Z before 8 March, 09:00 EDT = 13:00Z after.
        assert_eq!(starts(&got), ["2026-03-02 14:00-14:15Z", "2026-03-09 13:00-13:15Z"]);
    }

    #[test]
    fn exdates_overrides_and_cancellations() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:daily
DTSTART:20260601T090000Z
DTEND:20260601T093000Z
RRULE:FREQ=DAILY;COUNT=5
EXDATE:20260602T090000Z
SUMMARY:Daily
END:VEVENT
BEGIN:VEVENT
UID:daily
RECURRENCE-ID:20260603T090000Z
DTSTART:20260603T110000Z
DTEND:20260603T120000Z
SUMMARY:Daily (moved)
END:VEVENT
BEGIN:VEVENT
UID:daily
RECURRENCE-ID:20260604T090000Z
DTSTART:20260604T090000Z
STATUS:CANCELLED
SUMMARY:Daily
END:VEVENT
BEGIN:VEVENT
UID:gone
DTSTART:20260601T100000Z
STATUS:CANCELLED
SUMMARY:Cancelled meeting
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-01", "2026-06-10");
        assert_eq!(starts(&got), ["2026-06-01 09:00-09:30Z", "2026-06-03 11:00-12:00Z", "2026-06-05 09:00-09:30Z"]);
        assert_eq!(got.occurrences[1].title, "Daily (moved)");
    }

    #[test]
    fn an_override_moved_into_the_window_still_shows() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:weekly
DTSTART:20260601T090000Z
RRULE:FREQ=WEEKLY;COUNT=2
SUMMARY:Weekly
END:VEVENT
BEGIN:VEVENT
UID:weekly
RECURRENCE-ID:20260608T090000Z
DTSTART:20260620T090000Z
SUMMARY:Weekly (moved late)
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-15", "2026-06-25");
        assert_eq!(got.occurrences.len(), 1);
        assert_eq!(got.occurrences[0].title, "Weekly (moved late)");
    }

    #[test]
    fn all_day_and_multi_day_events() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:a
DTSTART;VALUE=DATE:20260601
DTEND;VALUE=DATE:20260604
SUMMARY:Offsite
END:VEVENT
BEGIN:VEVENT
UID:b
DTSTART;VALUE=DATE:20260605
SUMMARY:One day, no end
END:VEVENT
BEGIN:VEVENT
UID:c
DTSTART;VALUE=DATE:20260606
DTEND;VALUE=DATE:20260606
SUMMARY:Same-day end
END:VEVENT
BEGIN:VEVENT
UID:bday
DTSTART;VALUE=DATE:20000714
RRULE:FREQ=YEARLY
SUMMARY:Made-up birthday
TRANSP:TRANSPARENT
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-03", "2026-07-20");
        assert_eq!(starts(&got), ["2026-06-01..2026-06-04", "2026-06-05..2026-06-06", "2026-06-06..2026-06-07", "2026-07-14..2026-07-15"]);
        assert!(!got.occurrences[3].busy);
    }

    #[test]
    fn durations_and_events_crossing_midnight() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:night
DTSTART:20260601T220000
DURATION:PT4H
SUMMARY:Night shift
END:VEVENT
BEGIN:VEVENT
UID:twodays
DTSTART:20260601T120000Z
DURATION:P1DT2H
SUMMARY:Long
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-02", "2026-06-03");
        // 22:00 local (UTC+5:30) is 16:30Z; four hours later is 20:30Z.
        assert_eq!(starts(&got), ["2026-06-01 12:00-14:00Z", "2026-06-01 16:30-20:30Z"]);
        match got.occurrences[0].when {
            When::Timed { end, .. } => assert_eq!(end, at("2026-06-02 14:00")),
            _ => unreachable!(),
        }
    }

    #[test]
    fn unsupported_rules_show_the_first_date_once() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:hourly
DTSTART:20260601T090000Z
RRULE:FREQ=HOURLY;INTERVAL=2
SUMMARY:Every two hours
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-01", "2026-06-03");
        assert_eq!(got.occurrences.len(), 1);
        assert_eq!(got.caveats.unsupported_rules, 1);
    }

    #[test]
    fn unknown_zones_fall_back_to_local_and_are_reported() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:x
DTSTART;TZID=Made-up/Nowhere:20260601T090000
SUMMARY:Somewhere
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-01", "2026-06-02");
        assert_eq!(starts(&got), ["2026-06-01 03:30-03:30Z"]);
        assert!(got.caveats.unknown_zones.contains("Made-up/Nowhere"));
    }

    #[test]
    fn rdates_add_and_date_exdates_remove() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:x
DTSTART;VALUE=DATE:20260601
RRULE:FREQ=WEEKLY;COUNT=3
EXDATE;VALUE=DATE:20260608
RDATE;VALUE=DATE:20260611
SUMMARY:Bins out
END:VEVENT",
        );
        let got = run(&calendar, "2026-06-01", "2026-06-30");
        assert_eq!(starts(&got), ["2026-06-01..2026-06-02", "2026-06-11..2026-06-12", "2026-06-15..2026-06-16"]);
    }

    /// Checks a real feed without showing its contents: set DWELL_TEST_ICS
    /// to a downloaded .ics file and run `cargo test -- --ignored real_feed`.
    /// Prints counts and caveats only, never titles.
    #[test]
    #[ignore]
    fn real_feed_summary() {
        let path = std::env::var("DWELL_TEST_ICS").expect("DWELL_TEST_ICS");
        let bytes = std::fs::read(path).unwrap();
        let started = std::time::Instant::now();
        let calendar = ics::parse(&bytes);
        let parsed = started.elapsed();
        let today = chrono::Local::now().date_naive();
        let expanded = expand(&calendar, today - Duration::days(14), today + Duration::days(61), &Zone::System);
        let timed = expanded.occurrences.iter().filter(|o| matches!(o.when, When::Timed { .. })).count();
        let tzids: BTreeSet<String> = calendar
            .events
            .iter()
            .flat_map(|event| [&event.start, &event.end])
            .filter_map(|moment| match moment {
                Some(Moment::Time(_, Tz::Named(id))) => Some(id.clone()),
                _ => None,
            })
            .collect();
        println!(
            "bytes {} | events {} (recurring {}, overrides {}, cancelled {}) | zones defined {} | tzids used {:?} | \
             occurrences {} (timed {}) | caveats {:?} | parse {:?} expand {:?}",
            bytes.len(),
            calendar.events.len(),
            calendar.events.iter().filter(|e| !e.rrules.is_empty()).count(),
            calendar.events.iter().filter(|e| e.recurrence_id.is_some()).count(),
            calendar.events.iter().filter(|e| e.cancelled).count(),
            calendar.zones.len(),
            tzids,
            expanded.occurrences.len(),
            timed,
            expanded.caveats,
            parsed,
            started.elapsed() - parsed,
        );
    }

    #[test]
    fn a_long_running_series_reaches_the_window_quickly() {
        let calendar = feed(
            "BEGIN:VEVENT
UID:x
DTSTART:20100104T093000Z
DTEND:20100104T094500Z
RRULE:FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR
SUMMARY:Standup
END:VEVENT",
        );
        let started = std::time::Instant::now();
        let got = run(&calendar, "2026-12-07", "2026-12-14");
        assert_eq!(got.occurrences.len(), 5);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(got.caveats, Caveats::default());
    }
}
