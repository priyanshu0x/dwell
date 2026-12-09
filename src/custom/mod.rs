//! Custom widgets: folders with a manifest, a Slint file and optionally a
//! data source (a URL, a script, a file or a command), loaded at run time
//! without rebuilding Dwell. See
//! docs/custom-widgets.md for the format and the safety model, and
//! skills/dwell-widget/ for the authoring guide.
//!
//! - `manifest`: widget.json
//! - `fingerprint`: what an approval is tied to
//! - `script`: widget scripts (Rhai) in a sandbox, and their host API
//! - `sysinfo`: the machine facts scripts may read
//! - `runner`: running a widget's command (no shell, job object, limits)
//! - `http`: the URL source (Dwell fetches JSON itself, hosts enforced)
//! - `extract`: the manifest's `map`, from a response to the properties
//! - `mapping`: JSON onto the component's properties
//! - `slint_rt`: the runtime Slint compiler and the experimental embedding API
//! - `runtime`: custom tiles on the dashboard
//! - `repo`: installing and updating widgets from git repositories
//! - `cli`: `dwell widget ...`

pub mod cli;
pub mod extract;
pub mod fingerprint;
pub mod http;
pub mod manifest;
pub mod mapping;
pub mod problem;
mod repo;
pub mod runner;
pub mod runtime;
pub mod script;
pub mod slint_rt;
pub mod sysinfo;
mod templates;

use crate::layout::Layout;
use manifest::{CommandSpec, Manifest};
use problem::Problem;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Layouts name a custom widget `custom:<id>`, so a custom id can never
/// collide with a built-in widget, today's or a future one.
pub const PREFIX: &str = "custom:";

pub fn layout_id(id: &str) -> String {
    format!("{PREFIX}{id}")
}

/// `%APPDATA%\Dwell\widgets`, or `customWidgets.folder` from settings
/// (absolute, `%VARIABLES%` expanded, or relative to the data directory).
pub fn widgets_dir(folder: Option<&str>, data_dir: &Path) -> PathBuf {
    match folder.map(str::trim).filter(|folder| !folder.is_empty()) {
        Some(folder) => {
            let path = PathBuf::from(manifest::expand_env(folder));
            if path.is_absolute() {
                path
            } else {
                data_dir.join(path)
            }
        }
        None => data_dir.join("widgets"),
    }
}

/// Where a widget's command may keep files between runs: never in its own
/// folder, because any change there revokes the approval.
pub fn cache_dir(data_dir: &Path, persist: bool, id: &str) -> PathBuf {
    if persist {
        data_dir.join("widget-cache").join(id)
    } else {
        std::env::temp_dir().join("dwell-dev-widget-cache").join(id)
    }
}

/// Credential Manager id of a widget's secret (`Dwell:widget.<id>.<NAME>`).
pub fn secret_id(id: &str, name: &str) -> String {
    format!("widget.{id}.{name}")
}

/// One folder in the widgets directory.
#[derive(Clone, Debug)]
pub struct Installed {
    pub dir: PathBuf,
    pub folder: String,
    pub manifest: Option<Manifest>,
    /// From reading the manifest; errors leave `manifest` empty.
    pub problems: Vec<Problem>,
}

impl Installed {
    pub fn read(dir: &Path) -> Installed {
        let folder = dir.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
        let (manifest, problems) = manifest::load(dir);
        Installed { dir: dir.to_path_buf(), folder, manifest, problems }
    }

    pub fn id(&self) -> &str {
        self.manifest.as_ref().map_or(self.folder.as_str(), |manifest| manifest.id.as_str())
    }

    pub fn fingerprint(&self) -> Result<String, String> {
        let skip = self.manifest.as_ref().and_then(|manifest| manifest.source_file(&self.dir));
        fingerprint::of_folder(&self.dir, skip.as_deref())
    }
}

/// Every widget folder (a folder holding widget.json), sorted by name.
pub fn scan(root: &Path) -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Installed> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter(|entry| entry.path().join(manifest::MANIFEST_FILE).is_file())
        .map(|entry| Installed::read(&entry.path()))
        .collect();
    found.sort_by(|a, b| a.folder.cmp(&b.folder));
    found
}

/// Cheap change detection: names, sizes and times of every file. When it
/// moves, manifests are re-read and fingerprints recomputed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signature(Vec<(PathBuf, u64, Option<SystemTime>)>);

pub fn signature(dir: &Path) -> Signature {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, Option<SystemTime>)>, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() > 2000 || entry.file_name() == ".git" {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            out.push((entry.path(), meta.len(), meta.modified().ok()));
            if meta.is_dir() && depth < 6 {
                walk(&entry.path(), out, depth + 1);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out, 0);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Signature(out)
}

