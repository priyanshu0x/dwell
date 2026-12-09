//! Time zones for ICS times, without a bundled tz database.
//!
//! A `TZID` is resolved in this order:
//!
//! 1. A `VTIMEZONE` in the feed itself (RFC 5545 makes it authoritative;
//!    Outlook and Google include one for every zone they use).
//! 2. UTC aliases and `Etc/GMT±N`.
//! 3. The PC's own zone, by IANA name.
//! 4. A Windows zone: by key name (`W. Europe Standard Time`, what Outlook
//!    writes), by an IANA name mapped through the CLDR table below, or by
//!    display name (`(UTC+01:00) Amsterdam, ...`). The rules, including
//!    per-year changes, come from the registry Windows keeps up to date.
//! 5. Anything else is shown as local time, and the widget says so.

use super::rrule;
use chrono::{Datelike, Duration, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Turns wall-clock times in one zone into UTC and back.
#[derive(Debug)]
pub enum Zone {
    /// Seconds east of UTC.
    Fixed(i32),
    Rules(Rules),
    /// The PC's zone, through chrono (which asks Windows).
    System,
}

impl Zone {
    pub fn to_utc(&self, local: NaiveDateTime) -> NaiveDateTime {
        match self {
            Zone::Fixed(offset) => local - Duration::seconds(*offset as i64),
            Zone::Rules(rules) => rules.to_utc(local),
            Zone::System => match Local.from_local_datetime(&local) {
                LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at.naive_utc(),
                // In a spring-forward gap: use the offset from before the gap
                // (RFC 5545 3.3.5), i.e. 02:30 becomes 03:30.
                LocalResult::None => match Local.from_local_datetime(&(local + Duration::hours(1))) {
                    LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at.naive_utc() - Duration::hours(1),
                    LocalResult::None => local,
                },
            },
        }
    }

    pub fn from_utc(&self, utc: NaiveDateTime) -> NaiveDateTime {
        match self {
            Zone::Fixed(offset) => utc + Duration::seconds(*offset as i64),
            Zone::Rules(rules) => utc + Duration::seconds(rules.offset_at(utc) as i64),
            Zone::System => Local.from_utc_datetime(&utc).naive_local(),
        }
    }
}

/// One `STANDARD` or `DAYLIGHT` block of a `VTIMEZONE`.
#[derive(Clone, Debug, PartialEq)]
pub struct Observance {
    pub offset_from: i32,
    pub offset_to: i32,
    /// First onset, in wall-clock time before the change (`offset_from`).
    pub start: NaiveDateTime,
    pub rule: Option<rrule::Rule>,
    pub rdates: Vec<NaiveDateTime>,
}

#[derive(Debug)]
enum Source {
    Observances(Vec<Observance>),
    Windows(WinZone),
}

/// A zone with changing offsets. Transitions are worked out per year on
/// demand and remembered.
#[derive(Debug)]
pub struct Rules {
    source: Source,
    /// Year -> (UTC instant, offset from then on), sorted.
    memo: RefCell<BTreeMap<i32, Vec<(NaiveDateTime, i32)>>>,
}

impl Rules {
    pub fn from_observances(observances: Vec<Observance>) -> Option<Rules> {
        (!observances.is_empty()).then(|| Rules { source: Source::Observances(observances), memo: RefCell::default() })
    }

    fn from_windows(zone: WinZone) -> Rules {
        Rules { source: Source::Windows(zone), memo: RefCell::default() }
    }

    fn year(&self, year: i32) -> Vec<(NaiveDateTime, i32)> {
        if let Some(known) = self.memo.borrow().get(&year) {
            return known.clone();
        }
        let mut found = match &self.source {
            Source::Observances(list) => list.iter().flat_map(|observance| observance_onsets(observance, year)).collect(),
            Source::Windows(zone) => zone.transitions(year),
        };
        found.sort();
        self.memo.borrow_mut().insert(year, found.clone());
        found
    }

    /// Offset in effect at a UTC instant.
    fn offset_at(&self, utc: NaiveDateTime) -> i32 {
        let year = utc.year();
        let mut all = self.year(year - 1);
        all.extend(self.year(year));
        all.extend(self.year(year + 1));
        match all.iter().rev().find(|(at, _)| *at <= utc) {
            Some((_, offset)) => *offset,
            None => self.before_first(),
        }
    }

    /// The offset before any known transition.
    fn before_first(&self) -> i32 {
        match &self.source {
            Source::Observances(list) => list.iter().min_by_key(|observance| observance.start).map_or(0, |first| first.offset_from),
            Source::Windows(zone) => zone.standard_offset(),
        }
    }

    fn offsets(&self) -> Vec<i32> {
        let mut offsets: Vec<i32> = match &self.source {
            Source::Observances(list) => list.iter().flat_map(|observance| [observance.offset_from, observance.offset_to]).collect(),
            Source::Windows(zone) => zone.offsets(),
        };
        offsets.sort_unstable();
        offsets.dedup();
        offsets
    }

    fn to_utc(&self, local: NaiveDateTime) -> NaiveDateTime {
        // The larger offset first: in a fall-back overlap that is the first
        // of the two moments with this wall-clock time (RFC 5545 3.3.5).
        let offsets = self.offsets();
        for offset in offsets.iter().rev() {
            let utc = local - Duration::seconds(*offset as i64);
            if self.offset_at(utc) == *offset {
                return utc;
            }
        }
        // In a gap: the offset from before it.
        let guess = local - Duration::seconds(*offsets.last().unwrap_or(&0) as i64);
        local - Duration::seconds(self.offset_at(guess - Duration::days(1)) as i64)
    }
}

fn observance_onsets(observance: &Observance, year: i32) -> Vec<(NaiveDateTime, i32)> {
    let (Some(from), Some(to)) = (NaiveDate::from_ymd_opt(year, 1, 1), NaiveDate::from_ymd_opt(year + 1, 1, 1)) else {
        return Vec::new();
    };
    let (from, to) = (from.and_time(NaiveTime::MIN), to.and_time(NaiveTime::MIN));
    let mut locals: Vec<NaiveDateTime> = match &observance.rule {
        Some(rule) if observance.start < to => {
            let shift = Duration::seconds(observance.offset_from as i64);
            rrule::expand(rule, observance.start, to, from, &|local| local - shift).starts
        }
        _ => vec![observance.start],
    };
    locals.extend(observance.rdates.iter().copied());
    locals
        .into_iter()
        .filter(|local| *local >= from && *local < to)
        .map(|local| (local - Duration::seconds(observance.offset_from as i64), observance.offset_to))
        .collect()
}

/// Parses `+0530`, `-0400` or `+053000` into seconds east of UTC.
pub fn parse_offset(text: &str) -> Option<i32> {
    let text = text.trim();
    let (sign, digits) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    if !(digits.len() == 4 || digits.len() == 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i32 = digits[0..2].parse().ok()?;
    let minutes: i32 = digits[2..4].parse().ok()?;
    let seconds: i32 = if digits.len() == 6 { digits[4..6].parse().ok()? } else { 0 };
    Some(sign * (hours * 3600 + minutes * 60 + seconds))
}

/// Zones that need no rules: UTC, `Etc/GMT±N` and the PC's own zone.
pub fn simple(tzid: &str) -> Option<Zone> {
    let id = tzid.trim();
    let lower = id.to_ascii_lowercase();
    if matches!(lower.as_str(), "utc" | "gmt" | "z" | "etc/utc" | "etc/gmt" | "etc/zulu" | "etc/universal" | "universal" | "zulu")
        || lower == "coordinated universal time"
    {
        return Some(Zone::Fixed(0));
    }
    // POSIX-style signs: Etc/GMT+5 is five hours *behind* UTC.
    if let Some(rest) = lower.strip_prefix("etc/gmt") {
        let hours: i32 = rest.parse().ok()?;
        return (-14..=14).contains(&hours).then_some(Zone::Fixed(-hours * 3600));
    }
    let local = iana_time_zone::get_timezone().ok()?;
    let canonical = canonical_iana(id)?;
    (canonical.eq_ignore_ascii_case(&local) || windows_key_for(canonical) == windows_key_for(&local) && windows_key_for(canonical).is_some())
        .then_some(Zone::System)
}

/// The IANA name inside a TZID, also when a calendar app prefixed it
/// (`/mozilla.org/20050126_1/America/New_York`, `/citadel.org/.../Europe/Paris`).
fn canonical_iana(tzid: &str) -> Option<&str> {
    let tzid = tzid.trim().trim_matches('"');
    if windows_key_for(tzid).is_some() {
        return Some(tzid);
    }
    let mut rest = tzid;
    while let Some(slash) = rest.find('/') {
        rest = &rest[slash + 1..];
        if windows_key_for(rest).is_some() {
            return Some(rest);
        }
    }
    Some(tzid)
}

/// A zone Windows knows, by key name, IANA name or display name.
pub fn windows(tzid: &str) -> Option<Zone> {
    let id = tzid.trim().trim_matches('"');
    let key = if registry::exists(id) {
        id.to_string()
    } else if let Some(key) = canonical_iana(id).and_then(windows_key_for) {
        key.to_string()
    } else {
        registry::key_for_display_name(id)?
    };
    registry::load(&key).map(|zone| Zone::Rules(Rules::from_windows(zone)))
}

fn windows_key_for(iana: &str) -> Option<&'static str> {
    IANA_TO_WINDOWS.iter().find(|(name, _)| name.eq_ignore_ascii_case(iana)).map(|(_, key)| *key)
}

/// `SYSTEMTIME` as Windows time-zone rules use it: with `year` 0, `day` is
/// the week of the month (1-4, 5 = last) and `day_of_week` 0 is Sunday.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WinDate {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

/// `REG_TZI_FORMAT`: biases in minutes, UTC = local + bias.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tzi {
    pub bias: i32,
    pub standard_bias: i32,
    pub daylight_bias: i32,
    pub standard_date: WinDate,
    pub daylight_date: WinDate,
}

