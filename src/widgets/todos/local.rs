//! The local provider: a task list kept in `todos-local.json` in Dwell's
//! data directory, plus the reader for the Kotlin app's local list, which
//! only the one-time first-run import uses.
//!
//! A file that exists but can't be read is reported and never written over:
//! it holds the user's tasks.

use super::model::{clamp_priority, Due, Task};
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FILE: &str = "todos-local.json";
const VERSION: u32 = 1;
/// Completed tasks are kept this long (for the DONE section), then dropped.
const KEEP_DONE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    tasks: Vec<Task>,
}

/// `Ok(None)` when there is no file yet.
pub fn load(path: &Path) -> Result<Option<Vec<Task>>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("couldn't read {}: {error}", path.display())),
    };
    let document: Document = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|error| {
        format!("{} line {}, column {} doesn't parse", FILE, error.line(), error.column())
    })?;
    if document.version > VERSION {
        return Err(format!("{FILE} was written by a newer Dwell"));
    }
    Ok(Some(document.tasks))
}

/// Writes atomically, dropping tasks completed more than a week before `now_ms`.
pub fn save(path: &Path, tasks: &[Task], now_ms: i64) -> std::io::Result<()> {
    let kept: Vec<Task> = tasks
        .iter()
        .filter(|task| !task.done || task.done_ms.is_none_or(|at| now_ms - at < KEEP_DONE_MS))
        .cloned()
        .collect();
    let text = serde_json::to_string_pretty(&Document { version: VERSION, tasks: kept }).map_err(std::io::Error::other)?;
    crate::settings::store::write_atomic(path, &text)
}

/// Where the Kotlin app kept its local list: its per-widget storage folder,
/// with each key stored under the SHA-256 of its name. This is
/// SHA-256("todos.json"); `.json` holds the value as a JSON string, the
/// older `.bin` as a Java-serialised String.
pub const KOTLIN_DIR: &str = "com.droidslife.screensaver.todos";
pub const KOTLIN_KEY_HASH: &str = "6fb38d0a1823219df0dafb5173f6681cd4815df55b0df3b385bb8ec2f3c9f341";

/// The Kotlin list as stored by its widget storage, or `Ok(None)` if the
/// Kotlin app never kept a local list.
pub fn read_kotlin(widget_data: &Path) -> Result<Option<Vec<Task>>, String> {
    let folder = widget_data.join(KOTLIN_DIR);
    let json = folder.join(format!("{KOTLIN_KEY_HASH}.json"));
    let bin = folder.join(format!("{KOTLIN_KEY_HASH}.bin"));
    let value = if let Ok(text) = std::fs::read_to_string(&json) {
        serde_json::from_str::<String>(&text).map_err(|_| "the Kotlin todo file isn't a JSON string".to_string())?
    } else if let Ok(bytes) = std::fs::read(&bin) {
        java_string(&bytes).ok_or_else(|| "the Kotlin todo file isn't a serialised string".to_string())?
    } else {
        return Ok(None);
    };
    from_kotlin(&value).map(Some)
}

/// The Kotlin `StoredTodo` list: `{id, text, done, createdAt, updatedAt,
/// priority, dueDate, dueTime}` with epoch-millisecond times.
pub fn from_kotlin(text: &str) -> Result<Vec<Task>, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Stored {
        id: String,
        text: String,
        #[serde(default)]
        done: bool,
        #[serde(default)]
        created_at: i64,
        #[serde(default)]
        updated_at: i64,
        #[serde(default)]
        priority: Option<i64>,
        #[serde(default)]
        due_date: Option<String>,
        #[serde(default)]
        due_time: Option<String>,
    }
    let stored: Vec<Stored> = serde_json::from_str(text).map_err(|error| format!("the Kotlin todo list doesn't parse: {error}"))?;
    Ok(stored
        .into_iter()
        .enumerate()
        .filter(|(_, todo)| !todo.text.trim().is_empty())
        .map(|(index, todo)| {
            // A malformed date drops the date, not the task.
            let date = todo.due_date.as_deref().and_then(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok());
            let time = todo.due_time.as_deref().and_then(|time| {
                NaiveTime::parse_from_str(time, "%H:%M:%S").or_else(|_| NaiveTime::parse_from_str(time, "%H:%M")).ok()
            });
            Task {
                id: todo.id,
                title: todo.text.trim().to_string(),
                priority: clamp_priority(todo.priority.unwrap_or(1)),
                due: date.map(|date| Due { date, time }),
                parent_id: None,
                done: todo.done,
                order: index as i64,
                created_ms: todo.created_at,
                done_ms: todo.done.then_some(todo.updated_at),
                note: false,
            }
        })
        .collect())
}

/// Decodes `ObjectOutputStream.writeObject(String)`: the stream header, then
/// TC_STRING (u16 length) or TC_LONGSTRING (u64 length) and "modified UTF-8".
pub(crate) fn java_string(bytes: &[u8]) -> Option<String> {
    let body = bytes.strip_prefix(&[0xAC, 0xED, 0x00, 0x05])?;
    let (len, data) = match body.first()? {
        0x74 => (u16::from_be_bytes(body.get(1..3)?.try_into().ok()?) as usize, body.get(3..)?),
        0x7C => (u64::from_be_bytes(body.get(1..9)?.try_into().ok()?) as usize, body.get(9..)?),
        _ => return None,
    };
    modified_utf8(data.get(..len)?)
}

