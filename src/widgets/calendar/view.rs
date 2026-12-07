//! Turns occurrences into what the tile shows: the hero ("what is next, and
//! when"), the agenda rows, the month grid and the wording around them.
//! Free of UI types and of the clock, so it is testable.

use super::series::{Caveats, Occurrence, When};
use super::zone::Zone;
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use std::time::Duration as Age;

/// An occurrence in the viewer's wall-clock time.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub title: String,
    pub location: String,
    pub start: NaiveDateTime,
    /// Exclusive; midnight after the last day for all-day events.
    pub end: NaiveDateTime,
    pub all_day: bool,
    pub busy: bool,
}

pub fn localize(occurrences: &[Occurrence], local: &Zone) -> Vec<Item> {
    occurrences
        .iter()
        .map(|occurrence| {
            let (start, end, all_day) = match occurrence.when {
                When::AllDay { first, end } => (first.and_time(NaiveTime::MIN), end.and_time(NaiveTime::MIN), true),
                When::Timed { start, end } => (local.from_utc(start), local.from_utc(end), false),
            };
            Item { title: occurrence.title.clone(), location: occurrence.location.clone(), start, end, all_day, busy: occurrence.busy }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Calm = 0,
    /// Happening now.
    Now = 1,
    /// Starts within `SOON_MINUTES`.
    Soon = 2,
}

/// Imminent enough to call out in amber.
const SOON_MINUTES: i64 = 15;

#[derive(Clone, Debug, PartialEq)]
pub struct Hero {
    /// "NOW · 25 MIN LEFT", "IN 12 MIN", "TOMORROW · 09:00".
    pub label: String,
    pub tone: Tone,
    pub title: String,
    /// "09:00 – 09:30 · Room 4".
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Event = 0,
    Header = 1,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    /// Start time, "NOW" or "ALL DAY"; the day label for headers.
    pub time: String,
    pub title: String,
    /// Length, countdown or end; the event count for headers.
    pub meta: String,
    pub tone: Tone,
    /// Events listed after this row, for the "+N more" line.
    pub rest: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agenda {
    pub hero: Option<Hero>,
    /// The month view's one line: the hero, or else the next all-day event.
    pub next: Option<Hero>,
    pub rows: Vec<Row>,
    /// Timed events still ahead or running today, the hero included.
    pub left_today: usize,
}

fn clock(at: NaiveDateTime, hour24: bool) -> String {
    if hour24 {
        at.format("%H:%M").to_string()
    } else {
        at.format("%-I:%M %p").to_string()
    }
}

fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "TODAY".to_string(),
        1 => "TOMORROW".to_string(),
        _ => day.format("%a %-d %b").to_string().to_uppercase(),
    }
}

fn length(minutes: i64) -> String {
    match minutes {
        m if m < 60 => format!("{m} min"),
        m if m % 60 == 0 && m < 24 * 60 => format!("{} h", m / 60),
        m if m < 24 * 60 => format!("{} h {:02}", m / 60, m % 60),
        m => format!("{} days", (m + 12 * 60) / (24 * 60)),
    }
}

fn countdown(minutes: i64) -> String {
    match minutes {
        m if m < 1 => "STARTING NOW".to_string(),
        m if m < 60 => format!("IN {m} MIN"),
        m if m % 60 == 0 => format!("IN {} H", m / 60),
        m => format!("IN {} H {} MIN", m / 60, m % 60),
    }
}

/// End of the day an all-day item's last day ends on, inclusive.
fn last_day(item: &Item) -> NaiveDate {
    (item.end - Duration::seconds(1)).date().max(item.start.date())
}

fn running(item: &Item, now: NaiveDateTime) -> bool {
    item.start <= now && now < item.end
}

/// Still worth showing: not over yet. A zero-length event stays until its
/// start has passed.
fn ahead(item: &Item, now: NaiveDateTime) -> bool {
    item.end > now || item.start >= now
}

fn hero_for(item: &Item, now: NaiveDateTime, hour24: bool) -> Hero {
    let today = now.date();
    let (label, tone) = if running(item, now) {
        let left = (item.end - now).num_minutes();
        let label = if left < 60 {
            format!("NOW · {} MIN LEFT", left.max(1))
        } else if item.end.date() == today || item.end == (today + Duration::days(1)).and_time(NaiveTime::MIN) {
            format!("NOW · UNTIL {}", clock(item.end, hour24))
        } else {
            format!("NOW · UNTIL {} {}", item.end.format("%a").to_string().to_uppercase(), clock(item.end, hour24))
        };
        (label, Tone::Now)
    } else {
        let minutes = (item.start - now).num_minutes();
        let label = match (item.start.date() - today).num_days() {
            0 if minutes < 3 * 60 => countdown(minutes),
            _ => format!("{} · {}", day_label(item.start.date(), today), clock(item.start, hour24)),
        };
        (label, if minutes <= SOON_MINUTES { Tone::Soon } else { Tone::Calm })
    };
    let mut detail = if item.end > item.start {
        let end = if item.end.date() == item.start.date() {
            clock(item.end, hour24)
        } else {
            format!("{} {}", item.end.format("%a"), clock(item.end, hour24))
        };
        format!("{} – {}", clock(item.start, hour24), end)
    } else {
        clock(item.start, hour24)
    };
    if !item.location.is_empty() {
        detail.push_str(" · ");
        detail.push_str(&item.location);
    }
    Hero { label, tone, title: item.title.clone(), detail }
}

fn event_row(item: &Item, now: NaiveDateTime, hour24: bool) -> Row {
    let today = now.date();
    let (time, meta, tone) = if item.all_day {
        let last = last_day(item);
        let meta = if last == item.start.date() {
            String::new()
        } else if item.start.date() < today {
            format!("until {}", last.format("%a %-d"))
        } else {
            format!("{} days", (last - item.start.date()).num_days() + 1)
        };
        ("ALL DAY".to_string(), meta, Tone::Calm)
    } else if running(item, now) {
        let until = if item.end.date() == today { clock(item.end, hour24) } else { format!("{} {}", item.end.format("%a"), clock(item.end, hour24)) };
        ("NOW".to_string(), format!("until {until}"), Tone::Now)
    } else {
        let minutes = (item.start - now).num_minutes();
        let (meta, tone) = if item.start.date() == today && minutes < 60 {
            (format!("in {} min", minutes.max(0)), if minutes <= SOON_MINUTES { Tone::Soon } else { Tone::Calm })
        } else if item.end > item.start {
            (length((item.end - item.start).num_minutes()), Tone::Calm)
        } else {
            (String::new(), Tone::Calm)
        };
        (clock(item.start, hour24), meta, tone)
    };
    Row { kind: Kind::Event, time, title: item.title.clone(), meta, tone, rest: 0 }
}

/// The agenda: a hero for the event running now (the most recently started
/// one) or else the next timed one, then everything else that isn't over,
/// grouped by day. All-day events lead their day; things already running
/// sit under TODAY.
pub fn agenda(items: &[Item], now: NaiveDateTime, hour24: bool, max_rows: usize) -> Agenda {
    let today = now.date();
    let mut open: Vec<&Item> = items.iter().filter(|item| ahead(item, now)).collect();
    open.sort_by(|a, b| a.start.cmp(&b.start).then(b.all_day.cmp(&a.all_day)).then(a.end.cmp(&b.end)));
    let hero_index = open
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.all_day && running(item, now))
        .max_by_key(|(index, item)| (item.start, std::cmp::Reverse(*index)))
        .or_else(|| open.iter().enumerate().find(|(_, item)| !item.all_day))
        .map(|(index, _)| index);
    let left_today = open.iter().filter(|item| !item.all_day && item.start.date() <= today).count();
    let hero = hero_index.map(|index| hero_for(open[index], now, hour24));
    let next = hero.clone().or_else(|| {
        open.first().map(|item| Hero {
            label: format!("{} · ALL DAY", day_label(item.start.date().max(today), today)),
            tone: Tone::Calm,
            title: item.title.clone(),
            detail: String::new(),
        })
    });
    let rest: Vec<&Item> = open.iter().enumerate().filter(|(index, _)| Some(*index) != hero_index).map(|(_, item)| *item).collect();

    let bucket = |item: &Item| if item.start.date() < today { today } else { item.start.date() };
    let mut days: Vec<NaiveDate> = rest.iter().map(|item| bucket(item)).collect();
    days.sort_unstable();
    days.dedup();
    let mut rows = Vec::new();
    for day in days {
        let mut group: Vec<&Item> = rest.iter().copied().filter(|item| bucket(item) == day).collect();
        // Later days lead with their all-day events, as calendars do. Today
        // they are background (a holiday, a trip): what's timed comes first,
        // so a short tile shows the meeting in ten minutes, not the holiday.
        let all_day_first = day != today;
        group.sort_by_key(|item| (item.all_day != all_day_first, !running(item, now), item.start));
        rows.push(Row {
            kind: Kind::Header,
            time: day_label(day, today),
            title: String::new(),
            meta: group.len().to_string(),
            tone: if day == today { Tone::Now } else { Tone::Calm },
            rest: 0,
        });
        rows.extend(group.iter().map(|item| event_row(item, now, hour24)));
        if rows.len() >= max_rows {
            break;
        }
    }
    rows.truncate(max_rows);
    if rows.last().is_some_and(|row| row.kind == Kind::Header) {
        rows.pop();
    }
    let mut after = 0;
    for row in rows.iter_mut().rev() {
        row.rest = after;
        if row.kind == Kind::Event {
            after += 1;
        }
    }
    // Events past the row cap still count toward "+N more".
    let listed = rows.iter().filter(|row| row.kind == Kind::Event).count();
    let unlisted = rest.len().saturating_sub(listed);
    for row in &mut rows {
        row.rest += unlisted;
    }
    Agenda { hero, next, rows, left_today }
}