impl Tzi {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn parse(bytes: &[u8]) -> Option<Tzi> {
        if bytes.len() < 44 {
            return None;
        }
        let int = |at: usize| i32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let date = |at: usize| WinDate {
            year: word(at),
            month: word(at + 2),
            day_of_week: word(at + 4),
            day: word(at + 6),
            hour: word(at + 8),
            minute: word(at + 10),
            second: word(at + 12),
        };
        Some(Tzi { bias: int(0), standard_bias: int(4), daylight_bias: int(8), standard_date: date(12), daylight_date: date(28) })
    }

    fn standard(&self) -> i32 {
        -(self.bias + self.standard_bias) * 60
    }

    fn daylight(&self) -> i32 {
        -(self.bias + self.daylight_bias) * 60
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WinZone {
    pub tzi: Tzi,
    /// "Dynamic DST": rules for particular years, sorted by year.
    pub years: Vec<(i32, Tzi)>,
}

impl WinZone {
    fn for_year(&self, year: i32) -> &Tzi {
        match (self.years.first(), self.years.last()) {
            (Some((first, tzi)), _) if year <= *first => tzi,
            (_, Some((last, tzi))) if year >= *last => tzi,
            _ => self.years.iter().find(|(at, _)| *at == year).map_or(&self.tzi, |(_, tzi)| tzi),
        }
    }

    fn standard_offset(&self) -> i32 {
        self.tzi.standard()
    }

    fn offsets(&self) -> Vec<i32> {
        std::iter::once(&self.tzi).chain(self.years.iter().map(|(_, tzi)| tzi)).flat_map(|tzi| [tzi.standard(), tzi.daylight()]).collect()
    }

    fn transitions(&self, year: i32) -> Vec<(NaiveDateTime, i32)> {
        let tzi = self.for_year(year);
        if tzi.standard_date.month == 0 || tzi.daylight_date.month == 0 {
            // No daylight saving this year: a "transition" at New Year keeps
            // per-year bias changes right.
            return NaiveDate::from_ymd_opt(year, 1, 1)
                .map(|day| vec![(day.and_time(NaiveTime::MIN) - Duration::seconds(tzi.standard() as i64), tzi.standard())])
                .unwrap_or_default();
        }
        let mut out = Vec::new();
        if let Some(local) = win_date_in(&tzi.daylight_date, year) {
            out.push((local - Duration::seconds(tzi.standard() as i64), tzi.daylight()));
        }
        if let Some(local) = win_date_in(&tzi.standard_date, year) {
            out.push((local - Duration::seconds(tzi.daylight() as i64), tzi.standard()));
        }
        out
    }
}

fn win_date_in(date: &WinDate, year: i32) -> Option<NaiveDateTime> {
    let time = NaiveTime::from_hms_opt(date.hour as u32, date.minute as u32, date.second.min(59) as u32)?;
    if date.year != 0 {
        return (date.year as i32 == year).then(|| NaiveDate::from_ymd_opt(year, date.month as u32, date.day as u32)).flatten().map(|d| d.and_time(time));
    }
    let weekday = match date.day_of_week {
        0 => chrono::Weekday::Sun,
        n => chrono::Weekday::try_from((n - 1) as u8).ok()?,
    };
    let days = rrule::weekdays_in_month(year, date.month as u32, weekday);
    let index = (date.day as usize).clamp(1, 5) - 1;
    days.get(index).or(days.last()).map(|day| day.and_time(time))
}

#[cfg(windows)]
mod registry {
    use super::{Tzi, WinZone};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_BINARY,
        RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    const ROOT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Time Zones";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn binary(path: &str, value: &str) -> Option<Vec<u8>> {
        let (path, value) = (wide(path), wide(value));
        let mut buffer = vec![0u8; 64];
        let mut size = buffer.len() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_BINARY,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        (status == ERROR_SUCCESS).then(|| {
            buffer.truncate(size as usize);
            buffer
        })
    }

    fn dword(path: &str, value: &str) -> Option<u32> {
        let (path, value) = (wide(path), wide(value));
        let mut out: u32 = 0;
        let mut size = 4u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut out as *mut u32).cast(),
                &mut size,
            )
        };
        (status == ERROR_SUCCESS).then_some(out)
    }

    fn text(path: &str, value: &str) -> Option<String> {
        let (path, value) = (wide(path), wide(value));
        let mut buffer = vec![0u16; 256];
        let mut size = (buffer.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..len]))
    }

    fn valid_key(key: &str) -> bool {
        !key.is_empty() && key.len() < 128 && !key.contains('\\')
    }

    pub fn exists(key: &str) -> bool {
        valid_key(key) && binary(&format!(r"{ROOT}\{key}"), "TZI").is_some()
    }

    pub fn load(key: &str) -> Option<WinZone> {
        if !valid_key(key) {
            return None;
        }
        let path = format!(r"{ROOT}\{key}");
        let tzi = Tzi::parse(&binary(&path, "TZI")?)?;
        let dynamic = format!(r"{path}\Dynamic DST");
        let mut years = Vec::new();
        if let (Some(first), Some(last)) = (dword(&dynamic, "FirstEntry"), dword(&dynamic, "LastEntry")) {
            for year in first..=last.min(first + 200) {
                if let Some(entry) = binary(&dynamic, &year.to_string()).as_deref().and_then(Tzi::parse) {
                    years.push((year as i32, entry));
                }
            }
        }
        Some(WinZone { tzi, years })
    }

    /// Outlook sometimes writes the display name, e.g.
    /// `(UTC+01:00) Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna`.
    pub fn key_for_display_name(name: &str) -> Option<String> {
        let wanted = name.trim();
        if wanted.is_empty() {
            return None;
        }
        let root = wide(ROOT);
        let mut handle: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, root.as_ptr(), 0, KEY_READ, &mut handle) } != ERROR_SUCCESS {
            return None;
        }
        let mut found = None;
        for index in 0..1000 {
            let mut buffer = [0u16; 256];
            let mut len = buffer.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    handle,
                    index,
                    buffer.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                break;
            }
            let key = String::from_utf16_lossy(&buffer[..len as usize]);
            let path = format!(r"{ROOT}\{key}");
            let matches = ["Display", "Std", "Dlt"]
                .iter()
                .any(|value| text(&path, value).is_some_and(|shown| shown.trim().eq_ignore_ascii_case(wanted)));
            if matches {
                found = Some(key);
                break;
            }
        }
        unsafe { RegCloseKey(handle) };
        found
    }
}