/// Java's modified UTF-8 encodes UTF-16 code units (so astral characters
/// arrive as surrogate pairs, NUL as two bytes); decode to units first.
fn modified_utf8(bytes: &[u8]) -> Option<String> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let first = bytes[at] as u16;
        let (unit, width) = if first < 0x80 {
            (first, 1)
        } else if first & 0xE0 == 0xC0 {
            (((first & 0x1F) << 6) | (*bytes.get(at + 1)? as u16 & 0x3F), 2)
        } else if first & 0xF0 == 0xE0 {
            let second = *bytes.get(at + 1)? as u16 & 0x3F;
            let third = *bytes.get(at + 2)? as u16 & 0x3F;
            (((first & 0x0F) << 12) | (second << 6) | third, 3)
        } else {
            return None;
        };
        units.push(unit);
        at += width;
    }
    String::from_utf16(&units).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dwell-todos-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Made-up tasks in the Kotlin StoredTodo shape.
    const KOTLIN_LIST: &str = r#"[
        {"id":"todo-1","text":"Water the ferns","done":false,"createdAt":1700000000000,"updatedAt":1700000000000},
        {"id":"todo-2","text":"Post the parcel","done":true,"createdAt":1700000001000,"updatedAt":1700000500000,"priority":4,"dueDate":"2026-12-08","dueTime":"09:30"},
        {"id":"todo-3","text":"   ","done":false,"createdAt":1,"updatedAt":1},
        {"id":"todo-4","text":"Bad date","done":false,"createdAt":2,"updatedAt":2,"dueDate":"soon","priority":9}
    ]"#;

    pub(crate) fn java_serialised(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xAC, 0xED, 0x00, 0x05, 0x74];
        let mut encoded = Vec::new();
        for unit in text.encode_utf16() {
            match unit {
                0x0001..=0x007F => encoded.push(unit as u8),
                0x0000 | 0x0080..=0x07FF => {
                    encoded.push(0xC0 | (unit >> 6) as u8);
                    encoded.push(0x80 | (unit & 0x3F) as u8);
                }
                _ => {
                    encoded.push(0xE0 | (unit >> 12) as u8);
                    encoded.push(0x80 | ((unit >> 6) & 0x3F) as u8);
                    encoded.push(0x80 | (unit & 0x3F) as u8);
                }
            }
        }
        bytes.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
        bytes.extend(encoded);
        bytes
    }

    #[test]
    fn kotlin_stored_todos_convert() {
        let tasks = from_kotlin(KOTLIN_LIST).unwrap();
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].title, "Water the ferns");
        assert_eq!((tasks[0].priority, tasks[0].done, tasks[0].due), (1, false, None));
        let parcel = &tasks[1];
        assert!(parcel.done);
        assert_eq!(parcel.done_ms, Some(1700000500000));
        assert_eq!(parcel.priority, 4);
        assert_eq!(parcel.due.unwrap().date, NaiveDate::from_ymd_opt(2026, 12, 8).unwrap());
        assert_eq!(parcel.due.unwrap().time, NaiveTime::from_hms_opt(9, 30, 0));
        assert_eq!((tasks[2].due, tasks[2].priority), (None, 4));
    }

    #[test]
    fn both_kotlin_storage_encodings_are_read() {
        let dir = temp_dir("kotlin");
        assert_eq!(read_kotlin(&dir).unwrap(), None);
        let folder = dir.join(KOTLIN_DIR);
        std::fs::create_dir_all(&folder).unwrap();
        let list = r#"[{"id":"x","text":"Tea for two ☕ 𝄞","done":false,"createdAt":1,"updatedAt":1}]"#;
        std::fs::write(folder.join(format!("{KOTLIN_KEY_HASH}.bin")), java_serialised(list)).unwrap();
        assert_eq!(read_kotlin(&dir).unwrap().unwrap()[0].title, "Tea for two ☕ 𝄞");
        // The newer JSON form wins over a leftover .bin.
        std::fs::write(folder.join(format!("{KOTLIN_KEY_HASH}.json")), serde_json::to_string("[]").unwrap()).unwrap();
        assert_eq!(read_kotlin(&dir).unwrap(), Some(vec![]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn local_file_round_trips_and_prunes_old_done_tasks() {
        let dir = temp_dir("local");
        let path = dir.join(FILE);
        assert_eq!(load(&path).unwrap(), None);
        let mut tasks = from_kotlin(KOTLIN_LIST).unwrap();
        tasks[1].done_ms = Some(1_000);
        save(&path, &tasks, 1_000 + KEEP_DONE_MS + 1).unwrap();
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded.len(), 2);
        assert!(loaded.iter().all(|task| !task.done));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_file_is_an_error_not_an_empty_list() {
        let dir = temp_dir("broken");
        let path = dir.join(FILE);
        std::fs::write(&path, "{ \"version\": 1, \"tasks\": [ ").unwrap();
        let error = load(&path).unwrap_err();
        assert!(error.contains("doesn't parse"), "{error}");
        std::fs::write(&path, r#"{ "version": 9, "tasks": [] }"#).unwrap();
        assert!(load(&path).unwrap_err().contains("newer Dwell"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