/// "MON 7 DEC · 3 LEFT TODAY".
pub fn subtitle(today: NaiveDate, left_today: usize) -> String {
    let date = today.format("%a %-d %b").to_string().to_uppercase();
    match left_today {
        0 => format!("{date} · NOTHING LEFT TODAY"),
        n => format!("{date} · {n} LEFT TODAY"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub day: u32,
    pub in_month: bool,
    pub today: bool,
    pub past: bool,
    /// 0..1: busy (opaque, timed) hours over an eight-hour day.
    pub heat: f32,
    /// Events touching the day, capped at 3 for the dots.
    pub dots: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Month {
    /// "DECEMBER 2026".
    pub title: String,
    pub weekdays: Vec<String>,
    /// Whole weeks, `week_start` first.
    pub cells: Vec<Cell>,
}

const FULL_DAY_MINUTES: f32 = 8.0 * 60.0;

/// Minutes of busy timed events on `day`, overlaps counted once.
fn busy_minutes(items: &[Item], day: NaiveDate) -> i64 {
    let (from, to) = (day.and_time(NaiveTime::MIN), (day + Duration::days(1)).and_time(NaiveTime::MIN));
    let mut spans: Vec<(NaiveDateTime, NaiveDateTime)> = items
        .iter()
        .filter(|item| item.busy && !item.all_day && item.start < to && item.end > from)
        .map(|item| (item.start.max(from), item.end.min(to)))
        .collect();
    spans.sort();
    let mut total = 0;
    let mut current: Option<(NaiveDateTime, NaiveDateTime)> = None;
    for (start, end) in spans {
        match current {
            Some((open, close)) if start <= close => current = Some((open, close.max(end))),
            Some((open, close)) => {
                total += (close - open).num_minutes();
                current = Some((start, end));
            }
            None => current = Some((start, end)),
        }
    }
    if let Some((open, close)) = current {
        total += (close - open).num_minutes();
    }
    total
}

fn touches(item: &Item, day: NaiveDate) -> bool {
    let (from, to) = (day.and_time(NaiveTime::MIN), (day + Duration::days(1)).and_time(NaiveTime::MIN));
    item.start < to && (item.end > from || (item.start >= from && item.end <= item.start))
}

pub fn month(items: &[Item], today: NaiveDate, week_start: Weekday, heat: bool) -> Month {
    let first = today.with_day(1).unwrap_or(today);
    let back = (7 + first.weekday().num_days_from_monday() - week_start.num_days_from_monday()) % 7;
    let grid_start = first - Duration::days(back as i64);
    let days = super::rrule::days_in_month(today.year(), today.month()) as i64;
    let weeks = (back as i64 + days + 6) / 7;
    let cells = (0..weeks * 7)
        .map(|offset| {
            let day = grid_start + Duration::days(offset);
            let count = items.iter().filter(|item| touches(item, day)).count();
            Cell {
                day: day.day(),
                in_month: day.month() == today.month(),
                today: day == today,
                past: day < today,
                heat: if heat { (busy_minutes(items, day) as f32 / FULL_DAY_MINUTES).min(1.0) } else { 0.0 },
                dots: count.min(3) as u8,
            }
        })
        .collect();
    let weekdays = (0..7)
        .map(|offset| {
            let day = grid_start + Duration::days(offset);
            day.format("%a").to_string().chars().next().unwrap_or(' ').to_string()
        })
        .collect();
    Month { title: today.format("%B %Y").to_string().to_uppercase(), weekdays, cells }
}

pub fn age(age: Age) -> String {
    match age.as_secs() {
        0..=89 => "a minute ago".to_string(),
        secs @ 90..=3599 => format!("{} min ago", (secs + 30) / 60),
        secs @ 3600..=86_399 => format!("{} h ago", secs / 3600),
        secs => format!("{} days ago", secs / 86_400),
    }
}

/// The faint footer that admits what isn't exact.
pub fn caveat(caveats: &Caveats) -> String {
    let mut parts = Vec::new();
    match caveats.unsupported_rules {
        0 => {}
        1 => parts.push("1 repeating event uses a rule Dwell can't expand; only its first date is shown".to_string()),
        n => parts.push(format!("{n} repeating events use rules Dwell can't expand; only their first dates are shown")),
    }
    if let Some(first) = caveats.unknown_zones.iter().next() {
        let more = caveats.unknown_zones.len() - 1;
        let zones = if more == 0 { format!("\u{201c}{first}\u{201d}") } else { format!("\u{201c}{first}\u{201d} and {more} more zones") };
        parts.push(format!("times in {zones} are shown as local time"));
    }
    if caveats.truncated > 0 {
        parts.push(format!("{} very long series cut short", caveats.truncated));
    }
    let mut text = parts.join(" · ");
    if let Some(first) = text.get(..1) {
        text = first.to_uppercase() + &text[1..];
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    fn timed(title: &str, start: &str, end: &str) -> Item {
        Item { title: title.into(), location: String::new(), start: at(start), end: at(end), all_day: false, busy: true }
    }

    fn all_day(title: &str, first: &str, end: &str) -> Item {
        Item { all_day: true, busy: false, ..timed(title, &format!("{first} 00:00"), &format!("{end} 00:00")) }
    }

    fn shape(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row.kind {
                Kind::Header => format!("# {} ({})", row.time, row.meta),
                Kind::Event => format!("{} {} [{}]", row.time, row.title, row.meta),
            })
            .collect()
    }

    // Monday 7 December 2026, 09:50.
    const NOW: &str = "2026-12-07 09:50";

    fn sample() -> Vec<Item> {
        vec![
            timed("Ended", "2026-12-07 08:00", "2026-12-07 09:00"),
            timed("Focus block", "2026-12-07 09:00", "2026-12-07 12:00"),
            timed("Standup", "2026-12-07 10:00", "2026-12-07 10:15"),
            timed("Lunch", "2026-12-07 13:00", "2026-12-07 14:00"),
            all_day("Made-up holiday", "2026-12-07", "2026-12-08"),
            all_day("Trip", "2026-12-05", "2026-12-10"),
            timed("Dentist", "2026-12-08 09:00", "2026-12-08 09:30"),
            timed("Night deploy", "2026-12-10 23:00", "2026-12-11 01:00"),
        ]
    }

    #[test]
    fn the_hero_is_what_is_happening_now() {
        let agenda = agenda(&sample(), at(NOW), true, 40);
        let hero = agenda.hero.unwrap();
        assert_eq!((hero.title.as_str(), hero.label.as_str(), hero.tone), ("Focus block", "NOW · UNTIL 12:00", Tone::Now));
        assert_eq!(hero.detail, "09:00 – 12:00");
        assert_eq!(agenda.left_today, 3);
        assert_eq!(
            shape(&agenda.rows),
            [
                "# TODAY (4)",
                "10:00 Standup [in 10 min]",
                "13:00 Lunch [1 h]",
                "ALL DAY Trip [until Wed 9]",
                "ALL DAY Made-up holiday []",
                "# TOMORROW (1)",
                "09:00 Dentist [30 min]",
                "# THU 10 DEC (1)",
                "23:00 Night deploy [2 h]",
            ]
        );
        assert_eq!(agenda.rows[1].tone, Tone::Soon);
        assert_eq!(agenda.rows[0].rest, 6);
        assert_eq!(agenda.rows.last().unwrap().rest, 0);
    }

    #[test]
    fn the_hero_counts_down_to_the_next_event() {
        let items = vec![timed("Standup", "2026-12-07 10:00", "2026-12-07 10:15"), timed("Review", "2026-12-08 14:00", "2026-12-08 15:00")];
        let hero = agenda(&items, at(NOW), true, 40).hero.unwrap();
        assert_eq!((hero.label.as_str(), hero.tone), ("IN 10 MIN", Tone::Soon));
        let later = agenda(&items, at("2026-12-07 07:20"), true, 40).hero.unwrap();
        assert_eq!((later.label.as_str(), later.tone), ("IN 2 H 40 MIN", Tone::Calm));
        let tomorrow = agenda(&items, at("2026-12-07 11:00"), false, 40).hero.unwrap();
        assert_eq!(tomorrow.label, "TOMORROW · 2:00 PM");
        assert_eq!(tomorrow.detail, "2:00 PM – 3:00 PM");
        let nearly_over = agenda(&items, at("2026-12-07 10:05"), true, 40).hero.unwrap();
        assert_eq!(nearly_over.label, "NOW · 10 MIN LEFT");
    }

    #[test]
    fn with_only_all_day_events_ahead_the_month_line_names_the_next_one() {
        let items = vec![all_day("Made-up holiday", "2026-12-09", "2026-12-10"), all_day("Later", "2026-12-20", "2026-12-21")];
        let agenda = agenda(&items, at(NOW), true, 40);
        assert!(agenda.hero.is_none());
        let next = agenda.next.unwrap();
        assert_eq!((next.label.as_str(), next.title.as_str()), ("WED 9 DEC · ALL DAY", "Made-up holiday"));
    }

    #[test]
    fn events_crossing_midnight_stay_until_they_end() {
        let items = vec![timed("Night deploy", "2026-12-06 23:00", "2026-12-07 01:30")];
        let agenda = agenda(&items, at("2026-12-07 00:20"), true, 40);
        let hero = agenda.hero.unwrap();
        assert_eq!(hero.label, "NOW · UNTIL 01:30");
        assert_eq!(hero.detail, "23:00 – Mon 01:30");
        assert_eq!(agenda.left_today, 1);
    }

    #[test]
    fn the_row_cap_still_counts_what_is_hidden() {
        let items: Vec<Item> =
            (0..10).map(|i| timed(&format!("E{i}"), &format!("2026-12-08 {:02}:00", 8 + i), &format!("2026-12-08 {:02}:30", 8 + i))).collect();
        let agenda = agenda(&items, at(NOW), true, 4);
        assert_eq!(agenda.rows.len(), 4);
        // Hero E0; rows: header, E1, E2, E3; six more after E3.
        assert_eq!(agenda.rows[3].rest, 6);

        // A cap that would end on a day header drops the header.
        let two_days = vec![
            timed("E0", "2026-12-08 08:00", "2026-12-08 08:30"),
            timed("E1", "2026-12-08 09:00", "2026-12-08 09:30"),
            timed("F0", "2026-12-09 10:00", "2026-12-09 10:30"),
        ];
        let capped = super::agenda(&two_days, at(NOW), true, 3);
        assert_eq!(shape(&capped.rows), ["# TOMORROW (1)", "09:00 E1 [30 min]"]);
        assert_eq!(capped.rows[1].rest, 1);
    }

    #[test]
    fn month_grid_marks_today_heat_and_dots() {
        let month = month(&sample(), at(NOW).date(), Weekday::Sun, true);
        assert_eq!(month.title, "DECEMBER 2026");
        assert_eq!(month.weekdays, ["S", "M", "T", "W", "T", "F", "S"]);
        // 1 December 2026 is a Tuesday: two leading days from November.
        assert_eq!((month.cells[0].day, month.cells[0].in_month), (29, false));
        assert_eq!(month.cells.len(), 35);
        let today = month.cells.iter().find(|cell| cell.today).unwrap();
        assert_eq!(today.day, 7);
        // 08:00-09:00, 09:00-12:00 (standup inside), 13:00-14:00 = 5 h.
        assert!((today.heat - 5.0 / 8.0).abs() < 0.001, "{}", today.heat);
        assert_eq!(today.dots, 3);
        // The night deploy touches the 10th and the 11th.
        assert!(month.cells.iter().any(|cell| cell.day == 11 && cell.in_month && cell.dots == 1));
        let monday = super::month(&[], at(NOW).date(), Weekday::Mon, false);
        assert_eq!(monday.weekdays[0], "M");
        assert_eq!(monday.cells[0].day, 30);
    }

    #[test]
    fn wording() {
        assert_eq!(subtitle(at(NOW).date(), 0), "MON 7 DEC · NOTHING LEFT TODAY");
        assert_eq!(subtitle(at(NOW).date(), 3), "MON 7 DEC · 3 LEFT TODAY");
        assert_eq!(length(90), "1 h 30");
        assert_eq!(length(3 * 24 * 60), "3 days");
        let mut caveats = Caveats { unsupported_rules: 2, ..Caveats::default() };
        caveats.unknown_zones.insert("Made-up/Zone".into());
        assert_eq!(
            caveat(&caveats),
            "2 repeating events use rules Dwell can't expand; only their first dates are shown · times in \u{201c}Made-up/Zone\u{201d} are shown as local time"
        );
        assert_eq!(caveat(&Caveats::default()), "");
    }
}
