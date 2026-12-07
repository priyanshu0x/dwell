//! iCalendar (RFC 5545) reading: just the parts a calendar tile needs.
//!
//! - Line unfolding on bytes (before UTF-8 decoding, so a multi-byte
//!   character split across a fold survives), CRLF or LF.
//! - Content lines with quoted parameter values (`TZID="..."`,
//!   `CN="Doe, Jane"`) and RFC 6868 `^` escapes.
//! - Text unescaping (`\\`, `\;`, `\,`, `\n`) in one pass.
//! - VEVENT: UID, SUMMARY, LOCATION, DTSTART, DTEND, DURATION, RRULE,
//!   RDATE, EXDATE, RECURRENCE-ID, STATUS, TRANSP. Properties of nested
//!   components (VALARM) never leak into the event.
//! - VTIMEZONE with its STANDARD / DAYLIGHT rules.
//!
//! Malformed lines and events are skipped; the rest of the feed still reads.

use super::rrule;
use super::zone::{self, Observance};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

/// A date or date-time value as written in the feed.
#[derive(Clone, Debug, PartialEq)]
pub enum Moment {
    Date(NaiveDate),
    Time(NaiveDateTime, Tz),
}

impl Moment {
    pub fn date(&self) -> NaiveDate {
        match self {
            Moment::Date(date) => *date,
            Moment::Time(at, _) => at.date(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tz {
    Utc,
    /// No zone: the viewer's local time.
    Floating,
    Named(String),
}

/// `DURATION`: days are nominal (a day keeps the wall-clock time across a
/// DST change), seconds exact.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    pub days: i64,
    pub seconds: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub uid: Option<String>,
    pub summary: String,
    pub location: String,
    pub start: Option<Moment>,
    pub end: Option<Moment>,
    pub duration: Option<Span>,
    pub rrules: Vec<String>,
    pub rdates: Vec<Moment>,
    pub exdates: Vec<Moment>,
    pub recurrence_id: Option<Moment>,
    pub cancelled: bool,
    /// `TRANSP:TRANSPARENT`: shown, but doesn't make the day busy.
    pub free: bool,
}

#[derive(Debug, Default)]
pub struct Calendar {
    pub events: Vec<Event>,
    pub zones: Vec<(String, Vec<Observance>)>,
    /// Had `BEGIN:VCALENDAR`; anything else is not a calendar feed.
    pub is_calendar: bool,
}

impl Calendar {
    pub fn zone_rules(&self, tzid: &str) -> Option<&[Observance]> {
        self.zones.iter().find(|(id, _)| id == tzid).map(|(_, rules)| rules.as_slice())
    }
}

/// Splits into logical lines: a line starting with a space or tab continues
/// the previous one (that one character is dropped).
pub fn unfold(bytes: &[u8]) -> Vec<String> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut lines: Vec<Vec<u8>> = Vec::new();
    for raw in bytes.split(|b| *b == b'\n') {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        match raw.first() {
            Some(b' ' | b'\t') if !lines.is_empty() => lines.last_mut().unwrap().extend_from_slice(&raw[1..]),
            None => {}
            _ => lines.push(raw.to_vec()),
        }
    }
    lines.into_iter().map(|line| String::from_utf8_lossy(&line).into_owned()).collect()
}

pub struct Line {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub value: String,
}

impl Line {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// `NAME;PARAM=a;PARAM2="b:c":value`. None when there is no value part.
pub fn content_line(line: &str) -> Option<Line> {
    let bytes = line.as_bytes();
    let name_end = bytes.iter().position(|b| *b == b';' || *b == b':')?;
    let name = line[..name_end].trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    let mut at = name_end;
    while bytes.get(at) == Some(&b';') {
        at += 1;
        let eq = at + line[at..].find(['=', ':', ';'])?;
        let key = line[at..eq].trim().to_ascii_uppercase();
        if bytes[eq] != b'=' {
            // A bare parameter name; keep going.
            params.push((key, String::new()));
            at = eq;
            continue;
        }
        at = eq + 1;
        let mut value = String::new();
        loop {
            if bytes.get(at) == Some(&b'"') {
                let close = at + 1 + line[at + 1..].find('"')?;
                value.push_str(&line[at + 1..close]);
                at = close + 1;
            } else {
                let end = at + line[at..].find([',', ';', ':'])?;
                value.push_str(&line[at..end]);
                at = end;
            }
            if bytes.get(at) == Some(&b',') {
                value.push(',');
                at += 1;
            } else {
                break;
            }
        }
        params.push((key, caret_unescape(&value)));
    }
    if bytes.get(at) != Some(&b':') {
        return None;
    }
    Some(Line { name, params, value: line[at + 1..].to_string() })
}

/// RFC 6868 parameter escapes.
fn caret_unescape(text: &str) -> String {
    if !text.contains('^') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '^' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\'') => out.push('"'),
            Some('^') => out.push('^'),
            Some(other) => {
                out.push('^');
                out.push(other);
            }
            None => out.push('^'),
        }
    }
    out
}

