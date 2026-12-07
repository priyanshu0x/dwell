//! One finding about a custom widget, phrased for whoever fixes it (a
//! person or an AI assistant): what is wrong, where, and the fix.

use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub severity: Severity,
    /// Stable, machine-readable kind, e.g. `manifest.unknown-key`.
    pub code: &'static str,
    /// Relative to the widget folder; empty when not about one file.
    pub file: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
    pub fix: String,
}

impl Problem {
    pub fn error(code: &'static str, file: impl Into<String>, message: impl Into<String>, fix: impl Into<String>) -> Problem {
        Problem { severity: Severity::Error, code, file: file.into(), line: None, column: None, message: message.into(), fix: fix.into() }
    }

    pub fn warning(code: &'static str, file: impl Into<String>, message: impl Into<String>, fix: impl Into<String>) -> Problem {
        Problem { severity: Severity::Warning, ..Problem::error(code, file, message, fix) }
    }

    pub fn at(mut self, line: usize, column: usize) -> Problem {
        self.line = Some(line);
        self.column = Some(column);
        self
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// `widget.json:4:5: error: ... (fix: ...)`
    pub fn render(&self) -> String {
        let mut place = self.file.clone();
        if let Some(line) = self.line {
            place.push_str(&format!(":{line}"));
            if let Some(column) = self.column {
                place.push_str(&format!(":{column}"));
            }
        }
        let kind = if self.is_error() { "error" } else { "warning" };
        let mut text = if place.is_empty() { format!("{kind}: {}", self.message) } else { format!("{place}: {kind}: {}", self.message) };
        text.push_str(&format!(" [{}]", self.code));
        if !self.fix.is_empty() {
            text.push_str("\n    fix: ");
            text.push_str(&self.fix);
        }
        text
    }

    pub fn to_json(&self) -> Value {
        json!({
            "severity": if self.is_error() { "error" } else { "warning" },
            "code": self.code,
            "file": self.file,
            "line": self.line,
            "column": self.column,
            "message": self.message,
            "fix": self.fix,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendering_names_place_kind_and_fix() {
        let problem = Problem::error("manifest.id", "widget.json", "bad id", "use lowercase").at(3, 9);
        assert_eq!(problem.render(), "widget.json:3:9: error: bad id [manifest.id]\n    fix: use lowercase");
        assert_eq!(problem.to_json()["line"], 3);
        let bare = Problem::warning("data.unused", "", "x", "");
        assert_eq!(bare.render(), "warning: x [data.unused]");
    }
}
