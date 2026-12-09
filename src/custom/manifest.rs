//! `widget.json`: what a custom widget is, what it shows and what it runs.
//! Parsed by hand from a `serde_json::Value` so every mistake becomes a
//! `Problem` that names the field, says what is wrong and how to fix it, with
//! a line and column when the key can be found in the text.

use super::extract::DataMap;
use super::http::UrlSpec;
use super::problem::{Problem, Severity};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The manifest format this build reads. Newer manifests are refused, never
/// half understood.
pub const API_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = "widget.json";
pub const DEFAULT_UI: &str = "widget.slint";
const ID_MAX: usize = 40;
const MIN_COMMAND_REFRESH: u64 = 10;
const MIN_SCRIPT_REFRESH: u64 = 10;
const MIN_FILE_REFRESH: u64 = 2;
const MIN_URL_REFRESH: u64 = 30;
const MAX_TIMEOUT: u64 = 120;
const MAX_STEPS: u32 = 64;
const OS_KEYS: [&str; 3] = ["windows", "linux", "macos"];

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub api_version: u32,
    pub id: String,
    pub name: String,
    pub description: String,
    /// The Slint file, relative to the widget folder.
    pub ui: String,
    /// Never empty; the first is the default.
    pub variants: Vec<Variant>,
    pub source: Source,
    pub secrets: Vec<SecretDecl>,
    /// Hosts the widget contacts. For a script, a declaration shown on the
    /// approval screen; for a URL source, the only hosts besides the URL's
    /// own that a redirect may lead to (enforced).
    pub network: Vec<String>,
    pub actions: Vec<Action>,
    /// Sample output (a JSON file in the folder) for `check --sample` and previews.
    pub sample: Option<String>,
    /// Picks the properties out of the source's JSON; without it, the JSON's
    /// top-level keys are the properties.
    pub map: Option<DataMap>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    pub id: String,
    pub min_cols: u32,
    pub min_rows: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Pure UI: nothing to load.
    None,
    /// A JSON file, re-read every `refresh`. Relative paths are in the widget folder.
    File { path: String, refresh: Duration },
    /// One command per system it supports (see `for_this_os`).
    Command { runs: Vec<CommandSpec>, refresh: Duration },
    /// Dwell fetches JSON over HTTPS itself; runs nothing.
    Url { request: UrlSpec, refresh: Duration },
    /// A Rhai script, run by Dwell in its sandbox (src/custom/script.rs).
    Script { run: ScriptSpec, refresh: Duration },
}

/// The systems a command can be written for. `Any`: one command for all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Any,
    Windows,
    Linux,
    Macos,
}

impl Os {
    pub fn current() -> Option<Os> {
        if cfg!(windows) {
            Some(Os::Windows)
        } else if cfg!(target_os = "linux") {
            Some(Os::Linux)
        } else if cfg!(target_os = "macos") {
            Some(Os::Macos)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Os::Any => "any system",
            Os::Windows => "Windows",
            Os::Linux => "Linux",
            Os::Macos => "macOS",
        }
    }