/// Problems with custom tiles in layouts: unknown widgets, unknown variants
/// and tiles below a variant's minimum. Unlike built-in mistakes these
/// don't invalidate settings.json (a widget folder can come and go); they
/// go to the banner and the tile says what is wrong.
pub fn layout_problems(layouts: &[&Layout], installed: &[Installed]) -> Vec<String> {
    let mut problems = Vec::new();
    for layout in layouts {
        for (index, tile) in layout.tiles.iter().enumerate() {
            let Some(id) = tile.widget.strip_prefix(PREFIX) else {
                continue;
            };
            let at = format!("layout \"{}\", tile {} ({})", layout.id, index + 1, tile.widget);
            let Some(found) = installed.iter().find(|widget| widget.folder == id) else {
                let known: Vec<String> = installed.iter().map(|widget| layout_id(&widget.folder)).collect();
                let known = if known.is_empty() { "none are installed".to_string() } else { format!("installed: {}", known.join(", ")) };
                problems.push(format!("{at}: no custom widget \"{id}\" ({known})"));
                continue;
            };
            let Some(manifest) = &found.manifest else {
                continue;
            };
            match manifest.variant(tile.variant_id()) {
                None => {
                    let known: Vec<&str> = manifest.variants.iter().map(|variant| variant.id.as_str()).collect();
                    problems.push(format!("{at}: unknown variant \"{}\"; {} has {}", tile.variant_id().unwrap_or_default(), manifest.name, known.join(", ")));
                }
                Some((_, variant)) if tile.cols < variant.min_cols || tile.rows < variant.min_rows => problems.push(format!(
                    "{at}: {}x{} is smaller than the {}x{} minimum for the {} variant",
                    tile.cols, tile.rows, variant.min_cols, variant.min_rows, variant.id
                )),
                Some(_) => {}
            }
        }
    }
    problems
}

/// Reads a data source's output: UTF-8 JSON, one object. The error says
/// what was wrong with the bytes and how scripts usually get there.
pub fn parse_output(bytes: &[u8]) -> Result<serde_json::Value, (String, String)> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) || (bytes.len() > 3 && bytes[1] == 0 && bytes[3] == 0) {
        return Err((
            "the output is UTF-16, not UTF-8".into(),
            "Print with [Console]::Out.Write($json) after [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); Out-File and > write UTF-16 in PowerShell 5.1.".into(),
        ));
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            return Err((
                format!("the output is not UTF-8 (bad byte at offset {})", error.valid_up_to()),
                "In PowerShell 5.1 start the script with [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); in Python use sys.stdout.reconfigure(encoding='utf-8').".into(),
            ))
        }
    };
    if text.trim().is_empty() {
        return Err(("the command printed nothing".into(), "Print one JSON object to standard output, e.g. [Console]::Out.Write(($data | ConvertTo-Json -Depth 6 -Compress)).".into()));
    }
    serde_json::from_str(text).map_err(|error| {
        let line = text.lines().nth(error.line().saturating_sub(1)).unwrap_or("");
        let message = error.to_string();
        let message = message.rfind(" at line ").map_or(message.clone(), |cut| message[..cut].to_string());
        (
            format!("the output is not valid JSON (line {}, column {}: {message}): {}", error.line(), error.column(), runner::clip(line.trim(), 80)),
            "Print only the JSON to standard output: send progress and errors to standard error ([Console]::Error.WriteLine or Write-Error; never Write-Host or Write-Output for messages), and use ConvertTo-Json -Depth 6 so nested data isn't cut off.".into(),
        )
    })
}

/// The source's JSON through the manifest's `map`, if it has one.
pub fn reshape(manifest: &Manifest, data: serde_json::Value, hour24: bool) -> Result<serde_json::Value, Vec<extract::MapError>> {
    match &manifest.map {
        None => Ok(data),
        Some(map) => {
            let (out, errors) = extract::apply(map, &data, &extract::Context::now(hour24));
            if errors.is_empty() {
                Ok(out)
            } else {
                Err(errors)
            }
        }
    }
}

/// What a command needs besides its spec: secrets already read from the
/// store (resolved on the UI thread; the store isn't thread-safe), the
/// widget's settings slice, its cache folder, and an action's argument.
pub struct RunContext {
    pub secrets: Vec<(String, String)>,
    pub options: String,
    pub cache_dir: PathBuf,
    pub action: Option<(String, String)>,
}

pub fn prepare_job(dir: &Path, manifest: &Manifest, spec: &CommandSpec, context: RunContext) -> Result<runner::Job, String> {
    let program = runner::resolve_program(&spec.command, dir)?;
    let _ = std::fs::create_dir_all(&context.cache_dir);
    let mut env = runner::base_env();
    env.push(("DWELL_API_VERSION".into(), manifest::API_VERSION.to_string()));
    env.push(("DWELL_WIDGET_ID".into(), manifest.id.clone()));
    env.push(("DWELL_WIDGET_DIR".into(), dir.display().to_string()));
    env.push(("DWELL_CACHE_DIR".into(), context.cache_dir.display().to_string()));
    env.push(("DWELL_WIDGET_OPTIONS".into(), context.options));
    if let Some((name, arg)) = context.action {
        env.push(("DWELL_ACTION".into(), name));
        env.push(("DWELL_ACTION_ARG".into(), arg));
    }
    env.extend(context.secrets);
    Ok(runner::Job { program, args: spec.args.clone(), cwd: dir.to_path_buf(), env, timeout: spec.timeout })
}

