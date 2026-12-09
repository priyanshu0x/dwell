//! crash-log.txt in the data directory: one short entry per crash, newest
//! last, capped in size. Written by the supervisor only, never sent anywhere.
//! Panic messages are scrubbed: they can quote values, and those may be
//! user content (a city, a task) or secrets (a token, a private URL).

use std::path::{Path, PathBuf};

pub const FILE: &str = "crash-log.txt";
const MAX_BYTES: usize = 64 * 1024;
/// Trimmed to this when over the cap, so it isn't rewritten on every crash.
const TRIM_TO: usize = 48 * 1024;
const SEPARATOR: &str = "\n\n";

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

pub fn append(data_dir: &Path, entry: &str) -> std::io::Result<()> {
    let path = path(data_dir);
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with(SEPARATOR) {
        text.push_str(SEPARATOR);
    }
    text.push_str(entry.trim_end());
    text.push_str(SEPARATOR);
    crate::settings::store::write_atomic(&path, &cap(&text))
}

/// Drops the oldest entries once the log passes the cap.
fn cap(text: &str) -> String {
    if text.len() <= MAX_BYTES {
        return text.to_string();
    }
    let mut start = text.len() - TRIM_TO;
    match text[start..].find(SEPARATOR) {
        Some(at) => start += at + SEPARATOR.len(),
        None => {
            while !text.is_char_boundary(start) {
                start += 1;
            }
        }
    }
    format!("(older entries removed)\n\n{}", &text[start..])
}

/// Keeps a panic message's shape (what failed, where) and drops values:
/// quoted text, URLs, long tokens, and the user's profile path.
pub fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    for c in text.chars() {
        if c == '"' {
            if quoted {
                out.push_str("…\"");
            } else {
                out.push('"');
            }
            quoted = !quoted;
            continue;
        }
        if !quoted {
            out.push(if c.is_control() { ' ' } else { c });
        }
    }
    let profile = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    let words: Vec<String> = out
        .split(' ')
        .map(|word| {
            let lower = word.to_ascii_lowercase();
            if lower.contains("://") || lower.starts_with("webcal:") {
                return "<url>".to_string();
            }
            let token = word.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').count();
            if token >= 24 && token * 10 >= word.chars().count() * 9 && !word.contains(".rs") {
                return "<redacted>".to_string();
            }
            if !profile.is_empty() && lower.contains(&profile.to_ascii_lowercase()) {
                return "<profile path>".to_string();
            }
            word.to_string()
        })
        .collect();
    let joined = words.join(" ");
    crate::custom::runner::clip(joined.trim(), 400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_scrubbed_but_the_shape_stays() {
        let message = "called `Result::unwrap()` on an `Err` value: Parse(\"Springfield, 742 Evergreen\") at src/widgets/x.rs:12:5";
        let clean = scrub(message);
        assert!(!clean.contains("Springfield"), "{clean}");
        assert!(clean.contains("src/widgets/x.rs:12:5") && clean.contains("Result::unwrap()"), "{clean}");
        assert_eq!(scrub("fetch https://calendar.example/private/abc.ics failed"), "fetch <url> failed");
        assert_eq!(scrub("token 0123456789abcdefABCDEF0123456789 rejected"), "token <redacted> rejected");
        assert_eq!(scrub("line\none"), "line one");
    }

    #[test]
    fn the_log_is_capped_from_the_oldest_end() {
        let dir = std::env::temp_dir().join(format!("dwell-crashlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for index in 0..400 {
            append(&dir, &format!("entry {index}\n  {}", "x".repeat(300))).unwrap();
        }
        let text = std::fs::read_to_string(path(&dir)).unwrap();
        assert!(text.len() <= MAX_BYTES, "{}", text.len());
        assert!(text.starts_with("(older entries removed)"));
        assert!(text.contains("entry 399") && !text.contains("entry 0\n"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