    fn from_key(key: &str) -> Os {
        match key {
            "windows" => Os::Windows,
            "linux" => Os::Linux,
            _ => Os::Macos,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommandSpec {
    /// The system this command is for. A single command for every system
    /// is `Any`, except Windows PowerShell, which only exists on Windows.
    pub os: Os,
    /// A program name found on PATH (`powershell`, `python`), or a path
    /// inside the widget folder. Never run through a shell.
    pub command: String,
    pub args: Vec<String>,
    pub timeout: Duration,
}

/// The command for the system Dwell runs on, if the widget has one.
pub fn for_this_os(runs: &[CommandSpec]) -> Option<&CommandSpec> {
    let here = Os::current();
    runs.iter().find(|run| Some(run.os) == here).or_else(|| runs.iter().find(|run| run.os == Os::Any))
}

/// "Windows", "Windows and Linux", "any system".
pub fn systems(runs: &[CommandSpec]) -> String {
    let labels: Vec<&str> = runs.iter().map(|run| run.os.label()).collect();
    match labels.len() {
        0 => "no system".into(),
        1 => labels[0].into(),
        n => format!("{} and {}", labels[..n - 1].join(", "), labels[n - 1]),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptSpec {
    /// A .rhai file inside the widget folder.
    pub file: String,
    /// For actions: a function of the script to call with the argument;
    /// without one the file runs from the top with `arg` and `action` set.
    pub function: Option<String>,
    pub timeout: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    Command(Vec<CommandSpec>),
    Script(ScriptSpec),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SecretDecl {
    /// Also the environment variable the command receives it in.
    pub name: String,
    pub description: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub name: String,
    pub run: Run,
    /// Run the data source again once the action finished (default true).
    pub refresh: bool,
}

impl Manifest {
    pub fn runs_commands(&self) -> bool {
        matches!(self.source, Source::Command { .. }) || self.actions.iter().any(|action| matches!(action.run, Run::Command(_)))
    }

    pub fn uses_scripts(&self) -> bool {
        matches!(self.source, Source::Script { .. }) || self.actions.iter().any(|action| matches!(action.run, Run::Script(_)))
    }

    /// A URL source or script that sends no secret runs nothing outside the
    /// sandbox and can only reach its declared hosts, so it needs no more
    /// trust than a UI-only widget. A script may put any declared secret in
    /// a request to any declared host.
    pub fn sends_secrets(&self) -> bool {
        matches!(&self.source, Source::Url { request, .. } if !request.secret_uses().is_empty()) || (self.uses_scripts() && !self.secrets.is_empty())
    }

    /// Every script the widget runs: (where in the manifest, spec).
    pub fn scripts(&self) -> Vec<(String, &ScriptSpec)> {
        let mut found = Vec::new();
        if let Source::Script { run, .. } = &self.source {
            found.push(("source".to_string(), run));
        }
        for action in &self.actions {
            if let Run::Script(run) = &action.run {
                found.push((format!("actions.{}", action.name), run));
            }
        }
        found
    }

    /// Every command the widget may run: (where, the per-system commands).
    pub fn commands(&self) -> Vec<(String, &[CommandSpec])> {
        let mut found = Vec::new();
        if let Source::Command { runs, .. } = &self.source {
            found.push(("source".to_string(), runs.as_slice()));
        }
        for action in &self.actions {
            if let Run::Command(runs) = &action.run {
                found.push((format!("actions.{}", action.name), runs.as_slice()));
            }
        }
        found
    }

    /// The data command has no version for this system.
    pub fn unsupported_here(&self) -> bool {
        matches!(&self.source, Source::Command { runs, .. } if for_this_os(runs).is_none())
    }

    /// The user must press ALLOW before anything of it runs or is sent.
    pub fn needs_approval(&self) -> bool {
        self.runs_commands() || self.sends_secrets()
    }

    pub fn url(&self) -> Option<&UrlSpec> {
        match &self.source {
            Source::Url { request, .. } => Some(request),
            _ => None,
        }
    }

    pub fn variant(&self, id: Option<&str>) -> Option<(usize, &Variant)> {
        match id {
            None => self.variants.first().map(|variant| (0, variant)),
            Some(id) => self.variants.iter().enumerate().find(|(_, variant)| variant.id == id),
        }
    }

    pub fn source_file(&self, dir: &Path) -> Option<PathBuf> {
        match &self.source {
            Source::File { path, .. } => Some(resolve_data_path(dir, path)),
            _ => None,
        }
    }
}

/// A file source path: absolute (environment variables expanded) or
/// relative to the widget folder.
pub fn resolve_data_path(dir: &Path, path: &str) -> PathBuf {
    let expanded = expand_env(path);
    let candidate = PathBuf::from(&expanded);
    if candidate.is_absolute() {
        candidate
    } else {
        dir.join(candidate)
    }
}

/// `%NAME%` expansion, for paths in settings and manifests: the same
/// spelling on every system, so one settings file reads the same on all.
/// Off Windows a leading `~/` is the home folder too, as people write it.
pub fn expand_env(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    #[cfg(not(windows))]
    if let (Some(below), Ok(home)) = (text.strip_prefix("~/"), std::env::var("HOME")) {
        out.push_str(home.trim_end_matches('/'));
        out.push('/');
        rest = below;
    }
    while let Some(start) = rest.find('%') {
        let Some(len) = rest[start + 1..].find('%') else {
            break;
        };
        let name = &rest[start + 1..start + 1 + len];
        out.push_str(&rest[..start]);
        match std::env::var(name) {
            Ok(value) if !name.is_empty() => out.push_str(&value),
            _ => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

pub fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (2..=ID_MAX).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !id.ends_with('-')
        && !id.contains("--")
}

/// Environment variables Dwell sets itself or that Windows programs rely on.
const RESERVED_ENV: &[&str] = &[
    "PATH", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "TEMP", "TMP", "USERPROFILE", "APPDATA",
    "LOCALAPPDATA", "HOMEDRIVE", "HOMEPATH", "USERNAME", "PSMODULEPATH",
];

pub fn valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
        && !name.starts_with("DWELL_")
        && !RESERVED_ENV.contains(&name)
}

/// Reads `widget.json` in `dir`. `Err` holds at least one error; `Ok` may
/// come with warnings (unknown keys and the like).
pub fn load(dir: &Path) -> (Option<Manifest>, Vec<Problem>) {
    let path = dir.join(MANIFEST_FILE);
    let text = match std::fs::read(&path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return (
                    None,
                    vec![Problem::error("manifest.encoding", MANIFEST_FILE, "widget.json is not UTF-8 text", "Save it as UTF-8 (in PowerShell 5.1 use Set-Content -Encoding UTF8, or write it with your editor).")],
                )
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (
                None,
                vec![Problem::error(
                    "manifest.missing",
                    MANIFEST_FILE,
                    format!("there is no widget.json in {}", dir.display()),
                    "Create it, or start over with `dwell widget new <id>`, which writes one.",
                )],
            )
        }
        Err(error) => return (None, vec![Problem::error("manifest.read", MANIFEST_FILE, format!("couldn't read widget.json: {error}"), "Check the file's permissions.")]),
    };
    let folder = dir.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
    parse(&text, &folder)
}

/// Parses manifest text; `folder` is the widget folder's name, which must equal the id.
pub fn parse(text: &str, folder: &str) -> (Option<Manifest>, Vec<Problem>) {
    let text = text.trim_start_matches('\u{feff}');
    let root: Value = match serde_json::from_str(text) {
        Ok(root) => root,
        Err(error) => {
            let message = error.to_string();
            let message = message.rfind(" at line ").map_or(message.clone(), |cut| message[..cut].to_string());
            return (
                None,
                vec![Problem::error("manifest.syntax", MANIFEST_FILE, format!("not valid JSON: {message}"), "Fix the JSON syntax (no comments, no trailing commas, keys in double quotes).")
                    .at(error.line(), error.column())],
            );
        }
    };
    let mut reader = Reader { text, problems: Vec::new() };
    let manifest = reader.manifest(&root, folder);
    let failed = reader.problems.iter().any(|problem| problem.severity == Severity::Error);
    (if failed { None } else { manifest }, reader.problems)
}

struct Reader<'a> {
    text: &'a str,
    problems: Vec<Problem>,
}

const TOP_KEYS: &[&str] =
    &["$schema", "apiVersion", "id", "name", "description", "ui", "variants", "source", "map", "secrets", "network", "actions", "sample"];
const SOURCE_KEYS: &[&str] =
    &["script", "url", "method", "query", "headers", "body", "file", "command", "args", "windows", "linux", "macos", "timeoutSeconds", "refreshSeconds"];
const ACTION_KEYS: &[&str] = &["script", "function", "command", "args", "windows", "linux", "macos", "timeoutSeconds", "refresh"];

impl Reader<'_> {
    fn error(&mut self, code: &'static str, path: &[&str], message: impl Into<String>, fix: impl Into<String>) {
        let problem = Problem::error(code, MANIFEST_FILE, message, fix);
        self.push_at(problem, path);
    }

    fn warn(&mut self, code: &'static str, path: &[&str], message: impl Into<String>, fix: impl Into<String>) {
        let problem = Problem::warning(code, MANIFEST_FILE, message, fix);
        self.push_at(problem, path);
    }

    fn push_at(&mut self, problem: Problem, path: &[&str]) {
        let problem = match locate(self.text, path) {
            Some((line, column)) => problem.at(line, column),
            None => problem,
        };
        self.problems.push(problem);
    }

    fn unknown_keys(&mut self, object: &Map<String, Value>, known: &[&str], parent: &[&str]) {
        for key in object.keys() {
            if known.contains(&key.as_str()) {
                continue;
            }
            let mut path = parent.to_vec();
            path.push(key);
            let label = if parent.is_empty() { format!("\"{key}\"") } else { format!("\"{}.{key}\"", parent.join(".")) };
            let fix = match closest(key, known) {
                Some(suggestion) => format!("Did you mean \"{suggestion}\"? Known keys here: {}.", known.join(", ")),
                None => format!("Remove it. Known keys here: {}.", known.join(", ")),
            };
            self.warn("manifest.unknown-key", &path, format!("unknown key {label} is ignored"), fix);
        }
    }

    fn string(&mut self, object: &Map<String, Value>, key: &str, path: &[&str], required: bool) -> Option<String> {
        match object.get(key) {
            Some(Value::String(text)) => Some(text.clone()),
            Some(other) => {
                self.error("manifest.type", path, format!("\"{}\" must be a string, not {}", path.join("."), kind(other)), format!("Write it as \"{key}\": \"...\"."));
                None
            }
            None if required => {
                self.error("manifest.required", &path[..path.len().saturating_sub(1)], format!("\"{}\" is missing", path.join(".")), format!("Add \"{key}\": \"...\"."));
                None
            }
            None => None,
        }
    }

    fn seconds(&mut self, object: &Map<String, Value>, key: &str, path: &[&str], range: std::ops::RangeInclusive<u64>, default: u64) -> u64 {
        match object.get(key) {
            None => default,
            Some(value) => match value.as_f64() {
                Some(number) if number.fract() == 0.0 && range.contains(&(number.max(0.0) as u64)) && number >= 0.0 => number as u64,
                _ => {
                    self.error(
                        "manifest.range",
                        path,
                        format!("\"{}\" is {value}; it must be a whole number of seconds from {} to {}", path.join("."), range.start(), range.end()),
                        format!("Use for example \"{key}\": {default}."),
                    );
                    default
                }
            },
        }
    }

    fn manifest(&mut self, root: &Value, folder: &str) -> Option<Manifest> {
        let Some(object) = root.as_object() else {
            self.error("manifest.type", &[], "widget.json must be a JSON object ({ ... })", "Start from `dwell widget new <id>` to get a valid manifest.");
            return None;
        };
        self.unknown_keys(object, TOP_KEYS, &[]);

        let api_version = match object.get("apiVersion") {
            Some(value) => match value.as_u64() {
                Some(version) if version == 0 => {
                    self.error("manifest.api-version", &["apiVersion"], "\"apiVersion\" is 0", format!("Set \"apiVersion\": {API_VERSION}."));
                    API_VERSION
                }
                Some(version) if version > API_VERSION as u64 => {
                    self.error(
                        "manifest.api-version-newer",
                        &["apiVersion"],
                        format!("\"apiVersion\" is {version}, made for a newer Dwell; this Dwell reads apiVersion {API_VERSION}"),
                        "Update Dwell, or rewrite the widget for apiVersion 1 (see docs/custom-widgets.md).",
                    );
                    return None;
                }
                Some(version) => version as u32,
                None => {
                    self.error("manifest.type", &["apiVersion"], format!("\"apiVersion\" must be a whole number, not {}", kind(value)), format!("Set \"apiVersion\": {API_VERSION}."));
                    API_VERSION
                }
            },
            None => {
                self.error("manifest.required", &[], "\"apiVersion\" is missing", format!("Add \"apiVersion\": {API_VERSION} as the first key."));
                API_VERSION
            }
        };

        let id = self.string(object, "id", &["id"], true).unwrap_or_default();
        if !id.is_empty() && !valid_id(&id) {
            self.error(
                "manifest.id",
                &["id"],
                format!("\"id\" \"{id}\" is not a valid widget id"),
                "Use 2-40 characters: lowercase letters, digits and single dashes, starting with a letter (e.g. \"github-prs\").",
            );
        } else if !id.is_empty() && !folder.is_empty() && id != folder {
            self.error(
                "manifest.id-folder",
                &["id"],
                format!("\"id\" is \"{id}\" but the folder is named \"{folder}\""),
                format!("Rename the folder to \"{id}\" or set \"id\": \"{folder}\"; the folder name and the id must match so two widgets can never share an id."),
            );
        }
        let name = self.string(object, "name", &["name"], true).unwrap_or_default();
        if object.contains_key("name") && name.trim().is_empty() {
            self.error("manifest.name", &["name"], "\"name\" is empty", "Give the widget a short display name, e.g. \"Pull requests\".");
        }
        let description = self.string(object, "description", &["description"], false).unwrap_or_default();
        let ui = self.string(object, "ui", &["ui"], false).unwrap_or_else(|| DEFAULT_UI.to_string());
        if !ui.ends_with(".slint") || !is_inside_relative(&ui) {
            self.error("manifest.ui", &["ui"], format!("\"ui\" is \"{ui}\"; it must be a .slint file inside the widget folder"), "Use a relative path such as \"widget.slint\".");
        }
        let variants = self.variants(object.get("variants"));
        let secrets = self.secrets(object.get("secrets"));
        let source = self.source(object.get("source"), &secrets);
        let map = object.get("map").and_then(|map| {
            let mut problems = Vec::new();
            let parsed = super::extract::parse(map, &mut problems);
            for problem in problems {
                let at: Vec<&str> = problem.at.iter().map(String::as_str).collect();
                self.error("manifest.map", &at, problem.message, problem.fix);
            }
            parsed
        });
        let network = self.network(object.get("network"));
        let source_script = match &source {
            Source::Script { run, .. } => Some(run.file.clone()),
            _ => None,
        };
        let actions = self.actions(object.get("actions"), source_script.as_deref());
        let sample = self.string(object, "sample", &["sample"], false);
        if let Some(sample) = &sample {
            if !sample.ends_with(".json") || !is_inside_relative(sample) {
                self.error("manifest.sample", &["sample"], format!("\"sample\" is \"{sample}\"; it must be a .json file inside the widget folder"), "Use a relative path such as \"sample.json\".");
            }
        }
        let used_by_url: Vec<String> = match &source {
            Source::Url { request, .. } => request.secret_uses().into_iter().map(|used| used.name).collect(),
            _ => Vec::new(),
        };
        // Commands get every secret; a script's use is checked against its text by `check`.
        let receives_all = matches!(source, Source::Command { .. } | Source::Script { .. }) || !actions.is_empty();
        for secret in &secrets {
            if !receives_all && !used_by_url.contains(&secret.name) {
                self.warn(
                    "manifest.unused-secrets",
                    &["secrets"],
                    format!("secret {} is declared but nothing uses it", secret.name),
                    "Use it in the URL source (e.g. \"headers\": { \"Authorization\": \"Bearer {{secret.NAME}}\" }), or remove it from \"secrets\".",
                );
            }
        }
        Some(Manifest { api_version, id, name, description, ui, variants, source, secrets, network, actions, sample, map })
    }

    fn variants(&mut self, value: Option<&Value>) -> Vec<Variant> {
        let Some(value) = value else {
            self.error(
                "manifest.required",
                &[],
                "\"variants\" is missing",
                "Add \"variants\": [ { \"id\": \"default\", \"minCols\": 6, \"minRows\": 4 } ]; minCols/minRows are the smallest tile, in 48 px grid steps, that shows the widget properly.",
            );
            return vec![Variant { id: "default".into(), min_cols: 4, min_rows: 3 }];
        };
        let Some(list) = value.as_array().filter(|list| !list.is_empty()) else {
            self.error("manifest.variants", &["variants"], "\"variants\" must be a non-empty array", "Write \"variants\": [ { \"id\": \"default\", \"minCols\": 6, \"minRows\": 4 } ].");
            return vec![Variant { id: "default".into(), min_cols: 4, min_rows: 3 }];
        };
        let mut variants: Vec<Variant> = Vec::new();
        for (index, entry) in list.iter().enumerate() {
            let label = format!("variants[{index}]");
            let Some(object) = entry.as_object() else {
                self.error("manifest.variants", &["variants"], format!("{label} must be an object"), "Write { \"id\": \"default\", \"minCols\": 6, \"minRows\": 4 }.");
                continue;
            };
            self.unknown_keys(object, &["id", "minCols", "minRows"], &["variants"]);
            let id = match object.get("id").and_then(Value::as_str) {
                Some(id) if valid_id(id) || id == "default" => id.to_string(),
                _ => {
                    self.error("manifest.variants", &["variants"], format!("{label}.id must be a short lowercase name"), "Use e.g. \"id\": \"list\" (lowercase letters, digits, dashes).");
                    continue;
                }
            };
            let mut size = |key: &str| match object.get(key).and_then(Value::as_u64) {
                Some(steps) if (2..=MAX_STEPS as u64).contains(&steps) => steps as u32,
                _ => {
                    self.error(
                        "manifest.variants",
                        &["variants"],
                        format!("{label}.{key} must be a whole number of grid steps from 2 to {MAX_STEPS}"),
                        "A tile n steps wide is n*48-20 design px: 6 steps = 268 px, 8 = 364 px, 13 = 604 px.",
                    );
                    4
                }
            };
            let (min_cols, min_rows) = (size("minCols"), size("minRows"));
            if variants.iter().any(|earlier| earlier.id == id) {
                self.error("manifest.variants", &["variants"], format!("two variants are called \"{id}\""), "Give each variant its own id.");
                continue;
            }
            variants.push(Variant { id, min_cols, min_rows });
        }
        if variants.is_empty() {
            variants.push(Variant { id: "default".into(), min_cols: 4, min_rows: 3 });
        }
        variants
    }

    /// `command` and `args` of one command line.
    fn command_line(&mut self, object: &Map<String, Value>, path: &[&str]) -> Option<(String, Vec<String>)> {
        let mut command_path = path.to_vec();
        command_path.push("command");
        let command = self.string(object, "command", &command_path, true)?;
        if command.trim().is_empty() {
            self.error("manifest.command", &command_path, "\"command\" is empty", "Name a program on PATH, or a file in the widget folder.");
            return None;
        }
        let lower = command.to_ascii_lowercase();
        if lower.ends_with(".bat") || lower.ends_with(".cmd") || lower == "cmd" || lower == "cmd.exe" {
            self.error(
                "manifest.shell",
                &command_path,
                format!("\"command\" is \"{command}\", which runs through cmd.exe; Dwell never runs commands through a shell"),
                "Write the logic as a widget script (\"source\": { \"script\": \"data.rhai\" }), which runs on every system, or run a program directly.",
            );
            return None;
        }
        let mut args_path = path.to_vec();
        args_path.push("args");
        let args = match object.get("args") {
            None => Vec::new(),
            Some(Value::Array(items)) if items.iter().all(Value::is_string) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
            Some(_) => {
                self.error("manifest.args", &args_path, "\"args\" must be an array of strings", "Write each argument as its own string: [\"-File\", \"data.ps1\"]. Nothing is split on spaces and no shell is involved.");
                Vec::new()
            }
        };
        Some((command, args))
    }

    /// One command for every system (`command`, `args`), or one per system
    /// (`windows`, `linux`, `macos`, each with `command` and `args`).
    fn commands(&mut self, object: &Map<String, Value>, path: &[&str], default_timeout: u64) -> Option<Vec<CommandSpec>> {
        let mut timeout_path = path.to_vec();
        timeout_path.push("timeoutSeconds");
        let timeout = Duration::from_secs(self.seconds(object, "timeoutSeconds", &timeout_path, 1..=MAX_TIMEOUT, default_timeout));
        let per_os: Vec<&str> = OS_KEYS.into_iter().filter(|key| object.contains_key(*key)).collect();
        if per_os.is_empty() {
            let (command, args) = self.command_line(object, path)?;
            // Windows PowerShell exists only on Windows.
            let lower = command.to_ascii_lowercase();
            let os = if lower == "powershell" || lower == "powershell.exe" { Os::Windows } else { Os::Any };
            return Some(vec![CommandSpec { os, command, args, timeout }]);
        }
        if object.contains_key("command") || object.contains_key("args") {
            self.error(
                "manifest.command",
                path,
                format!("\"{}\" has both \"command\" and \"{}\"", path.join("."), per_os[0]),
                "Give either one \"command\" (with \"args\") for every system, or a \"windows\" / \"linux\" / \"macos\" object for each system, each with its own \"command\" and \"args\".",
            );
            return None;
        }
        let mut runs = Vec::new();
        for key in per_os {
            let mut os_path = path.to_vec();
            os_path.push(key);
            let Some(entry) = object.get(key).and_then(Value::as_object) else {
                self.error("manifest.command", &os_path, format!("\"{}\" must be an object with \"command\" and \"args\"", os_path.join(".")), format!("Write \"{key}\": {{ \"command\": \"...\", \"args\": [ ... ] }}."));
                continue;
            };
            self.unknown_keys(entry, &["command", "args"], &os_path);
            if let Some((command, args)) = self.command_line(entry, &os_path) {
                runs.push(CommandSpec { os: Os::from_key(key), command, args, timeout });
            }
        }
        (!runs.is_empty()).then_some(runs)
    }

    /// `script` (a .rhai file in the folder) and, for actions, `function`.
    fn script(&mut self, object: &Map<String, Value>, path: &[&str], default_file: Option<&str>, default_timeout: u64) -> Option<ScriptSpec> {
        let mut script_path = path.to_vec();
        script_path.push("script");
        let file = match self.string(object, "script", &script_path, false) {
            Some(file) => file,
            None => match default_file {
                Some(file) => file.to_string(),
                None => {
                    self.error(
                        "manifest.script",
                        path,
                        format!("\"{}\" names a function but no script", path.join(".")),
                        "Add \"script\": \"actions.rhai\", or make the data source a script: an action's function is then looked up in the source's script.",
                    );
                    return None;
                }
            },
        };
        if !file.to_ascii_lowercase().ends_with(".rhai") || !is_inside_relative(&file) {
            self.error("manifest.script", &script_path, format!("\"script\" is \"{file}\"; it must be a .rhai file inside the widget folder"), "Use a relative path such as \"data.rhai\".");
            return None;
        }
        let mut function_path = path.to_vec();
        function_path.push("function");
        let function = self.string(object, "function", &function_path, false);
        if let Some(function) = &function {
            let valid = function.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && function.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                self.error("manifest.script", &function_path, format!("\"function\" is \"{function}\", which isn't a function name"), "Use the name of a `fn` in the script, e.g. \"hide\" for `fn hide(arg) { ... }`.");
                return None;
            }
        }
        let mut timeout_path = path.to_vec();
        timeout_path.push("timeoutSeconds");
        let timeout = self.seconds(object, "timeoutSeconds", &timeout_path, 1..=super::script::MAX_TIMEOUT, default_timeout);
        Some(ScriptSpec { file, function, timeout: Duration::from_secs(timeout) })
    }

    fn source(&mut self, value: Option<&Value>, secrets: &[SecretDecl]) -> Source {
        let Some(value) = value else {
            return Source::None;
        };
        if value.is_null() {
            return Source::None;
        }
        let Some(object) = value.as_object() else {
            self.error(
                "manifest.source",
                &["source"],
                "\"source\" must be an object",
                "Use { \"url\": \"https://...\" }, { \"script\": \"data.rhai\" } or { \"file\": \"data.json\" }, or leave \"source\" out for a widget with no data.",
            );
            return Source::None;
        };
        self.unknown_keys(object, SOURCE_KEYS, &["source"]);
        let command_key = ["command", "windows", "linux", "macos"].into_iter().find(|key| object.contains_key(*key));
        let kinds: Vec<&str> = ["url", "script", "file"].into_iter().filter(|key| object.contains_key(*key)).chain(command_key).collect();
        if kinds.len() > 1 {
            self.error(
                "manifest.source",
                &["source"],
                format!("\"source\" has both \"{}\" and \"{}\"", kinds[0], kinds[1]),
                "Keep one: a URL Dwell fetches, a script Dwell runs, a JSON file to read, or a command.",
            );
            return Source::None;
        }
        if object.contains_key("script") {
            for key in ["args", "method", "query", "headers", "body"] {
                if object.contains_key(key) {
                    self.warn("manifest.unused", &["source", key], format!("\"source.{key}\" doesn't apply to a script"), "Remove it; a script makes its own requests (http_get, http_post).");
                }
            }
            let run = self.script(object, &["source"], None, 20);
            let refresh = self.seconds(object, "refreshSeconds", &["source", "refreshSeconds"], MIN_SCRIPT_REFRESH..=86_400, 300);
            return match run {
                Some(run) => {
                    if run.function.is_some() {
                        self.warn("manifest.unused", &["source", "function"], "\"source.function\" only applies to actions", "Remove it; the data script runs from the top and its last value is the data.");
                    }
                    Source::Script { run: ScriptSpec { function: None, ..run }, refresh: Duration::from_secs(refresh) }
                }
                None => Source::None,
            };
        }
        if object.contains_key("url") {
            for key in ["command", "args"] {
                if object.contains_key(key) {
                    self.warn("manifest.unused", &["source", key], format!("\"source.{key}\" only applies to commands"), "Remove it.");
                }
            }
            let declared: Vec<String> = secrets.iter().map(|secret| secret.name.clone()).collect();
            let refresh = self.seconds(object, "refreshSeconds", &["source", "refreshSeconds"], MIN_URL_REFRESH..=86_400, 300);
            return match super::http::parse_spec(object, &declared) {
                Ok(request) => Source::Url { request, refresh: Duration::from_secs(refresh) },
                Err(errors) => {
                    for (path, message, fix) in errors {
                        self.error("manifest.url", &path, message, fix);
                    }
                    Source::None
                }
            };
        }
        for key in ["method", "query", "headers", "body"] {
            if object.contains_key(key) {
                self.warn("manifest.unused", &["source", key], format!("\"source.{key}\" only applies to a \"url\" source"), "Remove it.");
            }
        }
        match (command_key, object.get("file")) {
            (Some(_), Some(_)) => Source::None,
            (None, Some(_)) => {
                let path = self.string(object, "file", &["source", "file"], true).unwrap_or_default();
                if path.trim().is_empty() || !path.to_ascii_lowercase().ends_with(".json") {
                    self.error("manifest.source", &["source", "file"], format!("\"source.file\" is \"{path}\"; it must name a .json file"), "Use a path relative to the widget folder (\"data.json\") or an absolute one; %VARIABLES% are expanded.");
                }
                for key in ["args", "timeoutSeconds"] {
                    if object.contains_key(key) {
                        self.warn("manifest.unused", &["source", key], format!("\"source.{key}\" only applies to commands"), "Remove it.");
                    }
                }
                let refresh = self.seconds(object, "refreshSeconds", &["source", "refreshSeconds"], MIN_FILE_REFRESH..=86_400, 30);
                Source::File { path, refresh: Duration::from_secs(refresh) }
            }
            (Some(_), None) => {
                let runs = self.commands(object, &["source"], 20);
                let refresh = self.seconds(object, "refreshSeconds", &["source", "refreshSeconds"], MIN_COMMAND_REFRESH..=86_400, 300);
                match runs {
                    Some(runs) => Source::Command { runs, refresh: Duration::from_secs(refresh) },
                    None => Source::None,
                }
            }
            (None, None) => {
                self.error(
                    "manifest.source",
                    &["source"],
                    "\"source\" has none of \"url\", \"script\", \"file\" or \"command\"",
                    "Add \"url\" (an https API Dwell fetches), \"script\" (a .rhai script Dwell runs) or \"file\" (a JSON file), or remove \"source\" for a widget with no data.",
                );
                Source::None
            }
        }
    }

    fn secrets(&mut self, value: Option<&Value>) -> Vec<SecretDecl> {
        let Some(value) = value else {
            return Vec::new();
        };
        let Some(list) = value.as_array() else {
            self.error("manifest.secrets", &["secrets"], "\"secrets\" must be an array", "Write \"secrets\": [ { \"name\": \"GITHUB_TOKEN\", \"description\": \"A token with repo read access\" } ].");
            return Vec::new();
        };
        let mut secrets: Vec<SecretDecl> = Vec::new();
        for (index, entry) in list.iter().enumerate() {
            let Some(object) = entry.as_object() else {
                self.error("manifest.secrets", &["secrets"], format!("secrets[{index}] must be an object with a \"name\""), "Write { \"name\": \"API_TOKEN\", \"description\": \"...\" }. Never put the secret's value in the folder.");
                continue;
            };
            self.unknown_keys(object, &["name", "description", "required"], &["secrets"]);
            if object.contains_key("value") || object.contains_key("default") {
                self.error("manifest.secret-value", &["secrets"], format!("secrets[{index}] contains a value"), if cfg!(windows) {
                    "Delete it: secret values live in Windows Credential Manager, entered on the widget's tile. The folder must stay safe to publish."
                } else {
                    "Delete it: secret values live in the keyring, entered on the widget's tile. The folder must stay safe to publish."
                });
            }
            let name = object.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            if !valid_secret_name(&name) {
                self.error(
                    "manifest.secret-name",
                    &["secrets"],
                    format!("secrets[{index}].name \"{name}\" is not a usable environment variable name"),
                    "Use UPPER_CASE letters, digits and underscores, e.g. \"GITHUB_TOKEN\"; names starting with DWELL_ and Windows' own (PATH, TEMP, ...) are reserved.",
                );
                continue;
            }
            if secrets.iter().any(|earlier| earlier.name == name) {
                self.error("manifest.secret-name", &["secrets"], format!("secret \"{name}\" is declared twice"), "Remove the duplicate.");
                continue;
            }
            let description = object.get("description").and_then(Value::as_str).unwrap_or_default().to_string();
            let required = object.get("required").and_then(Value::as_bool).unwrap_or(true);
            secrets.push(SecretDecl { name, description, required });
        }
        secrets
    }

    fn network(&mut self, value: Option<&Value>) -> Vec<String> {
        let Some(value) = value else {
            return Vec::new();
        };
        match value.as_array() {
            Some(list) if list.iter().all(|item| item.as_str().is_some_and(|host| !host.trim().is_empty() && !host.contains("://") && !host.contains('/'))) => {
                list.iter().filter_map(Value::as_str).map(str::to_string).collect()
            }
            _ => {
                self.error("manifest.network", &["network"], "\"network\" must be an array of host names", "List the hosts the script contacts, e.g. [\"api.github.com\"] (no https://, no paths).");
                Vec::new()
            }
        }
    }

    fn actions(&mut self, value: Option<&Value>, source_script: Option<&str>) -> Vec<Action> {
        let Some(value) = value else {
            return Vec::new();
        };
        let Some(object) = value.as_object() else {
            self.error("manifest.actions", &["actions"], "\"actions\" must be an object of named actions", "Write \"actions\": { \"hide\": { \"function\": \"hide\" } } (a function of the data script).");
            return Vec::new();
        };
        let mut actions = Vec::new();
        for (name, entry) in object {
            if !valid_id(name) {
                self.error("manifest.actions", &["actions", name], format!("action name \"{name}\" is not valid"), "Use lowercase letters, digits and dashes, e.g. \"mark-read\".");
                continue;
            }
            let Some(spec) = entry.as_object() else {
                self.error("manifest.actions", &["actions", name], format!("action \"{name}\" must be an object"), "Write { \"function\": \"hide\" } (a function of the data script) or { \"script\": \"act.rhai\" }.");
                continue;
            };
            self.unknown_keys(spec, ACTION_KEYS, &["actions", name]);
            let refresh = spec.get("refresh").and_then(Value::as_bool).unwrap_or(true);
            let path = ["actions", name.as_str()];
            let scripted = spec.contains_key("script") || spec.contains_key("function");
            let commanded = ["command", "windows", "linux", "macos"].iter().any(|key| spec.contains_key(*key));
            let run = match (scripted, commanded) {
                (true, true) => {
                    self.error("manifest.actions", &path, format!("action \"{name}\" has both a script and a command"), "Keep the script; it runs on every system.");
                    None
                }
                (true, false) => self.script(spec, &path, source_script, 10).map(Run::Script),
                (false, true) => self.commands(spec, &path, 30).map(Run::Command),
                (false, false) => {
                    self.error(
                        "manifest.actions",
                        &path,
                        format!("action \"{name}\" runs nothing"),
                        "Add \"function\": \"name\" (a function of the data script, called with the argument) or \"script\": \"act.rhai\".",
                    );
                    None
                }
            };
            if let Some(run) = run {
                actions.push(Action { name: name.clone(), run, refresh });
            }
        }
        actions
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// A relative path that stays inside the folder (no `..`, no drive, no root).
/// The same answer on every system: a widget written on Linux must not
/// carry a path that Windows reads as a drive.
pub fn is_inside_relative(path: &str) -> bool {
    let candidate = Path::new(path);
    !path.trim().is_empty()
        && candidate.is_relative()
        && !path.starts_with(['/', '\\'])
        && !path.contains(':')
        && candidate.components().all(|part| matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir))
}

/// The known key nearest to a typo, if one is close.
pub(super) fn closest<'a>(key: &str, known: &[&'a str]) -> Option<&'a str> {
    let lower = key.to_ascii_lowercase();
    known
        .iter()
        .map(|candidate| (edit_distance(&lower, &candidate.to_ascii_lowercase()), *candidate))
        .filter(|(distance, candidate)| *distance <= 2.max(candidate.len() / 4))
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let current = row[j + 1];
            row[j + 1] = (previous + usize::from(ca != *cb)).min(row[j] + 1).min(row[j + 1] + 1);
            previous = current;
        }
    }
    row[b.len()]
}