/// A script run for the dashboard or `check`: the manifest's hosts, its
/// declared secrets with whatever values were found, the widget's options.
pub fn script_job(dir: &Path, manifest: &Manifest, spec: &manifest::ScriptSpec, context: RunContext, hour24: bool) -> script::Job {
    let secrets = manifest
        .secrets
        .iter()
        .map(|secret| (secret.name.clone(), context.secrets.iter().find(|(name, _)| *name == secret.name).map(|(_, value)| value.clone())))
        .collect();
    let options = serde_json::from_str::<serde_json::Value>(&context.options).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default();
    let (function, action) = match context.action {
        Some(action) => (spec.function.clone(), Some(action)),
        None => (None, None),
    };
    script::Job {
        dir: dir.to_path_buf(),
        file: spec.file.clone(),
        function,
        action,
        hosts: manifest.network.clone(),
        secrets,
        options,
        cache_dir: context.cache_dir,
        hour24,
        timeout: spec.timeout,
    }
}

/// Left in a widget's cache folder while one of its scripts runs. Found
/// at the next start, it means the script was running when Dwell stopped
/// (a crash takes the process down in release builds), so the widget
/// waits for RETRY instead of possibly stopping Dwell again.
const RUNNING_MARK: &str = "script-running";

pub fn mark_running(cache_dir: &Path, running: bool) {
    let mark = cache_dir.join(RUNNING_MARK);
    if running {
        let _ = std::fs::create_dir_all(cache_dir);
        let _ = std::fs::write(mark, b"");
    } else {
        let _ = std::fs::remove_file(mark);
    }
}

pub fn was_running(cache_dir: &Path) -> bool {
    cache_dir.join(RUNNING_MARK).is_file()
}

/// An http(s) link a widget may open; anything else (file:, javascript:,
/// shell: URIs, paths) is refused.
pub fn safe_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && url.len() <= 2048
        && url.len() > "https://".len()
        && !url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_problems_say_what_happened() {
        assert!(parse_output(b"{\"a\":1}").is_ok());
        assert!(parse_output(b"\xef\xbb\xbf{\"a\":1}").is_ok());
        assert!(parse_output(b"").unwrap_err().0.contains("printed nothing"));
        assert!(parse_output(b"\xff\xfe{\0}\0").unwrap_err().0.contains("UTF-16"));
        assert!(parse_output(b"{\"a\":\"\xe9\"}").unwrap_err().0.contains("not UTF-8"));
        let (message, fix) = parse_output(b"Loading...\n{\"a\":1}").unwrap_err();
        assert!(message.contains("line 1") && message.contains("Loading..."), "{message}");
        assert!(fix.contains("standard error"));
    }

    #[test]
    fn only_web_links_open() {
        assert!(safe_url("https://github.com/x/y/pull/1"));
        assert!(safe_url("http://example.com"));
        assert!(!safe_url("file:///C:/Windows/system32/calc.exe"));
        assert!(!safe_url("C:\\Windows\\notepad.exe"));
        assert!(!safe_url("javascript:alert(1)"));
        assert!(!safe_url("https://"));
        assert!(!safe_url("https://a b"));
    }

    #[test]
    fn the_widgets_folder_can_be_moved() {
        let (data, elsewhere) = if cfg!(windows) { ("C:\\data", "D:\\sync\\widgets") } else { ("/data", "/sync/widgets") };
        let data = Path::new(data);
        assert_eq!(widgets_dir(None, data), data.join("widgets"));
        assert_eq!(widgets_dir(Some("  "), data), data.join("widgets"));
        assert_eq!(widgets_dir(Some(elsewhere), data), PathBuf::from(elsewhere));
        assert_eq!(widgets_dir(Some("mine"), data), data.join("mine"));
    }

    #[test]
    fn layout_problems_name_the_tile_and_the_fix() {
        use crate::layout::Tile;
        let dir = std::env::temp_dir().join(format!("dwell-lp-{}", std::process::id()));
        let widget = dir.join("stats");
        std::fs::create_dir_all(&widget).unwrap();
        std::fs::write(
            widget.join("widget.json"),
            r#"{ "apiVersion": 1, "id": "stats", "name": "Stats", "variants": [ { "id": "grid", "minCols": 7, "minRows": 5 } ] }"#,
        )
        .unwrap();
        let installed = scan(&dir);
        assert_eq!(installed.len(), 1);
        let tile = |widget: &str, cols, rows| Tile { widget: widget.into(), col: 0, row: 0, cols, rows, options: Default::default() };
        let layout = Layout { id: "mine".into(), name: "Mine".into(), tiles: vec![tile("custom:stats", 6, 5), tile("custom:nope", 4, 4), tile("todos", 7, 6)], fallback: None };
        let problems = layout_problems(&[&layout], &installed);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("6x5 is smaller than the 7x5 minimum"));
        assert!(problems[1].contains("no custom widget \"nope\" (installed: custom:stats)"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
