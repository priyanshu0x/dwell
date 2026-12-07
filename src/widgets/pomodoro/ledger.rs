//! The log of completed focus sessions (`pomodoro-log.json`): enough for
//! today's count and minutes and a week of daily counts. Kept for 30 days.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FILE: &str = "pomodoro-log.json";
pub const KEEP_DAYS: i64 = 30;
/// Where the Kotlin app kept its history (`~/.screensaver/widget-data/<dir>/<sha256 of the key>`).
pub const KOTLIN_DIR: &str = "com.droidslife.screensaver.pomodoro";
/// SHA-256 of "pomodoro-history.json", the Kotlin storage key.
pub const KOTLIN_KEY_HASH: &str = "71e392a1142d09aaad5a91e9e741e45bfb863ccc31add50322c6b774fc8ed248";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// The local day it finished on, so counts don't shift with time zones.
    pub day: NaiveDate,
    /// Unix milliseconds when it finished.
    pub ended: i64,
    pub seconds: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub sessions: Vec<Session>,
}

impl Ledger {
    pub fn record(&mut self, session: Session) {
        let cutoff = session.day - chrono::Duration::days(KEEP_DAYS);
        self.sessions.push(session);
        self.sessions.retain(|kept| kept.day > cutoff);
    }

    pub fn on(&self, day: NaiveDate) -> (u32, u32) {
        self.sessions
            .iter()
            .filter(|session| session.day == day)
            .fold((0, 0), |(count, seconds), session| (count + 1, seconds + session.seconds))
    }

    /// Sessions per day for the week ending `today`, oldest first.
    pub fn week(&self, today: NaiveDate) -> [u32; 7] {
        let mut counts = [0; 7];
        for (index, count) in counts.iter_mut().enumerate() {
            *count = self.on(today - chrono::Duration::days(6 - index as i64)).0;
        }
        counts
    }
}

/// `Ok(None)` when there is no file yet; an error message when it doesn't read.
pub fn load(path: &Path) -> Result<Option<Ledger>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map(Some)
            .map_err(|error| format!("{FILE} doesn't read (line {}: {error})", error.line())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{FILE} can't be opened: {error}")),
    }
}

pub fn save(path: &Path, ledger: &Ledger) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(ledger).map_err(std::io::Error::other)?;
    crate::settings::store::write_atomic(path, &text)
}

