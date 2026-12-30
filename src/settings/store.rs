//! Where Dwell keeps its files, and how settings.json is read and written.
//!
//! The data directory is `%APPDATA%\Dwell` (roaming AppData): it is the
//! Windows home for per-user settings, outside the folders Controlled Folder
//! Access guards, and apart from `%LOCALAPPDATA%\Dwell`, which the Kotlin
//! app's installer uses for its program files. `DWELL_DATA_DIR` overrides it
//! for tests and portable installs.
//!
//! Writes go to a temporary file that then replaces settings.json, so a
//! crash never leaves it half written. Changes made by the app are patched
//! into the parsed document, so the user's key order and any fields this
//! build doesn't know survive.

use super::Settings;
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const SETTINGS_FILE: &str = "settings.json";

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DWELL_DATA_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    default_data_dir()
}

#[cfg(windows)]
fn default_data_dir() -> PathBuf {
    // The file editor and Explorer also need to see this path outside
    // MSIX's app-data redirection. Use this package's LocalState folder.
    #[cfg(feature = "microsoft-store")]
    if let Ok(folder) = windows::Storage::ApplicationData::Current().and_then(|data| data.LocalFolder()).and_then(|folder| folder.Path()) {
        return PathBuf::from(folder.to_os_string()).join("Dwell");
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("AppData").join("Roaming")))
        .unwrap_or_default();
    base.join("Dwell")
}

/// `$XDG_CONFIG_HOME/dwell` (`~/.config/dwell`): settings.json is meant to
/// be read and edited, and config is where people look for such a file. The
/// caches and logs live beside it, as on Windows, so "everything Dwell
/// keeps" stays one folder to back up, move or delete.
#[cfg(not(windows))]
fn default_data_dir() -> PathBuf {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let base = absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config"))).unwrap_or_default();
    base.join("dwell")
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

/// `Ok(None)` when the file doesn't exist yet. Errors are messages for the
/// user, with line and column for syntax and type mistakes.
pub fn read(path: &Path) -> Result<Option<Settings>, Vec<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(vec![format!("couldn't read {}: {error}", path.display())]),
    }
}

pub fn parse(text: &str) -> Result<Settings, Vec<String>> {
    // A BOM is what Notepad adds on some systems; it is not a user error.
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str(text).map_err(|error| {
        vec![format!("{SETTINGS_FILE} line {}, column {}: {}", error.line(), error.column(), describe(&error))]
    })
}

/// serde's message without its own trailing "at line X column Y".
fn describe(error: &serde_json::Error) -> String {
    let message = error.to_string();
    match message.rfind(" at line ") {
        Some(cut) => message[..cut].to_string(),
        None => message,
    }
}

pub fn write_new(path: &Path, settings: &Settings) -> io::Result<()> {
    let text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    write_atomic(path, &text)
}

/// Applies `change` to the document on disk and writes it back. Refuses to
/// touch a file that doesn't parse: it is the user's, mid-edit.
pub fn patch(path: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    let mut root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "settings.json is not a JSON object"))?;
    change(object);
    write_atomic(path, &serde_json::to_string_pretty(&root).map_err(io::Error::other)?)
}

pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let staged = path.with_extension("json.tmp");
    std::fs::write(&staged, text)?;
    // On Windows this is MoveFileEx with REPLACE_EXISTING.
    std::fs::rename(&staged, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwell-store-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn syntax_and_type_errors_carry_a_position() {
        let syntax = parse("{\n  \"clock\": { \"hour24\": true,, }\n}").unwrap_err();
        assert!(syntax[0].starts_with("settings.json line 2, column"), "{syntax:?}");
        let types = parse("{\n  \"idle\": { \"timeoutSeconds\": \"five\" }\n}").unwrap_err();
        assert!(types[0].contains("line 2") && types[0].contains("invalid type"), "{types:?}");
        assert!(!types[0].contains(" at line "), "{types:?}");
    }

    #[test]
    fn a_byte_order_mark_is_accepted() {
        assert!(parse("\u{feff}{}").is_ok());
    }

    #[test]
    fn missing_file_is_not_an_error() {
        let dir = temp_dir("missing");
        assert_eq!(read(&dir.join(SETTINGS_FILE)), Ok(None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn patch_keeps_unknown_fields_and_order() {
        let dir = temp_dir("patch");
        let path = dir.join(SETTINGS_FILE);
        std::fs::write(&path, r#"{ "zeta": 1, "activeLayout": "clock", "alpha": { "keep": true } }"#).unwrap();
        patch(&path, |root| {
            root.insert("activeLayout".into(), json!("focus"));
        })
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let root: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(root, json!({ "zeta": 1, "activeLayout": "focus", "alpha": { "keep": true } }));
        assert!(text.find("zeta").unwrap() < text.find("alpha").unwrap());
        assert!(!dir.join("settings.json.tmp").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn patch_refuses_a_broken_file() {
        let dir = temp_dir("broken");
        let path = dir.join(SETTINGS_FILE);
        std::fs::write(&path, "{ \"activeLayout\": ").unwrap();
        assert!(patch(&path, |root| {
            root.clear();
        })
        .is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ \"activeLayout\": ");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn new_files_round_trip() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join(SETTINGS_FILE);
        let settings = Settings::default();
        write_new(&path, &settings).unwrap();
        assert_eq!(read(&path), Ok(Some(settings)));
        let _ = std::fs::remove_dir_all(dir);
    }
}