#[cfg(not(windows))]
mod registry {
    use super::WinZone;
    pub fn exists(_key: &str) -> bool {
        false
    }
    pub fn load(_key: &str) -> Option<WinZone> {
        None
    }
    pub fn key_for_display_name(_name: &str) -> Option<String> {
        None
    }
}

/// IANA name -> Windows zone key, from CLDR's windowsZones (the "001"
/// mapping plus common aliases). Feeds normally carry a VTIMEZONE, so this
/// only matters for TZIDs that arrive without one.
const IANA_TO_WINDOWS: &[(&str, &str)] = &[
    ("Pacific/Pago_Pago", "UTC-11"),
    ("America/Adak", "Aleutian Standard Time"),
    ("Pacific/Honolulu", "Hawaiian Standard Time"),
    ("Pacific/Marquesas", "Marquesas Standard Time"),
    ("America/Anchorage", "Alaskan Standard Time"),
    ("America/Juneau", "Alaskan Standard Time"),
    ("America/Tijuana", "Pacific Standard Time (Mexico)"),
    ("America/Los_Angeles", "Pacific Standard Time"),
    ("America/Vancouver", "Pacific Standard Time"),
    ("US/Pacific", "Pacific Standard Time"),
    ("America/Phoenix", "US Mountain Standard Time"),
    ("America/Mazatlan", "Mountain Standard Time (Mexico)"),
    ("America/Denver", "Mountain Standard Time"),
    ("America/Edmonton", "Mountain Standard Time"),
    ("America/Boise", "Mountain Standard Time"),
    ("US/Mountain", "Mountain Standard Time"),
    ("America/Whitehorse", "Yukon Standard Time"),
    ("America/Guatemala", "Central America Standard Time"),
    ("America/Costa_Rica", "Central America Standard Time"),
    ("America/El_Salvador", "Central America Standard Time"),
    ("America/Chicago", "Central Standard Time"),
    ("America/Winnipeg", "Central Standard Time"),
    ("US/Central", "Central Standard Time"),
    ("Pacific/Easter", "Easter Island Standard Time"),
    ("America/Mexico_City", "Central Standard Time (Mexico)"),
    ("America/Monterrey", "Central Standard Time (Mexico)"),
    ("America/Regina", "Canada Central Standard Time"),
    ("America/Bogota", "SA Pacific Standard Time"),
    ("America/Lima", "SA Pacific Standard Time"),
    ("America/Panama", "SA Pacific Standard Time"),
    ("America/Cancun", "Eastern Standard Time (Mexico)"),
    ("America/New_York", "Eastern Standard Time"),
    ("America/Toronto", "Eastern Standard Time"),
    ("America/Detroit", "Eastern Standard Time"),
    ("America/Nassau", "Eastern Standard Time"),
    ("US/Eastern", "Eastern Standard Time"),
    ("America/Port-au-Prince", "Haiti Standard Time"),
    ("America/Havana", "Cuba Standard Time"),
    ("America/Indianapolis", "US Eastern Standard Time"),
    ("America/Indiana/Indianapolis", "US Eastern Standard Time"),
    ("America/Grand_Turk", "Turks And Caicos Standard Time"),
    ("America/Asuncion", "Paraguay Standard Time"),
    ("America/Halifax", "Atlantic Standard Time"),
    ("Atlantic/Bermuda", "Atlantic Standard Time"),
    ("America/Caracas", "Venezuela Standard Time"),
    ("America/Cuiaba", "Central Brazilian Standard Time"),
    ("America/La_Paz", "SA Western Standard Time"),
    ("America/Puerto_Rico", "SA Western Standard Time"),
    ("America/Santo_Domingo", "SA Western Standard Time"),
    ("America/Santiago", "Pacific SA Standard Time"),
    ("America/St_Johns", "Newfoundland Standard Time"),
    ("America/Araguaina", "Tocantins Standard Time"),
    ("America/Sao_Paulo", "E. South America Standard Time"),
    ("America/Cayenne", "SA Eastern Standard Time"),
    ("America/Buenos_Aires", "Argentina Standard Time"),
    ("America/Argentina/Buenos_Aires", "Argentina Standard Time"),
    ("America/Godthab", "Greenland Standard Time"),
    ("America/Nuuk", "Greenland Standard Time"),
    ("America/Montevideo", "Montevideo Standard Time"),
    ("America/Punta_Arenas", "Magallanes Standard Time"),
    ("America/Miquelon", "Saint Pierre Standard Time"),
    ("America/Bahia", "Bahia Standard Time"),
    ("Atlantic/South_Georgia", "UTC-02"),
    ("Atlantic/Azores", "Azores Standard Time"),
    ("Atlantic/Cape_Verde", "Cape Verde Standard Time"),
    ("Europe/London", "GMT Standard Time"),
    ("Europe/Dublin", "GMT Standard Time"),
    ("Europe/Lisbon", "GMT Standard Time"),
    ("Atlantic/Canary", "GMT Standard Time"),
    ("Atlantic/Reykjavik", "Greenwich Standard Time"),
    ("Africa/Abidjan", "Greenwich Standard Time"),
    ("Africa/Accra", "Greenwich Standard Time"),
    ("Africa/Sao_Tome", "Sao Tome Standard Time"),
    ("Africa/Casablanca", "Morocco Standard Time"),
    ("Europe/Berlin", "W. Europe Standard Time"),
    ("Europe/Amsterdam", "W. Europe Standard Time"),
    ("Europe/Rome", "W. Europe Standard Time"),
    ("Europe/Stockholm", "W. Europe Standard Time"),
    ("Europe/Vienna", "W. Europe Standard Time"),
    ("Europe/Zurich", "W. Europe Standard Time"),
    ("Europe/Oslo", "W. Europe Standard Time"),
    ("Europe/Luxembourg", "W. Europe Standard Time"),
    ("Europe/Monaco", "W. Europe Standard Time"),
    ("Europe/Malta", "W. Europe Standard Time"),
    ("Europe/Andorra", "W. Europe Standard Time"),
    ("Europe/Budapest", "Central Europe Standard Time"),
    ("Europe/Prague", "Central Europe Standard Time"),
    ("Europe/Belgrade", "Central Europe Standard Time"),
    ("Europe/Bratislava", "Central Europe Standard Time"),
    ("Europe/Ljubljana", "Central Europe Standard Time"),
    ("Europe/Paris", "Romance Standard Time"),
    ("Europe/Brussels", "Romance Standard Time"),
    ("Europe/Madrid", "Romance Standard Time"),
    ("Europe/Copenhagen", "Romance Standard Time"),
    ("Europe/Warsaw", "Central European Standard Time"),
    ("Europe/Zagreb", "Central European Standard Time"),
    ("Europe/Sarajevo", "Central European Standard Time"),
    ("Europe/Skopje", "Central European Standard Time"),
    ("Africa/Lagos", "W. Central Africa Standard Time"),
    ("Africa/Algiers", "W. Central Africa Standard Time"),
    ("Asia/Amman", "Jordan Standard Time"),
    ("Europe/Bucharest", "GTB Standard Time"),
    ("Europe/Athens", "GTB Standard Time"),
    ("Asia/Nicosia", "GTB Standard Time"),
    ("Asia/Beirut", "Middle East Standard Time"),
    ("Africa/Cairo", "Egypt Standard Time"),
    ("Europe/Chisinau", "E. Europe Standard Time"),
    ("Asia/Damascus", "Syria Standard Time"),
    ("Asia/Hebron", "West Bank Standard Time"),
    ("Africa/Johannesburg", "South Africa Standard Time"),
    ("Africa/Maputo", "South Africa Standard Time"),
    ("Africa/Harare", "South Africa Standard Time"),
    ("Europe/Kiev", "FLE Standard Time"),
    ("Europe/Kyiv", "FLE Standard Time"),
    ("Europe/Helsinki", "FLE Standard Time"),
    ("Europe/Riga", "FLE Standard Time"),
    ("Europe/Sofia", "FLE Standard Time"),
    ("Europe/Tallinn", "FLE Standard Time"),
    ("Europe/Vilnius", "FLE Standard Time"),
    ("Asia/Jerusalem", "Israel Standard Time"),
    ("Asia/Tel_Aviv", "Israel Standard Time"),
    ("Africa/Juba", "South Sudan Standard Time"),
    ("Europe/Kaliningrad", "Kaliningrad Standard Time"),
    ("Africa/Khartoum", "Sudan Standard Time"),
    ("Africa/Tripoli", "Libya Standard Time"),
    ("Africa/Windhoek", "Namibia Standard Time"),
    ("Asia/Baghdad", "Arabic Standard Time"),
    ("Europe/Istanbul", "Turkey Standard Time"),
    ("Asia/Istanbul", "Turkey Standard Time"),
    ("Asia/Riyadh", "Arab Standard Time"),
    ("Asia/Kuwait", "Arab Standard Time"),
    ("Asia/Qatar", "Arab Standard Time"),
    ("Asia/Bahrain", "Arab Standard Time"),
    ("Europe/Minsk", "Belarus Standard Time"),
    ("Europe/Moscow", "Russian Standard Time"),
    ("Africa/Nairobi", "E. Africa Standard Time"),
    ("Africa/Addis_Ababa", "E. Africa Standard Time"),
    ("Europe/Volgograd", "Volgograd Standard Time"),
    ("Asia/Tehran", "Iran Standard Time"),
    ("Asia/Dubai", "Arabian Standard Time"),
    ("Asia/Muscat", "Arabian Standard Time"),
    ("Europe/Astrakhan", "Astrakhan Standard Time"),
    ("Asia/Baku", "Azerbaijan Standard Time"),
    ("Europe/Samara", "Russia Time Zone 3"),
    ("Indian/Mauritius", "Mauritius Standard Time"),
    ("Europe/Saratov", "Saratov Standard Time"),
    ("Asia/Tbilisi", "Georgian Standard Time"),
    ("Asia/Yerevan", "Caucasus Standard Time"),
    ("Asia/Kabul", "Afghanistan Standard Time"),
    ("Asia/Tashkent", "West Asia Standard Time"),
    ("Asia/Yekaterinburg", "Ekaterinburg Standard Time"),
    ("Asia/Karachi", "Pakistan Standard Time"),
    ("Asia/Qyzylorda", "Qyzylorda Standard Time"),
    ("Asia/Calcutta", "India Standard Time"),
    ("Asia/Kolkata", "India Standard Time"),
    ("Asia/Colombo", "Sri Lanka Standard Time"),
    ("Asia/Katmandu", "Nepal Standard Time"),
    ("Asia/Kathmandu", "Nepal Standard Time"),
    ("Asia/Almaty", "Central Asia Standard Time"),
    ("Asia/Bishkek", "Central Asia Standard Time"),
    ("Asia/Dhaka", "Bangladesh Standard Time"),
    ("Asia/Omsk", "Omsk Standard Time"),
    ("Asia/Rangoon", "Myanmar Standard Time"),
    ("Asia/Yangon", "Myanmar Standard Time"),
    ("Asia/Bangkok", "SE Asia Standard Time"),
    ("Asia/Jakarta", "SE Asia Standard Time"),
    ("Asia/Saigon", "SE Asia Standard Time"),
    ("Asia/Ho_Chi_Minh", "SE Asia Standard Time"),
    ("Asia/Barnaul", "Altai Standard Time"),
    ("Asia/Hovd", "W. Mongolia Standard Time"),
    ("Asia/Krasnoyarsk", "North Asia Standard Time"),
    ("Asia/Novosibirsk", "N. Central Asia Standard Time"),
    ("Asia/Tomsk", "Tomsk Standard Time"),
    ("Asia/Shanghai", "China Standard Time"),
    ("Asia/Hong_Kong", "China Standard Time"),
    ("Asia/Macau", "China Standard Time"),
    ("Asia/Irkutsk", "North Asia East Standard Time"),
    ("Asia/Singapore", "Singapore Standard Time"),
    ("Asia/Kuala_Lumpur", "Singapore Standard Time"),
    ("Asia/Manila", "Singapore Standard Time"),
    ("Australia/Perth", "W. Australia Standard Time"),
    ("Asia/Taipei", "Taipei Standard Time"),
    ("Asia/Ulaanbaatar", "Ulaanbaatar Standard Time"),
    ("Australia/Eucla", "Aus Central W. Standard Time"),
    ("Asia/Chita", "Transbaikal Standard Time"),
    ("Asia/Tokyo", "Tokyo Standard Time"),
    ("Asia/Pyongyang", "North Korea Standard Time"),
    ("Asia/Seoul", "Korea Standard Time"),
    ("Asia/Yakutsk", "Yakutsk Standard Time"),
    ("Australia/Adelaide", "Cen. Australia Standard Time"),
    ("Australia/Darwin", "AUS Central Standard Time"),
    ("Australia/Brisbane", "E. Australia Standard Time"),
    ("Australia/Sydney", "AUS Eastern Standard Time"),
    ("Australia/Melbourne", "AUS Eastern Standard Time"),
    ("Australia/Canberra", "AUS Eastern Standard Time"),
    ("Pacific/Port_Moresby", "West Pacific Standard Time"),
    ("Pacific/Guam", "West Pacific Standard Time"),
    ("Australia/Hobart", "Tasmania Standard Time"),
    ("Asia/Vladivostok", "Vladivostok Standard Time"),
    ("Australia/Lord_Howe", "Lord Howe Standard Time"),
    ("Pacific/Bougainville", "Bougainville Standard Time"),
    ("Asia/Srednekolymsk", "Russia Time Zone 10"),
    ("Asia/Magadan", "Magadan Standard Time"),
    ("Pacific/Norfolk", "Norfolk Standard Time"),
    ("Asia/Sakhalin", "Sakhalin Standard Time"),
    ("Pacific/Guadalcanal", "Central Pacific Standard Time"),
    ("Asia/Kamchatka", "Russia Time Zone 11"),
    ("Pacific/Auckland", "New Zealand Standard Time"),
    ("Pacific/Fiji", "Fiji Standard Time"),
    ("Pacific/Chatham", "Chatham Islands Standard Time"),
    ("Pacific/Tongatapu", "Tonga Standard Time"),
    ("Pacific/Apia", "Samoa Standard Time"),
    ("Pacific/Kiritimati", "Line Islands Standard Time"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    /// US Eastern as a VTIMEZONE would describe it (2007 rules).
    pub fn new_york() -> Zone {
        let rule = |text: &str| Some(rrule::parse(text).unwrap());
        Zone::Rules(
            Rules::from_observances(vec![
                Observance {
                    offset_from: -5 * 3600,
                    offset_to: -4 * 3600,
                    start: at("2007-03-11 02:00"),
                    rule: rule("FREQ=YEARLY;BYMONTH=3;BYDAY=2SU"),
                    rdates: vec![],
                },
                Observance {
                    offset_from: -4 * 3600,
                    offset_to: -5 * 3600,
                    start: at("2007-11-04 02:00"),
                    rule: rule("FREQ=YEARLY;BYMONTH=11;BYDAY=1SU"),
                    rdates: vec![],
                },
            ])
            .unwrap(),
        )
    }

    #[test]
    fn offsets_parse() {
        assert_eq!(parse_offset("+0530"), Some(19_800));
        assert_eq!(parse_offset("-0400"), Some(-14_400));
        assert_eq!(parse_offset("+010000"), Some(3600));
        assert_eq!(parse_offset("0100"), None);
    }

    #[test]
    fn vtimezone_rules_follow_dst() {
        let zone = new_york();
        // Winter: UTC-5. Summer: UTC-4.
        assert_eq!(zone.to_utc(at("2026-01-15 09:00")), at("2026-01-15 14:00"));
        assert_eq!(zone.to_utc(at("2026-07-15 09:00")), at("2026-07-15 13:00"));
        // 2026 changes: 8 March and 1 November.
        assert_eq!(zone.to_utc(at("2026-03-07 09:00")), at("2026-03-07 14:00"));
        assert_eq!(zone.to_utc(at("2026-03-09 09:00")), at("2026-03-09 13:00"));
        // The spring-forward gap: 02:30 doesn't exist and reads as 03:30 EDT.
        assert_eq!(zone.to_utc(at("2026-03-08 02:30")), at("2026-03-08 07:30"));
        // The fall-back overlap: 01:30 happens twice; the first (EDT) wins.
        assert_eq!(zone.to_utc(at("2026-11-01 01:30")), at("2026-11-01 05:30"));
        assert_eq!(zone.from_utc(at("2026-11-01 06:30")), at("2026-11-01 01:30"));
        assert_eq!(zone.from_utc(at("2026-07-15 13:00")), at("2026-07-15 09:00"));
    }

    #[test]
    fn utc_and_etc_zones_need_no_rules() {
        assert!(matches!(simple("UTC"), Some(Zone::Fixed(0))));
        assert!(matches!(simple("Etc/GMT+5"), Some(Zone::Fixed(-18_000))));
        assert!(matches!(simple("Etc/GMT-14"), Some(Zone::Fixed(50_400))));
    }

    #[test]
    fn prefixed_iana_names_are_recognised() {
        assert_eq!(canonical_iana("/mozilla.org/20050126_1/America/New_York"), Some("America/New_York"));
        assert_eq!(canonical_iana("\"Europe/Paris\""), Some("Europe/Paris"));
    }

    #[test]
    fn tzi_bytes_parse() {
        // W. Europe Standard Time as stored in the registry.
        let bytes: [u8; 44] = [
            0xc4, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0xc4, 0xff, 0xff, 0xff, 0, 0, 10, 0, 0, 0, 5, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0,
            5, 0, 2, 0, 0, 0, 0, 0, 0, 0,
        ];
        let tzi = Tzi::parse(&bytes).unwrap();
        assert_eq!((tzi.bias, tzi.daylight_bias), (-60, -60));
        assert_eq!((tzi.standard_date.month, tzi.standard_date.day, tzi.standard_date.hour), (10, 5, 3));
        let zone = Zone::Rules(Rules::from_windows(WinZone { tzi, years: vec![] }));
        // Last Sunday of March / October.
        assert_eq!(zone.to_utc(at("2026-03-28 12:00")), at("2026-03-28 11:00"));
        assert_eq!(zone.to_utc(at("2026-03-30 12:00")), at("2026-03-30 10:00"));
        assert_eq!(zone.to_utc(at("2026-10-26 12:00")), at("2026-10-26 11:00"));
    }

    /// Reads the real registry: Windows ships these zones.
    #[cfg(windows)]
    #[test]
    fn windows_zones_by_key_iana_and_display_name() {
        for name in ["W. Europe Standard Time", "Europe/Berlin", "(UTC+01:00) Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna"] {
            let zone = windows(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(zone.to_utc(at("2026-01-10 10:00")), at("2026-01-10 09:00"), "{name}");
            assert_eq!(zone.to_utc(at("2026-07-10 10:00")), at("2026-07-10 08:00"), "{name}");
        }
        let eastern = windows("Eastern Standard Time").unwrap();
        assert_eq!(eastern.to_utc(at("2026-03-09 09:00")), at("2026-03-09 13:00"));
        assert!(windows("Mars/Olympus_Mons").is_none());
    }
}