/// The Kotlin `PomodoroHistory`: `{"days": {"yyyy-mm-dd": {"sessions":
/// [{"startEpochMillis", "label", "durationSeconds"}]}}}`. Labels are not
/// kept; Dwell doesn't have them.
pub fn from_kotlin(text: &str) -> Result<Ledger, String> {
    #[derive(Deserialize)]
    struct History {
        #[serde(default)]
        days: std::collections::BTreeMap<String, Day>,
    }
    #[derive(Deserialize)]
    struct Day {
        #[serde(default)]
        sessions: Vec<KotlinSession>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct KotlinSession {
        start_epoch_millis: i64,
        duration_seconds: i64,
    }
    let history: History = serde_json::from_str(text).map_err(|_| "the Kotlin pomodoro history isn't in the expected shape".to_string())?;
    let mut sessions = Vec::new();
    for (key, day) in history.days {
        // Kotlin pruned unparsable keys too.
        let Ok(date) = NaiveDate::parse_from_str(&key, "%Y-%m-%d") else {
            continue;
        };
        for session in day.sessions {
            let seconds = session.duration_seconds.clamp(0, u32::MAX as i64);
            sessions.push(Session { day: date, ended: session.start_epoch_millis + seconds * 1000, seconds: seconds as u32 });
        }
    }
    sessions.sort_by_key(|session| session.ended);
    Ok(Ledger { sessions })
}

/// The Kotlin history from its widget storage, or `Ok(None)` if it had none.
pub fn read_kotlin(widget_data: &Path) -> Result<Option<Ledger>, String> {
    let folder = widget_data.join(KOTLIN_DIR);
    let json = folder.join(format!("{KOTLIN_KEY_HASH}.json"));
    let bin = folder.join(format!("{KOTLIN_KEY_HASH}.bin"));
    let value = if let Ok(text) = std::fs::read_to_string(&json) {
        serde_json::from_str::<String>(&text).map_err(|_| "the Kotlin pomodoro file isn't a JSON string".to_string())?
    } else if let Ok(bytes) = std::fs::read(&bin) {
        crate::widgets::todos::local::java_string(&bytes)
            .ok_or_else(|| "the Kotlin pomodoro file isn't a serialised string".to_string())?
    } else {
        return Ok(None);
    };
    from_kotlin(&value).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dwell-pomodoro-ledger-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Made-up history in the Kotlin shape, with a key that doesn't parse.
    const KOTLIN: &str = r#"{"days":{
        "2026-12-05":{"sessions":[{"startEpochMillis":1764900000000,"label":"Made-up essay","durationSeconds":1500}]},
        "2026-12-07":{"sessions":[
            {"startEpochMillis":1765080000000,"label":"","durationSeconds":1500},
            {"startEpochMillis":1765090000000,"label":"x","durationSeconds":3000}]},
        "garbage":{"sessions":[{"startEpochMillis":1,"label":"","durationSeconds":60}]}
    }}"#;

    #[test]
    fn counts_today_and_the_week() {
        let mut ledger = from_kotlin(KOTLIN).unwrap();
        assert_eq!(ledger.sessions.len(), 3);
        assert_eq!(ledger.on(day("2026-12-07")), (2, 4500));
        assert_eq!(ledger.week(day("2026-12-07")), [0, 0, 0, 0, 1, 0, 2]);
        ledger.record(Session { day: day("2026-12-08"), ended: 1765170000000, seconds: 1500 });
        assert_eq!(ledger.week(day("2026-12-08")), [0, 0, 0, 1, 0, 2, 1]);
    }

    #[test]
    fn old_days_are_pruned_on_record() {
        let mut ledger = from_kotlin(KOTLIN).unwrap();
        ledger.record(Session { day: day("2027-01-05"), ended: 0, seconds: 60 });
        // 2026-12-05 is 31 days before; 2026-12-07 is 29 days before.
        assert_eq!(ledger.sessions.iter().map(|s| s.day).collect::<Vec<_>>(), [day("2026-12-07"), day("2026-12-07"), day("2027-01-05")]);
    }

    #[test]
    fn the_file_round_trips_and_a_broken_one_is_reported() {
        let dir = temp_dir("file");
        let path = dir.join(FILE);
        assert_eq!(load(&path), Ok(None));
        let ledger = from_kotlin(KOTLIN).unwrap();
        save(&path, &ledger).unwrap();
        assert_eq!(load(&path), Ok(Some(ledger)));
        std::fs::write(&path, "{ \"sessions\": [ ").unwrap();
        assert!(load(&path).unwrap_err().contains(FILE));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn both_kotlin_storage_encodings_are_read() {
        let dir = temp_dir("kotlin");
        assert_eq!(read_kotlin(&dir), Ok(None));
        let folder = dir.join(KOTLIN_DIR);
        std::fs::create_dir_all(&folder).unwrap();
        let bin = crate::widgets::todos::local::tests::java_serialised(KOTLIN);
        std::fs::write(folder.join(format!("{KOTLIN_KEY_HASH}.bin")), bin).unwrap();
        assert_eq!(read_kotlin(&dir).unwrap().unwrap().sessions.len(), 3);
        std::fs::write(folder.join(format!("{KOTLIN_KEY_HASH}.json")), serde_json::to_string(r#"{"days":{}}"#).unwrap()).unwrap();
        assert_eq!(read_kotlin(&dir), Ok(Some(Ledger::default())));
        std::fs::write(folder.join(format!("{KOTLIN_KEY_HASH}.json")), "[]").unwrap();
        assert!(read_kotlin(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