/// TEXT values: `\\` `\;` `\,` `\n` `\N`. One pass, so `\\n` stays a
/// backslash followed by `n`.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A one-line title: escapes resolved, runs of whitespace (and newlines)
/// collapsed.
fn one_line(text: &str) -> String {
    unescape(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn parse_moment(value: &str, line: &Line) -> Option<Moment> {
    let value = value.trim();
    let is_date = line.param("VALUE").is_some_and(|kind| kind.eq_ignore_ascii_case("DATE")) || value.len() == 8;
    let date = NaiveDate::parse_from_str(value.get(..8)?, "%Y%m%d").ok()?;
    if is_date {
        return Some(Moment::Date(date));
    }
    let rest = value.get(8..)?.strip_prefix(['T', 't'])?;
    let (clock, utc) = match rest.strip_suffix(['Z', 'z']) {
        Some(clock) => (clock, true),
        None => (rest, false),
    };
    // Seconds are required by the RFC; tolerate feeds that drop them.
    let time = match clock.len() {
        6 => NaiveTime::parse_from_str(clock, "%H%M%S").ok()?,
        4 => NaiveTime::parse_from_str(clock, "%H%M").ok()?,
        _ => return None,
    };
    let tz = match (utc, line.param("TZID")) {
        (true, _) => Tz::Utc,
        (false, Some(id)) if !id.trim().is_empty() => Tz::Named(id.trim().to_string()),
        _ => Tz::Floating,
    };
    Some(Moment::Time(date.and_time(time), tz))
}

/// `P1D`, `PT1H30M`, `-P2W`, `P1DT12H`.
pub fn parse_duration(text: &str) -> Option<Span> {
    let text = text.trim();
    let (sign, rest) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let rest = rest.strip_prefix(['P', 'p'])?;
    let mut span = Span::default();
    let mut number = String::new();
    let mut in_time = false;
    let mut any = false;
    for c in rest.chars() {
        match c.to_ascii_uppercase() {
            '0'..='9' => number.push(c),
            'T' if number.is_empty() => in_time = true,
            unit => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                any = true;
                match (unit, in_time) {
                    ('W', false) => span.days += n * 7,
                    ('D', false) => span.days += n,
                    ('H', true) => span.seconds += n * 3600,
                    ('M', true) => span.seconds += n * 60,
                    ('S', true) => span.seconds += n,
                    _ => return None,
                }
            }
        }
    }
    (any && number.is_empty()).then_some(Span { days: span.days * sign, seconds: span.seconds * sign })
}

#[derive(PartialEq)]
enum Block {
    Calendar,
    Event,
    Timezone,
    Observance,
    Other,
}

/// Reads a whole feed. Never fails: what can't be read is left out.
pub fn parse(bytes: &[u8]) -> Calendar {
    let mut calendar = Calendar::default();
    let mut stack: Vec<Block> = Vec::new();
    let mut event = Event::default();
    let mut tzid = String::new();
    let mut observances: Vec<Observance> = Vec::new();
    let mut observance: Option<(Option<NaiveDateTime>, Option<i32>, Option<i32>, Option<rrule::Rule>, Vec<NaiveDateTime>)> = None;

    for raw in unfold(bytes) {
        let Some(line) = content_line(&raw) else { continue };
        let value = line.value.trim();
        match line.name.as_str() {
            "BEGIN" => {
                let block = match value.to_ascii_uppercase().as_str() {
                    "VCALENDAR" => {
                        calendar.is_calendar = true;
                        Block::Calendar
                    }
                    "VEVENT" if stack.last() == Some(&Block::Calendar) => {
                        event = Event::default();
                        Block::Event
                    }
                    "VTIMEZONE" if stack.last() == Some(&Block::Calendar) => {
                        tzid.clear();
                        observances.clear();
                        Block::Timezone
                    }
                    "STANDARD" | "DAYLIGHT" if stack.last() == Some(&Block::Timezone) => {
                        observance = Some((None, None, None, None, Vec::new()));
                        Block::Observance
                    }
                    _ => Block::Other,
                };
                stack.push(block);
                continue;
            }
            "END" => {
                match stack.pop() {
                    Some(Block::Event) if event.start.is_some() => calendar.events.push(std::mem::take(&mut event)),
                    Some(Block::Observance) => {
                        if let Some((Some(start), Some(from), Some(to), rule, rdates)) = observance.take() {
                            observances.push(Observance { offset_from: from, offset_to: to, start, rule, rdates });
                        }
                    }
                    Some(Block::Timezone) if !tzid.is_empty() && !observances.is_empty() => {
                        calendar.zones.push((tzid.clone(), std::mem::take(&mut observances)));
                    }
                    _ => {}
                }
                continue;
            }
            _ => {}
        }
        match stack.last() {
            Some(Block::Event) => read_event_line(&mut event, &line),
            Some(Block::Timezone) if line.name == "TZID" => tzid = value.to_string(),
            Some(Block::Observance) => {
                let Some(current) = observance.as_mut() else { continue };
                match line.name.as_str() {
                    "DTSTART" => {
                        current.0 = match parse_moment(value, &line) {
                            Some(Moment::Time(at, _)) => Some(at),
                            Some(Moment::Date(date)) => Some(date.and_time(NaiveTime::MIN)),
                            None => None,
                        }
                    }
                    "TZOFFSETFROM" => current.1 = zone::parse_offset(value),
                    "TZOFFSETTO" => current.2 = zone::parse_offset(value),
                    "RRULE" => current.3 = rrule::parse(value).ok(),
                    "RDATE" => current.4.extend(value.split(',').filter_map(|item| match parse_moment(item, &line) {
                        Some(Moment::Time(at, _)) => Some(at),
                        _ => None,
                    })),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    calendar
}

fn read_event_line(event: &mut Event, line: &Line) {
    let value = line.value.trim();
    match line.name.as_str() {
        "UID" => event.uid = Some(value.to_string()),
        "SUMMARY" => event.summary = one_line(value),
        "LOCATION" => event.location = one_line(value),
        "DTSTART" => event.start = parse_moment(value, line),
        "DTEND" => event.end = parse_moment(value, line),
        "DURATION" => event.duration = parse_duration(value),
        "RRULE" => event.rrules.push(value.to_string()),
        // PERIOD values keep their start; the length comes from the event.
        "RDATE" => event.rdates.extend(value.split(',').filter_map(|item| parse_moment(item.split('/').next()?, line))),
        "EXDATE" => event.exdates.extend(value.split(',').filter_map(|item| parse_moment(item, line))),
        "RECURRENCE-ID" => event.recurrence_id = parse_moment(value, line),
        "STATUS" => event.cancelled = value.eq_ignore_ascii_case("CANCELLED"),
        "TRANSP" => event.free = value.eq_ignore_ascii_case("TRANSPARENT"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn unfolding_joins_continuations_and_keeps_utf8() {
        // "Café" with the two bytes of "é" split across the fold.
        let mut feed = b"SUMMARY:Caf\xC3\r\n \xA9 with Sam\r\nLOCATION:A\n\tB\n\nX:1".to_vec();
        feed.splice(0..0, [0xEF, 0xBB, 0xBF]);
        assert_eq!(unfold(&feed), ["SUMMARY:Café with Sam", "LOCATION:AB", "X:1"]);
    }

    #[test]
    fn content_lines_with_quoted_parameters() {
        let line = content_line(r#"ATTENDEE;CN="Doe, Jane";ROLE=REQ-PARTICIPANT:mailto:jane@example.com"#).unwrap();
        assert_eq!(line.name, "ATTENDEE");
        assert_eq!(line.param("CN"), Some("Doe, Jane"));
        assert_eq!(line.value, "mailto:jane@example.com");
        let line = content_line(r#"dtstart;tzid="America/New_York":20260601T090000"#).unwrap();
        assert_eq!((line.name.as_str(), line.param("TZID")), ("DTSTART", Some("America/New_York")));
        let line = content_line("X-THING;LABEL=Say ^'hi^':v").unwrap();
        assert_eq!(line.param("LABEL"), Some("Say \"hi\""));
        assert!(content_line("no colon here").is_none());
    }

    #[test]
    fn text_unescapes_in_one_pass() {
        assert_eq!(unescape(r"Review\, Q2\nbring deck\; snacks"), "Review, Q2\nbring deck; snacks");
        assert_eq!(unescape(r"C:\\new"), r"C:\new");
        assert_eq!(one_line(r"Line one\nline two"), "Line one line two");
    }

    #[test]
    fn moments_in_every_form() {
        let line = |text: &str| content_line(text).unwrap();
        let parse = |text: &str| {
            let line = line(text);
            parse_moment(&line.value, &line)
        };
        assert_eq!(parse("DTSTART;VALUE=DATE:20260601"), Some(Moment::Date(day("2026-06-01"))));
        assert_eq!(parse("DTSTART:20260601"), Some(Moment::Date(day("2026-06-01"))));
        assert_eq!(parse("DTSTART:20260601T140000Z"), Some(Moment::Time(at("2026-06-01 14:00"), Tz::Utc)));
        assert_eq!(parse("DTSTART:20260601T140000"), Some(Moment::Time(at("2026-06-01 14:00"), Tz::Floating)));
        assert_eq!(
            parse("DTSTART;TZID=W. Europe Standard Time:20260601T140000"),
            Some(Moment::Time(at("2026-06-01 14:00"), Tz::Named("W. Europe Standard Time".into())))
        );
        assert_eq!(parse("DTSTART:2026-06-01"), None);
        assert_eq!(parse("DTSTART:20261301T140000"), None);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT1H30M"), Some(Span { days: 0, seconds: 5400 }));
        assert_eq!(parse_duration("P1DT12H"), Some(Span { days: 1, seconds: 43_200 }));
        assert_eq!(parse_duration("P2W"), Some(Span { days: 14, seconds: 0 }));
        assert_eq!(parse_duration("-PT15M"), Some(Span { days: 0, seconds: -900 }));
        assert_eq!(parse_duration("P"), None);
        assert_eq!(parse_duration("1H"), None);
    }

    #[test]
    fn alarms_never_overwrite_the_event() {
        let feed = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260601T090000Z\r\nSUMMARY:Dentist\r\n\
                    BEGIN:VALARM\r\nACTION:EMAIL\r\nSUMMARY:Reminder mail\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let calendar = parse(feed.as_bytes());
        assert!(calendar.is_calendar);
        assert_eq!(calendar.events.len(), 1);
        assert_eq!(calendar.events[0].summary, "Dentist");
    }

    #[test]
    fn events_without_a_start_are_dropped_and_html_is_not_a_calendar() {
        let calendar = parse(b"BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:No start\nEND:VEVENT\nEND:VCALENDAR\n");
        assert!(calendar.events.is_empty());
        assert!(!parse(b"<!doctype html><html>Sign in</html>").is_calendar);
    }

    #[test]
    fn vtimezones_are_read() {
        let feed = "BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:Made-up/Zone\nBEGIN:DAYLIGHT\nTZOFFSETFROM:-0500\nTZOFFSETTO:-0400\n\
                    DTSTART:20070311T020000\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\nEND:DAYLIGHT\nBEGIN:STANDARD\nTZOFFSETFROM:-0400\n\
                    TZOFFSETTO:-0500\nDTSTART:20071104T020000\nRRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\nEND:STANDARD\nEND:VTIMEZONE\nEND:VCALENDAR\n";
        let calendar = parse(feed.as_bytes());
        let rules = calendar.zone_rules("Made-up/Zone").unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!((rules[0].offset_from, rules[0].offset_to), (-18_000, -14_400));
        assert!(rules[0].rule.is_some());
    }

    #[test]
    fn event_properties() {
        let feed = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:x\nDTSTART;TZID=\"Europe/Paris\":20260601T090000\nDURATION:PT45M\n\
                    RRULE:FREQ=DAILY\nEXDATE;TZID=Europe/Paris:20260602T090000,20260603T090000\nRDATE;VALUE=PERIOD:20260610T120000Z/PT1H\n\
                    STATUS:CONFIRMED\nTRANSP:TRANSPARENT\nLOCATION:Room 4\\, east wing\nEND:VEVENT\nEND:VCALENDAR\n";
        let event = &parse(feed.as_bytes()).events[0];
        assert_eq!(event.duration, Some(Span { days: 0, seconds: 2700 }));
        assert_eq!(event.exdates.len(), 2);
        assert_eq!(event.rdates, [Moment::Time(at("2026-06-10 12:00"), Tz::Utc)]);
        assert_eq!(event.location, "Room 4, east wing");
        assert!(event.free && !event.cancelled);
    }
}