/// Line and column (1-based) of the key at `path`, found by scanning for
/// each `"key"` in turn. Approximate, but right for hand-written manifests.
pub fn locate(text: &str, path: &[&str]) -> Option<(usize, usize)> {
    let mut from = 0;
    let mut found = None;
    for key in path {
        let needle = format!("\"{key}\"");
        let at = text.get(from..)?.find(&needle)? + from;
        found = Some(at);
        from = at + needle.len();
    }
    let at = found?;
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let column = before.rfind('\n').map_or(before.chars().count(), |newline| before[newline + 1..].chars().count()) + 1;
    Some((line, column))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{
  "apiVersion": 1,
  "id": "github-prs",
  "name": "Pull requests",
  "variants": [ { "id": "list", "minCols": 7, "minRows": 6 } ],
  "source": { "command": "powershell", "args": ["-File", "data.ps1"], "timeoutSeconds": 20, "refreshSeconds": 600 },
  "secrets": [ { "name": "GITHUB_TOKEN", "description": "read-only token" } ],
  "network": ["api.github.com"],
  "actions": { "mark-read": { "command": "powershell", "args": ["-File", "act.ps1"], "refresh": false } }
}"#;

    fn errors(problems: &[Problem]) -> Vec<&str> {
        problems.iter().filter(|p| p.severity == Severity::Error).map(|p| p.code).collect()
    }

    #[test]
    fn a_complete_manifest_reads() {
        let (manifest, problems) = parse(GOOD, "github-prs");
        assert!(problems.is_empty(), "{problems:?}");
        let manifest = manifest.unwrap();
        assert_eq!(manifest.ui, "widget.slint");
        assert_eq!(manifest.variants, vec![Variant { id: "list".into(), min_cols: 7, min_rows: 6 }]);
        let Source::Command { runs, refresh } = &manifest.source else { panic!() };
        assert_eq!((runs[0].command.as_str(), runs[0].timeout, *refresh), ("powershell", Duration::from_secs(20), Duration::from_secs(600)));
        // Windows PowerShell exists only on Windows.
        assert_eq!(runs[0].os, Os::Windows);
        assert_eq!(manifest.unsupported_here(), !cfg!(windows));
        assert_eq!(manifest.secrets[0].name, "GITHUB_TOKEN");
        assert!(manifest.secrets[0].required);
        assert_eq!(manifest.actions[0].name, "mark-read");
        assert!(!manifest.actions[0].refresh);
        assert!(manifest.runs_commands());
    }

    #[test]
    fn scripts_and_script_actions_read() {
        let text = r#"{ "apiVersion": 1, "id": "hn", "name": "HN", "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],
            "source": { "script": "data.rhai", "refreshSeconds": 900, "timeoutSeconds": 15 },
            "network": ["hn.algolia.com"],
            "actions": { "hide": { "function": "hide" }, "clear": { "script": "clear.rhai", "refresh": false } } }"#;
        let (manifest, problems) = parse(text, "hn");
        assert!(problems.is_empty(), "{problems:?}");
        let manifest = manifest.unwrap();
        let Source::Script { run, refresh } = &manifest.source else { panic!() };
        assert_eq!((run.file.as_str(), run.timeout, *refresh), ("data.rhai", Duration::from_secs(15), Duration::from_secs(900)));
        // A function alone is looked up in the data script.
        let Run::Script(hide) = &manifest.actions[0].run else { panic!() };
        assert_eq!((hide.file.as_str(), hide.function.as_deref(), hide.timeout), ("data.rhai", Some("hide"), Duration::from_secs(10)));
        assert!(manifest.uses_scripts() && !manifest.runs_commands() && !manifest.needs_approval());
        assert_eq!(manifest.scripts().len(), 3);
        // A secret makes it need approval: the script may send it to its hosts.
        let secret = text.replace("\"network\"", "\"secrets\": [ { \"name\": \"TOKEN\" } ], \"network\"");
        assert!(parse(&secret, "hn").0.unwrap().needs_approval());
        let bad = text.replace("data.rhai", "../data.rhai").replace("\"hide\" }", "\"hide me\" }");
        let codes: Vec<&str> = parse(&bad, "hn").1.iter().map(|problem| problem.code).collect();
        assert!(codes.len() >= 2 && codes.iter().all(|code| *code == "manifest.script"), "{codes:?}");
        let orphan = r#"{ "apiVersion": 1, "id": "hn", "name": "HN", "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ], "actions": { "hide": { "function": "hide" } } }"#;
        assert!(parse(orphan, "hn").1[0].message.contains("names a function but no script"));
    }

    #[test]
    fn commands_can_differ_per_system() {
        let text = r#"{ "apiVersion": 1, "id": "up", "name": "Up", "variants": [ { "id": "default", "minCols": 6, "minRows": 4 } ],
            "source": { "windows": { "command": "powershell", "args": ["-File", "up.ps1"] }, "linux": { "command": "sh", "args": ["up.sh"] }, "timeoutSeconds": 9 } }"#;
        let (manifest, problems) = parse(text, "up");
        assert!(problems.is_empty(), "{problems:?}");
        let manifest = manifest.unwrap();
        let Source::Command { runs, .. } = &manifest.source else { panic!() };
        assert_eq!(runs.iter().map(|run| (run.os, run.command.as_str(), run.timeout.as_secs())).collect::<Vec<_>>(), [(Os::Windows, "powershell", 9), (Os::Linux, "sh", 9)]);
        assert_eq!(systems(runs), "Windows and Linux");
        assert_eq!(for_this_os(runs).map(|run| run.os), Os::current().filter(|os| *os != Os::Macos));
        let mixed = text.replace("\"timeoutSeconds\": 9", "\"command\": \"x\"");
        assert!(parse(&mixed, "up").1.iter().any(|problem| problem.message.contains("both \"command\" and \"windows\"")));
        let macos_only = r#"{ "apiVersion": 1, "id": "up", "name": "Up", "variants": [ { "id": "default", "minCols": 6, "minRows": 4 } ], "source": { "macos": { "command": "osascript" } } }"#;
        assert_eq!(parse(macos_only, "up").0.unwrap().unsupported_here(), !cfg!(target_os = "macos"));
    }

    #[test]
    fn newer_api_versions_are_refused_with_a_clear_message() {
        let (manifest, problems) = parse(&GOOD.replace("\"apiVersion\": 1", "\"apiVersion\": 2"), "github-prs");
        assert!(manifest.is_none());
        assert_eq!(problems[0].code, "manifest.api-version-newer");
        assert!(problems[0].message.contains("newer Dwell"));
        assert_eq!(problems[0].line, Some(2));
    }

    #[test]
    fn typos_are_warned_with_a_suggestion() {
        let (manifest, problems) = parse(&GOOD.replace("\"refreshSeconds\"", "\"refreshSecs\""), "github-prs");
        assert!(manifest.is_some());
        let warning = problems.iter().find(|p| p.code == "manifest.unknown-key").unwrap();
        assert!(warning.fix.contains("refreshSeconds"), "{warning:?}");
        assert_eq!(warning.line, Some(6));
    }

    #[test]
    fn shells_secrets_in_the_folder_and_bad_ids_are_errors() {
        let text = r#"{ "apiVersion": 1, "id": "Bad_Id", "name": "x",
            "variants": [ { "id": "list", "minCols": 1, "minRows": 6 } ],
            "source": { "command": "run.cmd" },
            "secrets": [ { "name": "PATH" }, { "name": "TOKEN", "value": "abc" } ] }"#;
        let (manifest, problems) = parse(text, "bad-id");
        assert!(manifest.is_none());
        let codes = errors(&problems);
        for expected in ["manifest.id", "manifest.variants", "manifest.shell", "manifest.secret-name", "manifest.secret-value"] {
            assert!(codes.contains(&expected), "{expected} missing from {codes:?}");
        }
    }

    #[test]
    fn the_id_must_match_the_folder() {
        let (_, problems) = parse(GOOD, "other-name");
        assert_eq!(errors(&problems), ["manifest.id-folder"]);
    }

    #[test]
    fn widgets_without_data_and_with_a_file_read() {
        let pure = r#"{ "apiVersion": 1, "id": "quote", "name": "Quote", "variants": [ { "id": "default", "minCols": 6, "minRows": 4 } ] }"#;
        let (manifest, problems) = parse(pure, "quote");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(manifest.unwrap().source, Source::None);
        let file = r#"{ "apiVersion": 1, "id": "quote", "name": "Quote", "variants": [ { "id": "default", "minCols": 6, "minRows": 4 } ],
            "source": { "file": "data.json" } }"#;
        let (manifest, problems) = parse(file, "quote");
        assert!(problems.is_empty(), "{problems:?}");
        let manifest = manifest.unwrap();
        assert!(matches!(manifest.source, Source::File { .. }));
        assert!(!manifest.runs_commands());
    }

    #[test]
    fn url_sources_need_approval_only_when_they_send_a_secret() {
        let open = r#"{ "apiVersion": 1, "id": "hn", "name": "HN", "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],
            "source": { "url": "https://hn.algolia.com/api/v1/search", "query": { "tags": "front_page" }, "refreshSeconds": 900 },
            "map": { "stories": { "each": "/hits", "fields": { "title": "/title" } } } }"#;
        let (manifest, problems) = parse(open, "hn");
        assert!(problems.is_empty(), "{problems:?}");
        let manifest = manifest.unwrap();
        assert!(!manifest.runs_commands() && !manifest.sends_secrets() && !manifest.needs_approval());
        assert_eq!(manifest.url().unwrap().host, "hn.algolia.com");
        assert_eq!(manifest.map.as_ref().unwrap().entries[0].0, "stories");

        let secret = r#"{ "apiVersion": 1, "id": "prs", "name": "PRs", "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],
            "source": { "url": "https://api.github.com/graphql", "method": "POST", "headers": { "Authorization": "Bearer {{secret.GITHUB_TOKEN}}" }, "body": { "query": "{ viewer { login } }" } },
            "secrets": [ { "name": "GITHUB_TOKEN" }, { "name": "SPARE" } ] }"#;
        let (manifest, problems) = parse(secret, "prs");
        let manifest = manifest.unwrap();
        assert!(manifest.sends_secrets() && manifest.needs_approval());
        // A declared secret nothing uses is worth a warning.
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].code == "manifest.unused-secrets" && problems[0].message.contains("SPARE"));
    }

    #[test]
    fn url_and_map_mistakes_are_located() {
        let text = "{\n  \"apiVersion\": 1,\n  \"id\": \"ww\",\n  \"name\": \"W\",\n  \"variants\": [ { \"id\": \"list\", \"minCols\": 6, \"minRows\": 4 } ],\n  \"source\": { \"url\": \"http://example.org/x\", \"refreshSeconds\": 5 },\n  \"map\": {\n    \"items\": { \"each\": \"/x\", \"fields\": { \"when\": { \"path\": \"/t\", \"format\": \"relative\" } } }\n  }\n}";
        let (manifest, problems) = parse(text, "ww");
        assert!(manifest.is_none());
        let rendered: Vec<String> = problems.iter().map(Problem::render).collect();
        assert!(rendered.iter().any(|text| text.starts_with("widget.json:6:") && text.contains("only fetches https")), "{rendered:#?}");
        assert!(rendered.iter().any(|text| text.contains("\"source.refreshSeconds\" is 5")), "{rendered:#?}");
        assert!(rendered.iter().any(|text| text.starts_with("widget.json:8:") && text.contains("\"relative\" is not a format")), "{rendered:#?}");
        let (_, problems) = parse(&text.replace("http://", "https://"), "ww");
        assert!(problems.iter().all(|problem| !problem.message.contains("https")), "{problems:?}");
        let both = r#"{ "apiVersion": 1, "id": "ww", "name": "W", "variants": [ { "id": "d", "minCols": 6, "minRows": 4 } ], "source": { "url": "https://a.org", "file": "x.json" } }"#;
        assert!(parse(both, "ww").1.iter().any(|problem| problem.message.contains("both \"url\" and \"file\"")));
    }

    #[test]
    fn syntax_errors_carry_a_position() {
        let (manifest, problems) = parse("{\n  \"id\": \"x\",,\n}", "x");
        assert!(manifest.is_none());
        assert_eq!(problems[0].code, "manifest.syntax");
        assert_eq!(problems[0].line, Some(2));
    }

    #[test]
    fn ids_secret_names_and_paths() {
        assert!(valid_id("github-prs"));
        assert!(!valid_id("g"));
        assert!(!valid_id("Github"));
        assert!(!valid_id("a--b"));
        assert!(!valid_id("custom:x"));
        assert!(valid_secret_name("GITHUB_TOKEN"));
        assert!(!valid_secret_name("DWELL_X"));
        assert!(!valid_secret_name("path"));
        assert!(is_inside_relative("ui/widget.slint"));
        assert!(!is_inside_relative("../x.slint"));
        assert!(!is_inside_relative("C:\\x.slint"));
        assert!(!is_inside_relative("\\x.slint"));
    }

    #[test]
    fn env_expansion_leaves_unknown_names() {
        std::env::set_var("DWELL_TEST_EXPAND", "C:\\data");
        assert_eq!(expand_env("%DWELL_TEST_EXPAND%\\x.json"), "C:\\data\\x.json");
        assert_eq!(expand_env("%NO_SUCH_VAR_HOPEFULLY%\\x"), "%NO_SUCH_VAR_HOPEFULLY%\\x");
        assert_eq!(expand_env("100%"), "100%");
        #[cfg(not(windows))]
        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(expand_env("~/widgets"), format!("{}/widgets", home.trim_end_matches('/')));
            assert_eq!(expand_env("a/~/b"), "a/~/b");
        }
    }
}
