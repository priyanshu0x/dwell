//! `dwell widget ...`: the toolchain for writing custom widgets, for people
//! and for AI assistants. Every command can answer in JSON (`--json`) so a
//! tool (an MCP server, a script) can wrap it; exit codes are 0 fine,
//! 1 problems found, 2 usage error.
//!
//! The release exe is a GUI program, so it has no console of its own: when
//! standard output is a pipe or file (captured by another program) it is
//! used as is; otherwise the parent's console is attached. `--out <file>`
//! writes the output to a file instead.

use super::manifest::{self, Manifest, Source};
use super::mapping;
use super::problem::{Problem, Severity};
use super::runtime::Shared;
use super::{runner, script, slint_rt, templates, Installed};
use crate::secrets::SecretStore;
use crate::widgets::Wake;
use serde_json::{json, Value as Json};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const USAGE: &str = "\
dwell widget - write and check custom widgets

  dwell widget new <id> [--template url|script|stat|kv|blank] [--name \"Name\"] [--dir <parent>]
      Create a widget folder from a template (in the widgets folder by default).
  dwell widget check <folder|id> [--json] [--no-run | --sample | --data <file.json>] [--save <file.json>]
      Validate everything: manifest, Slint compile (file:line:col), script
      compile (file:line:col), fetches the URL or runs the script (or
      command) once, applies the map, maps the data onto the properties,
      renders every variant off screen. --no-run only compiles the script.
      --save writes what the source returned (before the map) to a file.
  dwell widget preview <folder|id> [--size COLSxROWS] [--variant <id>] [--scale <n>]
                       [--shot <file.png>] [--no-run | --sample | --data <file.json>]
      Show the widget alone at a tile size (reloads when files change), or
      with --shot render it off screen to a PNG and exit.
  dwell widget list [--json]
      Installed widgets, whether they are allowed to run, where they came from.
  dwell widget install <folder | https://repository-url> [--ref <branch|tag|commit>]
                       [--path <folder in the repository>] [--force]
      Copy a widget folder into the widgets folder, or download one from a
      git repository (GitHub and GitLab directly; other hosts with git).
  dwell widget update <id> [--ref <branch|tag|commit>]
      Download a newer version of a widget installed from a repository.
  dwell widget secret set <id> <NAME>     (value read from standard input)
  dwell widget secret delete <id> <NAME>
  dwell widget path
      Print the widgets folder.

  --out <file>  write the output to a file (UTF-8) instead of standard output
  --json        machine-readable output (non-ASCII escaped)
Exit codes: 0 ok, 1 problems found, 2 usage error.
Docs: docs/custom-widgets.md in https://github.com/priyanshu0x/dwell
";

#[derive(Default)]
struct Args {
    command: String,
    positional: Vec<String>,
    json: bool,
    no_run: bool,
    sample: bool,
    preflight: bool,
    force: bool,
    data: Option<PathBuf>,
    save: Option<PathBuf>,
    out: Option<PathBuf>,
    git_ref: Option<String>,
    path: Option<String>,
    template: Option<String>,
    dir: Option<PathBuf>,
    name: Option<String>,
    size: Option<(u32, u32)>,
    variant: Option<String>,
    shot: Option<PathBuf>,
    scale: Option<f32>,
}

impl Args {
    fn parse(args: &[String]) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let mut value = |flag: &str| iter.next().cloned().ok_or_else(|| format!("{flag} needs a value"));
            match arg.as_str() {
                "--json" => parsed.json = true,
                "--no-run" => parsed.no_run = true,
                "--sample" => parsed.sample = true,
                "--preflight" => {
                    parsed.preflight = true;
                    parsed.no_run = true;
                }
                "--force" => parsed.force = true,
                "--data" => parsed.data = Some(PathBuf::from(value("--data")?)),
                "--save" => parsed.save = Some(PathBuf::from(value("--save")?)),
                "--out" => parsed.out = Some(PathBuf::from(value("--out")?)),
                "--ref" => parsed.git_ref = Some(value("--ref")?),
                "--path" => parsed.path = Some(value("--path")?),
                "--template" => parsed.template = Some(value("--template")?),
                "--dir" => parsed.dir = Some(PathBuf::from(value("--dir")?)),
                "--name" => parsed.name = Some(value("--name")?),
                "--variant" => parsed.variant = Some(value("--variant")?),
                "--shot" => parsed.shot = Some(PathBuf::from(value("--shot")?)),
                "--scale" => {
                    let text = value("--scale")?;
                    match text.parse::<f32>() {
                        Ok(scale) if (0.5..=3.0).contains(&scale) => parsed.scale = Some(scale),
                        _ => return Err(format!("--scale takes a number from 0.5 to 3, not \"{text}\"")),
                    }
                }
                "--size" => {
                    let text = value("--size")?;
                    parsed.size = Some(parse_size(&text).ok_or_else(|| format!("--size takes COLSxROWS in grid steps, e.g. 7x5, not \"{text}\""))?);
                }
                flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
                _ if parsed.command.is_empty() => parsed.command = arg.to_lowercase(),
                _ => parsed.positional.push(arg.clone()),
            }
        }
        Ok(parsed)
    }
}

fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (cols, rows) = text.to_lowercase().split_once('x').map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))?;
    let (cols, rows) = (cols.parse::<u32>().ok()?, rows.parse::<u32>().ok()?);
    ((2..=40).contains(&cols) && (2..=30).contains(&rows)).then_some((cols, rows))
}

/// Design pixels of a tile `cols x rows` grid steps.
fn tile_size(cols: u32, rows: u32) -> (f32, f32) {
    (cols as f32 * crate::layout::PITCH - crate::layout::GUTTER, rows as f32 * crate::layout::PITCH - crate::layout::GUTTER)
}

/// Collects output and writes it once at the end, to `--out` or stdout.
struct Output {
    file: Option<PathBuf>,
    text: String,
}

impl Output {
    fn line(&mut self, text: impl AsRef<str>) {
        self.text.push_str(text.as_ref());
        self.text.push('\n');
    }

    fn json(&mut self, value: &Json) {
        let text = serde_json::to_string_pretty(value).unwrap_or_default();
        self.text.push_str(&ascii_json(&text));
        self.text.push('\n');
    }

    fn finish(self) {
        use std::io::Write;
        match &self.file {
            Some(path) => {
                if let Err(error) = std::fs::write(path, self.text.as_bytes()) {
                    let _ = writeln!(std::io::stderr(), "couldn't write {}: {error}", path.display());
                }
            }
            None => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(plain(&self.text).as_bytes());
                let _ = out.flush();
            }
        }
    }
}

/// JSON with every non-ASCII character escaped, so a reader that guesses
/// the wrong code page (Windows PowerShell 5.1 does) still gets it right.
pub(crate) fn ascii_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// Plain punctuation for text output, for the same reason.
fn plain(text: &str) -> String {
    text.replace('…', "...").replace(['·', '—', '–'], "-").replace('×', "x").replace('→', "->").replace(['“', '”'], "\"").replace(['‘', '’'], "'")
}

pub fn main(args: &[String]) -> i32 {
    attach_console();
    let args = match Args::parse(args) {
        Ok(args) => args,
        Err(why) => {
            crate::complain(&format!("dwell widget: {why}\n\n{USAGE}\n"));
            return 2;
        }
    };
    let mut out = Output { file: args.out.clone(), text: String::new() };
    let code = match args.command.as_str() {
        "new" => new(&args, &mut out),
        "check" => check(&args, &mut out),
        "preview" => preview(&args, &mut out),
        "list" => list(&args, &mut out),
        "install" => install(&args, &mut out),
        "update" => update(&args, &mut out),
        "secret" => secret(&args, &mut out),
        "path" => {
            let root = widgets_root();
            if args.json {
                out.json(&json!({ "ok": true, "widgetsDir": root.display().to_string() }));
            } else {
                out.line(root.display().to_string());
            }
            0
        }
        "" | "help" | "-h" | "--help" => {
            out.line(USAGE);
            0
        }
        other => {
            out.line(format!("dwell widget: unknown command \"{other}\"\n\n{USAGE}"));
            2
        }
    };
    out.finish();
    code
}

/// See the module comment: keep a redirected stdout, else use the parent's console.
pub(crate) fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, GetFileType, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_UNKNOWN, OPEN_EXISTING};
        use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
        let usable = |handle: windows_sys::Win32::Foundation::HANDLE| !handle.is_null() && handle != INVALID_HANDLE_VALUE && GetFileType(handle) != FILE_TYPE_UNKNOWN;
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        if usable(stdout) && usable(stderr) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        let name: Vec<u16> = "CONOUT$".encode_utf16().chain(std::iter::once(0)).collect();
        let console = CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if console == INVALID_HANDLE_VALUE {
            return;
        }
        if !usable(stdout) {
            SetStdHandle(STD_OUTPUT_HANDLE, console);
            // The shell has already printed its next prompt: start below it.
            crate::say("\n");
        }
        if !usable(stderr) {
            SetStdHandle(STD_ERROR_HANDLE, console);
        }
    }
}

fn data_dir() -> PathBuf {
    crate::settings::store::data_dir()
}

fn settings() -> Option<crate::settings::Settings> {
    crate::settings::store::read(&data_dir().join(crate::settings::store::SETTINGS_FILE)).ok().flatten()
}

fn widgets_root() -> PathBuf {
    let folder = settings().and_then(|settings| settings.custom_widgets.folder);
    super::widgets_dir(folder.as_deref(), &data_dir())
}

fn approvals() -> BTreeMap<String, String> {
    settings().map(|settings| settings.custom_widgets.approved).unwrap_or_default()
}

/// A folder path, or the id of an installed widget.
fn target(args: &Args) -> Result<PathBuf, String> {
    let Some(given) = args.positional.first() else {
        return Err(format!("dwell widget {} needs a widget folder or id", args.command));
    };
    let path = PathBuf::from(given);
    if path.is_dir() {
        return Ok(std::path::absolute(&path).unwrap_or(path));
    }
    if manifest::valid_id(given) {
        let installed = widgets_root().join(given);
        if installed.is_dir() {
            return Ok(installed);
        }
        return Err(format!("there is no folder \"{given}\" here or in {}", widgets_root().display()));
    }
    Err(format!("\"{given}\" is not a folder"))
}

fn usage_error(out: &mut Output, json: bool, why: &str) -> i32 {
    if json {
        out.json(&json!({ "ok": false, "error": why }));
    } else {
        out.line(format!("dwell widget: {why}\n\n{USAGE}"));
    }
    2
}

// ── new ─────────────────────────────────────────────────────────────

fn new(args: &Args, out: &mut Output) -> i32 {
    let Some(id) = args.positional.first() else {
        return usage_error(out, args.json, "new needs an id, e.g. `dwell widget new github-prs`");
    };
    if !manifest::valid_id(id) {
        return usage_error(out, args.json, &format!("\"{id}\" is not a valid id: use 2-40 lowercase letters, digits and single dashes, starting with a letter"));
    }
    let template_name = args.template.as_deref().unwrap_or("url");
    let Some(template) = templates::find(template_name) else {
        let names: Vec<&str> = templates::TEMPLATES.iter().map(|template| template.name).collect();
        return usage_error(out, args.json, &format!("there is no template \"{template_name}\"; use one of {}", names.join(", ")));
    };
    let parent = args.dir.clone().unwrap_or_else(widgets_root);
    let dir = parent.join(id);
    let name = args.name.clone().unwrap_or_else(|| templates::default_name(id));
    match templates::write(template, &dir, id, &name) {
        Ok(files) => {
            if args.json {
                out.json(&json!({ "ok": true, "dir": dir.display().to_string(), "template": template.name, "files": files }));
            } else {
                out.line(format!("Created {} from the \"{}\" template ({}):", dir.display(), template.name, template.about));
                for file in &files {
                    let about = match file.as_str() {
                        "widget.json" => "manifest: name, sizes, data source, secrets",
                        "widget.slint" => "the UI; imports Dwell's look from \"@dwell\"",
                        "data.rhai" => "the script: its last value (a map) is the data",
                        "sample.json" => "example data, for --sample",
                        _ => "",
                    };
                    out.line(format!("  {file:<13} {about}"));
                }
                out.line("Next:");
                out.line(format!("  dwell widget check \"{}\"", dir.display()));
                out.line(format!("  dwell widget preview \"{}\" --shot \"<somewhere>\\shot.png\"", dir.display()));
            }
            0
        }
        Err(why) => {
            if args.json {
                out.json(&json!({ "ok": false, "error": why }));
            } else {
                out.line(format!("dwell widget new: {why}"));
            }
            1
        }
    }
}

// ── check ───────────────────────────────────────────────────────────

/// Where the data for a check or preview comes from.
#[derive(Clone, Copy, PartialEq)]
enum DataMode {
    /// Run the source (the command, or read the file).
    Run,
    /// Never run a command: the sample, or a file source.
    NoRun,
    Sample,
}

#[derive(Default)]
struct DataInfo {
    from: &'static str,
    ran: bool,
    millis: Option<u128>,
    bytes: usize,
    /// A URL source's HTTP status.
    status: Option<u16>,
    stderr_tail: String,
    secrets: Vec<Json>,
    /// A script's `log(...)` lines, its requests and its step count.
    log: Vec<String>,
    requests: Vec<String>,
    operations: Option<u64>,
}

struct Report {
    dir: PathBuf,
    manifest: Option<Manifest>,
    problems: Vec<Problem>,
    fingerprint: Option<String>,
    compiled: Option<Rc<slint_rt::Compiled>>,
    data: DataInfo,
    /// What the source returned, before the map (for `--save`).
    raw: Option<Json>,
    values: Option<Vec<(String, slint_interpreter::Value)>>,
    set_by_data: Vec<String>,
    rendered: Vec<Json>,
}

impl Report {
    fn errors(&self) -> usize {
        self.problems.iter().filter(|problem| problem.is_error()).count()
    }

    fn warnings(&self) -> usize {
        self.problems.iter().filter(|problem| problem.severity == Severity::Warning).count()
    }
}

fn check(args: &Args, out: &mut Output) -> i32 {
    let dir = match target(args) {
        Ok(dir) => dir,
        Err(why) => return usage_error(out, args.json, &why),
    };
    let mode = if args.sample { DataMode::Sample } else if args.no_run { DataMode::NoRun } else { DataMode::Run };
    let mut report = examine(&dir, mode, args.data.as_deref(), true);
    if let Some(path) = &args.save {
        match &report.raw {
            Some(raw) => {
                if let Err(error) = std::fs::write(path, serde_json::to_string_pretty(raw).unwrap_or_default()) {
                    report.problems.push(Problem::error("save.write", "", format!("couldn't write {}: {error}", path.display()), "Check the path."));
                }
            }
            None => report.problems.push(Problem::warning("save.nothing", "", "--save: the source returned nothing to save", "")),
        }
    }
    if args.json {
        out.json(&report_json(&report));
    } else {
        report_text(&report, out);
    }
    i32::from(report.errors() > 0)
}

fn hour24() -> bool {
    settings().map_or(true, |settings| settings.clock.hour24)
}

/// Everything `check` does; `render` draws each variant off screen.
fn examine(dir: &Path, mode: DataMode, data_file: Option<&Path>, render: bool) -> Report {
    let mut report = Report {
        dir: dir.to_path_buf(),
        manifest: None,
        problems: Vec::new(),
        fingerprint: None,
        compiled: None,
        data: DataInfo::default(),
        raw: None,
        values: None,
        set_by_data: Vec::new(),
        rendered: Vec::new(),
    };
    let installed = Installed::read(dir);
    report.problems.extend(installed.problems.clone());
    let Some(manifest) = installed.manifest.clone() else {
        return report;
    };
    report.manifest = Some(manifest.clone());
    match installed.fingerprint() {
        Ok(fingerprint) => report.fingerprint = Some(fingerprint),
        Err(why) => report.problems.push(Problem::error("folder.fingerprint", "", why, "Keep only the widget's own files in its folder, without links.")),
    }
    check_commands(dir, &manifest, &mut report.problems);
    check_scripts(dir, &manifest, &mut report.problems);
    check_script_encoding(dir, &mut report.problems);
    check_ui_patterns(dir, &mut report.problems);
    if let Some(sample) = &manifest.sample {
        if !dir.join(sample).is_file() {
            report.problems.push(Problem::error("manifest.sample-missing", manifest::MANIFEST_FILE, format!("\"sample\" names {sample}, which doesn't exist"), "Create it with example output of the data source, or remove \"sample\"."));
        }
    }
    let (compiled, problems) = slint_rt::compile(dir, &manifest);
    report.problems.extend(problems);
    let Some(compiled) = compiled else {
        return report;
    };
    if compiled.props.is_empty() && !matches!(manifest.source, Source::None) {
        report.problems.push(Problem::warning(
            "ui.no-inputs",
            &manifest.ui,
            "the component declares no `in` properties, so the data has nowhere to go",
            "Declare one per data key, e.g. `in property <[Item]> items;` and `in property <string> subtitle;`.",
        ));
    }
    for name in &compiled.outputs {
        if name == "subtitle" {
            continue;
        }
        report.problems.push(Problem::warning("ui.out-property", &manifest.ui, format!("`out property {name}` can't be set by data"), format!("If the data should set it, declare it `in property` (or `in-out property`) {name}.")));
    }
    report.compiled = Some(compiled.clone());

    let (json, info) = obtain_data(dir, &manifest, mode, data_file, &mut report.problems);
    report.data = info;
    report.raw = json.clone();
    let json = json.and_then(|json| match super::reshape(&manifest, json, hour24()) {
        Ok(json) => Some(json),
        Err(errors) => {
            let text = std::fs::read_to_string(dir.join(manifest::MANIFEST_FILE)).unwrap_or_default();
            for error in errors {
                let top = error.key.split(['[', '.', ' ']).next().unwrap_or_default().to_string();
                let problem = Problem::error("data.map", manifest::MANIFEST_FILE, format!("map.{}: {}", error.key, error.message), error.fix);
                report.problems.push(match manifest::locate(&text, &["map", &top]) {
                    Some((line, column)) => problem.at(line, column),
                    None => problem,
                });
            }
            None
        }
    });
    if let Some(json) = json {
        let mapped = mapping::map(&json, &compiled.props, dir);
        let label = if manifest.map.is_some() { "widget.json (map)".to_string() } else { data_label(report.data.from, &manifest) };
        for mismatch in &mapped.problems {
            let message = format!("{}: {}", mismatch.path, mismatch.message);
            let code = if mismatch.warning { "data.warning" } else { "data.type" };
            report.problems.push(if mismatch.warning { Problem::warning(code, &label, message, &mismatch.fix) } else { Problem::error(code, &label, message, &mismatch.fix) });
        }
        for (name, value) in &mapped.values {
            if let slint_interpreter::Value::Model(model) = value {
                use slint::Model;
                if model.row_count() > MANY_ROWS {
                    report.problems.push(Problem::warning(
                        "data.many-items",
                        &label,
                        format!("{name} has {} items; no tile shows more than about {MANY_ROWS}", model.row_count()),
                        "Every item becomes elements that exist even when hidden, and the dashboard walks them all on each redraw (12.5 times a second): send only what a large tile shows (\"limit\": 20 in the map, a page size in the URL, take(list, 20) in a script).",
                    ));
                }
            }
        }
        if mapped.errors().next().is_none() {
            report.set_by_data = mapped.values.iter().map(|(name, _)| name.clone()).collect();
            report.values = Some(mapped.values);
        }
    }
    if render {
        render_variants(&mut report, &manifest, &compiled);
    }
    report
}

fn data_label(from: &str, manifest: &Manifest) -> String {
    match (from, &manifest.source) {
        ("command", Source::Command { runs, .. }) => match manifest::for_this_os(runs) {
            Some(run) => format!("output of {}", run.args.iter().find(|arg| arg.contains('.')).cloned().unwrap_or_else(|| run.command.clone())),
            None => "output of the command".into(),
        },
        ("script", Source::Script { run, .. }) => format!("returned by {}", run.file),
        ("url", Source::Url { request, .. }) => format!("response from {}", request.host),
        ("sample", _) => manifest.sample.clone().unwrap_or_else(|| "sample".into()),
        ("file", Source::File { path, .. }) => path.clone(),
        (other, _) => other.to_string(),
    }
}

/// Commands are the non-portable escape hatch: each one gets a warning
/// saying where it runs. The one for this system must resolve, its script
/// must exist, and PowerShell needs the switches that make it work on a
/// stock Windows (execution policy).
fn check_commands(dir: &Path, manifest: &Manifest, problems: &mut Vec<Problem>) {
    let text = std::fs::read_to_string(dir.join(manifest::MANIFEST_FILE)).unwrap_or_default();
    let mut specs: Vec<(String, &manifest::CommandSpec)> = Vec::new();
    for (place, runs) in manifest.commands() {
        let program = runs.first().map(|run| run.command.as_str()).unwrap_or_default();
        let message = if runs.iter().all(|run| run.os == manifest::Os::Any) {
            format!("{place} runs a program ({program}) that works only on PCs where it is installed")
        } else {
            format!("{place} runs a command, which works only on {}", manifest::systems(runs))
        };
        let path: Vec<&str> = place.split('.').collect();
        let problem = Problem::warning(
            "command.portability",
            manifest::MANIFEST_FILE,
            message,
            "Prefer a script (\"script\": \"data.rhai\", or an action's \"function\"): it runs on every system Dwell supports, in a sandbox, and its host API covers web requests, facts about the machine and stored state. Keep a command only for what the host API can't do.",
        );
        problems.push(match manifest::locate(&text, &path) {
            Some((line, column)) => problem.at(line, column),
            None => problem,
        });
        match manifest::for_this_os(runs) {
            Some(run) => specs.push((place, run)),
            None if place == "source" => problems.push(Problem::warning(
                "command.unsupported",
                manifest::MANIFEST_FILE,
                format!("the data command is for {} only, so this system shows \"doesn't support\" on the tile", manifest::systems(runs)),
                "Write the logic as a script, or add a command for this system.",
            )),
            None => {}
        }
    }
    for (place, spec) in specs {
        let program = match runner::resolve_program(&spec.command, dir) {
            Ok(program) => program,
            Err(why) => {
                problems.push(Problem::error(
                    "command.not-found",
                    manifest::MANIFEST_FILE,
                    format!("{place}.command: {why}"),
                    "Use a program every PC has (\"powershell\" on Windows), a program on PATH, or a path inside the widget folder like \"bin/tool.exe\". Better: a script.",
                ));
                continue;
            }
        };
        let file_name = program.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
        let lower: Vec<String> = spec.args.iter().map(|arg| arg.to_lowercase()).collect();
        if file_name == "powershell.exe" || file_name == "pwsh.exe" {
            let script = lower.iter().position(|arg| arg == "-file").and_then(|at| spec.args.get(at + 1));
            match script {
                Some(script) if !dir.join(script).is_file() => problems.push(Problem::error(
                    "script.missing",
                    manifest::MANIFEST_FILE,
                    format!("{place}.args runs -File {script}, which isn't in the widget folder"),
                    "Create the script, or fix the file name in \"args\".",
                )),
                None if !lower.iter().any(|arg| arg == "-command") => problems.push(Problem::warning(
                    "script.none",
                    manifest::MANIFEST_FILE,
                    format!("{place} runs PowerShell without -File or -Command"),
                    "Add \"-File\", \"data.ps1\" to \"args\".",
                )),
                _ => {}
            }
            if file_name == "powershell.exe" && !lower.iter().any(|arg| arg == "-executionpolicy") {
                problems.push(Problem::warning(
                    "script.execution-policy",
                    manifest::MANIFEST_FILE,
                    format!("{place} runs Windows PowerShell without -ExecutionPolicy; on a stock Windows 11 the default policy refuses to run .ps1 files"),
                    "Put \"-ExecutionPolicy\", \"Bypass\" before \"-File\" in \"args\".",
                ));
            }
            if !lower.iter().any(|arg| arg == "-noprofile") {
                problems.push(Problem::warning(
                    "script.profile",
                    manifest::MANIFEST_FILE,
                    format!("{place} runs PowerShell without -NoProfile; the user's profile slows every run and can print to stdout"),
                    "Put \"-NoProfile\" first in \"args\".",
                ));
            }
        } else if let Some(script) = spec.args.iter().find(|arg| [".py", ".js", ".mjs", ".ps1"].iter().any(|ext| arg.to_lowercase().ends_with(ext))) {
            if !dir.join(script).is_file() {
                problems.push(Problem::error("script.missing", manifest::MANIFEST_FILE, format!("{place}.args names {script}, which isn't in the widget folder"), "Create the script, or fix the name."));
            }
        }
    }
}

/// Every script compiles (syntax and undeclared variables, with file:line:
/// column), every action's function exists, and the manifest matches what
/// the scripts use (secrets, hosts).
fn check_scripts(dir: &Path, manifest: &Manifest, problems: &mut Vec<Problem>) {
    let text = std::fs::read_to_string(dir.join(manifest::MANIFEST_FILE)).unwrap_or_default();
    let mut reported: Vec<String> = Vec::new();
    let mut sources = String::new();
    for (place, spec) in manifest.scripts() {
        let top_level_action = place != "source" && spec.function.is_none();
        match script::compile_only(dir, &spec.file, top_level_action) {
            Err(failure) => {
                if !reported.contains(&spec.file) {
                    reported.push(spec.file.clone());
                    problems.push(failure.to_problem());
                }
            }
            Ok(ast) => {
                sources.push_str(&std::fs::read_to_string(dir.join(&spec.file)).unwrap_or_default());
                let Some(function) = &spec.function else {
                    continue;
                };
                let defined = script::functions(&ast);
                if !defined.iter().any(|(name, params)| name == function && *params == 1) {
                    let others: Vec<String> = defined.iter().map(|(name, params)| format!("{name}({params} parameter{})", if *params == 1 { "" } else { "s" })).collect();
                    let has = if others.is_empty() { "defines no functions".to_string() } else { format!("defines {}", others.join(", ")) };
                    let path: Vec<&str> = place.split('.').chain(std::iter::once("function")).collect();
                    let problem = Problem::error(
                        "script.function",
                        manifest::MANIFEST_FILE,
                        format!("{place} calls {function}(arg), which {} doesn't define ({has})", spec.file),
                        format!("Add `fn {function}(arg) {{ ... }}` to {}: it is called with the text the UI passes to Dwell.run().", spec.file),
                    );
                    problems.push(match manifest::locate(&text, &path) {
                        Some((line, column)) => problem.at(line, column),
                        None => problem,
                    });
                }
            }
        }
    }
    if sources.is_empty() {
        return;
    }
    // A command receives every secret, so only script-only widgets can tell.
    for secret in manifest.secrets.iter().filter(|_| !manifest.runs_commands()) {
        if !sources.contains(&format!("secret.{}", secret.name)) {
            problems.push(Problem::warning(
                "manifest.unused-secrets",
                manifest::MANIFEST_FILE,
                format!("secret {} is declared but no script uses it", secret.name),
                format!("Use it in a request, e.g. http_get(url, #{{ headers: #{{ Authorization: \"Bearer {{{{secret.{}}}}}\" }} }}), or remove it from \"secrets\".", secret.name),
            ));
        }
    }
    if sources.contains("http_") && manifest.network.is_empty() {
        problems.push(Problem::warning(
            "script.no-network",
            manifest::MANIFEST_FILE,
            "the script makes web requests but \"network\" lists no hosts, so every request will be refused",
            "List each host it contacts: \"network\": [\"api.example.org\"] (host names only; https only).",
        ));
    }
}

/// Windows PowerShell 5.1 reads a .ps1 without a BOM in the ANSI code page,
/// so "·" or "é" in a string comes out garbled.
fn check_script_encoding(dir: &Path, problems: &mut Vec<Problem>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ps1")) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if !bytes.starts_with(&[0xef, 0xbb, 0xbf]) && !bytes.is_ascii() {
            let name = entry.file_name().to_string_lossy().to_string();
            problems.push(Problem::warning(
                "script.encoding",
                &name,
                format!("{name} has non-ASCII characters but no UTF-8 byte order mark; Windows PowerShell 5.1 will garble them"),
                "Save it as \"UTF-8 with BOM\", or keep the script ASCII-only.",
            ));
        }
    }
}

/// More list items than any tile shows.
const MANY_ROWS: usize = 40;

/// Mistakes the compiler accepts but the dashboard pays for. An element
/// whose `x` (or `y`) is computed from its own `width` (`height`) while
/// that size isn't set, e.g. right-aligned text written as
/// `x: parent.width - self.width;`, made the dashboard re-lay it out
/// continuously (24% of a core for one such Text).
fn check_ui_patterns(dir: &Path, problems: &mut Vec<Problem>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("slint")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().to_string();
        for (line, column, axis) in self_sized_positions(&text) {
            let (size, side) = if axis == 'x' { ("width", "horizontal-alignment: right") } else { ("height", "vertical-alignment: bottom") };
            problems.push(
                Problem::warning(
                    "ui.self-sized-position",
                    &name,
                    format!("`{axis}` is computed from the element's own {size}, which isn't set; the dashboard then lays it out again and again (it cost a quarter of a CPU core)"),
                    format!("Give the element a fixed `{size}` (e.g. {size}: 100px;) and, for text, `{side};`."),
                )
                .at(line, column),
            );
        }
    }
}

/// (line, column, axis) of `x:`/`y:` bindings that read `self.width` /
/// `self.height` in an element body that doesn't bind that size.
fn self_sized_positions(text: &str) -> Vec<(usize, usize, char)> {
    // Comments and strings out, positions kept.
    let mut clean: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < clean.len() {
        if clean[index] == '/' && clean.get(index + 1) == Some(&'/') {
            while index < clean.len() && clean[index] != '\n' {
                clean[index] = ' ';
                index += 1;
            }
        } else if clean[index] == '"' {
            index += 1;
            while index < clean.len() && clean[index] != '"' && clean[index] != '\n' {
                if clean[index] == '\\' {
                    clean[index] = ' ';
                    index += 1;
                }
                if index < clean.len() {
                    clean[index] = ' ';
                }
                index += 1;
            }
            index += 1;
        } else {
            index += 1;
        }
    }
    let clean: String = clean.into_iter().collect();
    // Each block's own statements (depth one inside it).
    let mut found = Vec::new();
    let mut stack: Vec<(usize, Vec<(String, usize)>)> = Vec::new();
    let mut statement_start = 0;
    for (at, c) in clean.char_indices() {
        match c {
            '{' => {
                stack.push((at, Vec::new()));
                statement_start = at + 1;
            }
            ';' => {
                if let Some((_, statements)) = stack.last_mut() {
                    statements.push((clean[statement_start..at].trim().to_string(), statement_start + clean[statement_start..at].len() - clean[statement_start..at].trim_start().len()));
                }
                statement_start = at + 1;
            }
            '}' => {
                if let Some((_, statements)) = stack.pop() {
                    let binds = |name: &str| statements.iter().any(|(statement, _)| statement.split_once(':').is_some_and(|(key, _)| key.trim() == name));
                    for (statement, offset) in &statements {
                        let Some((key, value)) = statement.split_once(':') else {
                            continue;
                        };
                        for (axis, size) in [('x', "width"), ('y', "height")] {
                            if key.trim() == axis.to_string() && value.replace(' ', "").contains(&format!("self.{size}")) && !binds(size) {
                                // `clean` has the same lines and characters per line as `text`.
                                let before = &clean[..*offset];
                                let line = before.matches('\n').count() + 1;
                                let column = before.rfind('\n').map_or(before.chars().count(), |newline| before[newline + 1..].chars().count()) + 1;
                                found.push((line, column, axis));
                            }
                        }
                    }
                }
                statement_start = at + 1;
            }
            _ => {}
        }
    }
    found
}

fn obtain_data(dir: &Path, manifest: &Manifest, mode: DataMode, data_file: Option<&Path>, problems: &mut Vec<Problem>) -> (Option<Json>, DataInfo) {
    let mut info = DataInfo { from: "none", ..DataInfo::default() };
    let read = |path: &Path, label: &str, problems: &mut Vec<Problem>, info: &mut DataInfo| -> Option<Json> {
        match std::fs::read(path) {
            Ok(bytes) => {
                info.bytes = bytes.len();
                match super::parse_output(&bytes) {
                    Ok(json) => Some(json),
                    Err((message, fix)) => {
                        problems.push(Problem::error("data.output", label, message, fix));
                        None
                    }
                }
            }
            Err(error) => {
                problems.push(Problem::error("data.read", label, format!("couldn't read {}: {error}", path.display()), "Check the path."));
                None
            }
        }
    };
    if let Some(file) = data_file {
        info.from = "data";
        let json = read(file, &file.display().to_string(), problems, &mut info);
        return (json, info);
    }
    let sample = manifest.sample.as_ref().map(|sample| dir.join(sample)).filter(|path| path.is_file());
    let file_source = manifest.source_file(dir);
    match (mode, &manifest.source) {
        (DataMode::Sample, _) | (DataMode::NoRun, Source::Command { .. } | Source::Url { .. } | Source::Script { .. }) => {
            if let Some(sample) = sample {
                info.from = "sample";
                let label = manifest.sample.clone().unwrap_or_default();
                let json = read(&sample, &label, problems, &mut info);
                return (json, info);
            }
            if mode == DataMode::Sample && file_source.is_none() {
                problems.push(Problem::warning("data.no-sample", manifest::MANIFEST_FILE, "--sample was given but the widget has no \"sample\" file", "Add \"sample\": \"sample.json\" with example output."));
                return (None, info);
            }
            if file_source.is_none() {
                return (None, info);
            }
        }
        _ => {}
    }
    match &manifest.source {
        Source::None => (None, info),
        Source::File { path, .. } => {
            info.from = "file";
            let full = file_source.unwrap_or_else(|| dir.join(path));
            let json = read(&full, path, problems, &mut info);
            (json, info)
        }
        Source::Url { request, .. } => {
            info.from = "url";
            let Some(secrets) = gather_secrets(manifest, &mut info, problems, "nothing was fetched") else {
                return (None, info);
            };
            let options = settings().and_then(|settings| settings.widgets.get(&super::layout_id(&manifest.id)).and_then(Json::as_object).cloned()).unwrap_or_default();
            let label = data_label("url", manifest);
            let prepared = match super::http::prepare(request, &manifest.network, &super::http::Values { widget: &manifest.id, options: &options, secrets: &secrets }) {
                Ok(prepared) => prepared,
                Err((message, fix)) => {
                    problems.push(Problem::error("url.request", manifest::MANIFEST_FILE, message, fix));
                    return (None, info);
                }
            };
            info.ran = true;
            match super::http::fetch(&prepared) {
                Ok(fetched) => {
                    info.millis = Some(fetched.elapsed.as_millis());
                    info.bytes = fetched.bytes.len();
                    info.status = Some(fetched.status);
                    match super::http::parse_response(&fetched, &prepared) {
                        Ok(json) => (Some(json), info),
                        Err((message, fix)) => {
                            let code = if (200..300).contains(&fetched.status) { "url.not-json" } else { "url.status" };
                            problems.push(Problem::error(code, label, message, fix));
                            (None, info)
                        }
                    }
                }
                Err((message, fix)) => {
                    problems.push(Problem::error("url.fetch", label, message, fix));
                    (None, info)
                }
            }
        }
        Source::Script { run, .. } => {
            info.from = "script";
            // A script that doesn't compile was reported already.
            if problems.iter().any(|problem| problem.is_error() && matches!(problem.code, "script.compile" | "script.read")) {
                return (None, info);
            }
            let Some(secrets) = gather_secrets(manifest, &mut info, problems, "the script was not run") else {
                return (None, info);
            };
            let context = super::RunContext {
                secrets,
                options: settings().and_then(|settings| settings.widgets.get(&super::layout_id(&manifest.id)).cloned()).unwrap_or(json!({})).to_string(),
                cache_dir: super::cache_dir(&data_dir(), true, &manifest.id),
                action: None,
            };
            let outcome = script::run(super::script_job(dir, manifest, run, context, hour24()));
            info.ran = true;
            info.millis = Some(outcome.elapsed.as_millis());
            info.log = outcome.log;
            info.requests = outcome.requests;
            info.operations = Some(outcome.operations);
            match outcome.result {
                Ok(json) => {
                    info.bytes = json.to_string().len();
                    (Some(json), info)
                }
                Err(failure) => {
                    problems.push(failure.to_problem());
                    (None, info)
                }
            }
        }
        Source::Command { runs, .. } => {
            info.from = "command";
            let Some(run) = manifest::for_this_os(runs) else {
                return (None, info);
            };
            let Some(secrets) = gather_secrets(manifest, &mut info, problems, "the command was not run") else {
                return (None, info);
            };
            let context = super::RunContext {
                secrets,
                options: settings().and_then(|settings| settings.widgets.get(&super::layout_id(&manifest.id)).cloned()).unwrap_or(json!({})).to_string(),
                cache_dir: super::cache_dir(&data_dir(), true, &manifest.id),
                action: None,
            };
            let job = match super::prepare_job(dir, manifest, run, context) {
                Ok(job) => job,
                Err(why) => {
                    problems.push(Problem::error("command.not-found", manifest::MANIFEST_FILE, why, "Fix \"source.command\"."));
                    return (None, info);
                }
            };
            let outcome = runner::run(&job);
            info.ran = true;
            info.millis = Some(outcome.elapsed.as_millis());
            info.stderr_tail = outcome.stderr_tail.clone();
            match outcome.result {
                Ok(stdout) => {
                    info.bytes = stdout.len();
                    match super::parse_output(&stdout) {
                        Ok(json) => (Some(json), info),
                        Err((message, fix)) => {
                            problems.push(Problem::error("data.output", data_label("command", manifest), message, fix));
                            (None, info)
                        }
                    }
                }
                Err(failure) => {
                    let line = runner::command_line(&job.program, &job.args);
                    let fix = match failure {
                        runner::Failure::Timeout(_) => "Make the script faster (fewer requests, smaller pages) or raise \"timeoutSeconds\" (at most 120).".to_string(),
                        runner::Failure::TooLarge => "Print only what the widget shows; the output limit is 1 MB.".to_string(),
                        _ => format!("Run it by hand in the widget folder to see the whole error: {line}"),
                    };
                    problems.push(Problem::error("data.command", data_label("command", manifest), failure.describe(&outcome.stderr_tail), fix));
                    (None, info)
                }
            }
        }
    }
}

/// Secrets from Credential Manager or, for a terminal check, the
/// environment. `None` (with a problem) when a required one is missing.
fn gather_secrets(manifest: &Manifest, info: &mut DataInfo, problems: &mut Vec<Problem>, consequence: &str) -> Option<Vec<(String, String)>> {
    let store = crate::secrets::CredentialStore::dwell();
    let mut secrets = Vec::new();
    let mut missing = Vec::new();
    for secret in &manifest.secrets {
        let stored = matches!(store.get(&super::secret_id(&manifest.id, &secret.name)), Ok(Some(value)) if !value.is_empty());
        let value = if stored { store.get(&super::secret_id(&manifest.id, &secret.name)).ok().flatten() } else { std::env::var(&secret.name).ok().filter(|value| !value.is_empty()) };
        info.secrets.push(json!({ "name": secret.name, "stored": stored, "fromEnvironment": !stored && value.is_some() }));
        match value {
            Some(value) => secrets.push((secret.name.clone(), value)),
            None if secret.required => missing.push(secret.name.clone()),
            None => {}
        }
    }
    if missing.is_empty() {
        return Some(secrets);
    }
    problems.push(Problem::error(
        "secret.missing",
        manifest::MANIFEST_FILE,
        format!("secret {} isn't set, so {consequence}", missing.join(", ")),
        format!(
            "In Dwell the user enters it on the tile after allowing the widget. To test from a terminal, set it for this run only ($env:{} = '...'), or check the UI with --sample or --data <file>.",
            missing[0]
        ),
    ));
    None
}

fn render_variants(report: &mut Report, manifest: &Manifest, compiled: &Rc<slint_rt::Compiled>) {
    let headless = match slint_rt::Headless::install() {
        Ok(headless) => headless,
        Err(why) => {
            report.problems.push(Problem::warning("render.unavailable", "", why, ""));
            return;
        }
    };
    for variant in &manifest.variants {
        let (width, height) = tile_size(variant.min_cols, variant.min_rows);
        let preview = match crate::WidgetPreview::new() {
            Ok(preview) => preview,
            Err(error) => {
                report.problems.push(Problem::warning("render.unavailable", "", format!("couldn't render: {error}"), ""));
                return;
            }
        };
        let shared = Shared::new(Wake::new(|| {}));
        shared.set_compiled(Some(compiled.clone()));
        shared.set_values(report.values.clone().unwrap_or_default());
        preview.set_tile_width(width);
        preview.set_tile_height(height);
        preview.set_factory(shared.factory(variant.id.clone()));
        preview.global::<crate::CustomView>().set_tiles(ModelRc::new(VecModel::from(vec![live_state(&manifest.name, "")])));
        let _ = preview.show();
        headless.settle(width + 48.0, height + 48.0, 1.0);
        let built = !shared.live_is_empty();
        let refused = shared.refused();
        for why in &refused {
            report.problems.push(Problem::error("render.property", &manifest.ui, why.clone(), "Report this: the data passed the type check but the component refused it."));
        }
        if !built {
            report.problems.push(Problem::error("render.failed", &manifest.ui, format!("the component couldn't be created for variant \"{}\"", variant.id), "Run `dwell widget preview` to see it; check the component's root element."));
        }
        report.rendered.push(json!({ "variant": variant.id, "cols": variant.min_cols, "rows": variant.min_rows, "width": width, "height": height, "ok": built && refused.is_empty() }));
        let _ = preview.hide();
    }
}

fn live_state(name: &str, subtitle: &str) -> crate::CustomTileState {
    crate::CustomTileState { name: name.into(), subtitle: subtitle.into(), state: 0, dot: 0, ..Default::default() }
}

fn runs_json(dir: &Path, manifest: &Manifest) -> Json {
    let command = |runs: &[manifest::CommandSpec]| {
        let here = manifest::for_this_os(runs);
        let spec = here.or(runs.first());
        let resolved = here.map(|spec| runner::resolve_program(&spec.command, dir));
        json!({
            "type": "command",
            "command": spec.map(|spec| spec.command.clone()),
            "args": spec.map(|spec| spec.args.clone()),
            "systems": manifest::systems(runs),
            "supportedHere": here.is_some(),
            "resolved": resolved.as_ref().and_then(|resolved| resolved.as_ref().ok()).map(|path| path.display().to_string()),
            "commandLine": resolved.as_ref().and_then(|resolved| resolved.as_ref().ok()).zip(here).map(|(path, spec)| runner::command_line(path, &spec.args)),
            "timeoutSeconds": spec.map(|spec| spec.timeout.as_secs()),
        })
    };
    let script = |spec: &manifest::ScriptSpec| {
        json!({
            "type": "script",
            "script": spec.file,
            "function": spec.function,
            "hosts": manifest.network,
            "sendsSecrets": if manifest.runs_commands() { Vec::new() } else { manifest.secrets.iter().map(|secret| json!({ "name": secret.name, "to": manifest.network })).collect::<Vec<_>>() },
            "timeoutSeconds": spec.timeout.as_secs(),
        })
    };
    let source = match &manifest.source {
        Source::None => json!({ "type": "none" }),
        Source::File { path, refresh } => json!({ "type": "file", "path": path, "refreshSeconds": refresh.as_secs() }),
        Source::Script { run, refresh } => {
            let mut value = script(run);
            value["refreshSeconds"] = json!(refresh.as_secs());
            value
        }
        Source::Command { runs, refresh } => {
            let mut value = command(runs);
            value["refreshSeconds"] = json!(refresh.as_secs());
            value
        }
        Source::Url { request, refresh } => json!({
            "type": "url",
            "method": request.method.as_str(),
            "url": request.display_url(),
            "host": request.host,
            "allowedHosts": request.allowed_hosts(&manifest.network),
            "sendsSecrets": request.secret_uses().iter().map(|used| json!({ "name": used.name, "in": used.place, "to": request.host })).collect::<Vec<_>>(),
            "timeoutSeconds": request.timeout.as_secs(),
            "refreshSeconds": refresh.as_secs(),
        }),
    };
    let actions: Vec<Json> = manifest
        .actions
        .iter()
        .map(|action| {
            let run = match &action.run {
                manifest::Run::Command(runs) => command(runs),
                manifest::Run::Script(spec) => script(spec),
            };
            json!({ "name": action.name, "run": run, "refresh": action.refresh })
        })
        .collect();
    json!({ "source": source, "actions": actions })
}

fn report_json(report: &Report) -> Json {
    let manifest = report.manifest_json();
    let approved = match (&report.manifest, &report.fingerprint) {
        (Some(manifest), Some(fingerprint)) if manifest.needs_approval() => Json::Bool(approvals().get(&manifest.id) == Some(fingerprint)),
        (Some(_), Some(_)) => Json::Null,
        _ => Json::Null,
    };
    json!({
        "ok": report.errors() == 0,
        "errors": report.errors(),
        "warnings": report.warnings(),
        "dir": report.dir.display().to_string(),
        "widget": manifest,
        "fingerprint": report.fingerprint,
        "approved": approved,
        "needsApproval": report.manifest.as_ref().map(Manifest::needs_approval),
        "properties": report.compiled.as_ref().map(|compiled| compiled.props.iter().map(|prop| json!({
            "name": prop.name,
            "type": prop.ty.describe(),
            "example": prop.ty.example(),
            "setByData": report.set_by_data.contains(&prop.name),
        })).collect::<Vec<_>>()),
        "callbacks": report.compiled.as_ref().map(|compiled| compiled.callbacks.clone()),
        "data": {
            "from": report.data.from,
            "ran": report.data.ran,
            "durationMs": report.data.millis,
            "bytes": report.data.bytes,
            "httpStatus": report.data.status,
            "stderrTail": report.data.stderr_tail,
            "secrets": report.data.secrets,
            "log": report.data.log,
            "requests": report.data.requests,
            "operations": report.data.operations,
        },
        "rendered": report.rendered,
        "problems": report.problems.iter().map(Problem::to_json).collect::<Vec<_>>(),
    })
}

impl Report {
    fn manifest_json(&self) -> Json {
        match &self.manifest_or_read() {
            Some(manifest) => {
                let mut value = json!({
                    "id": manifest.id,
                    "layoutId": super::layout_id(&manifest.id),
                    "name": manifest.name,
                    "apiVersion": manifest.api_version,
                    "ui": manifest.ui,
                    "variants": manifest.variants.iter().map(|variant| json!({ "id": variant.id, "minCols": variant.min_cols, "minRows": variant.min_rows })).collect::<Vec<_>>(),
                    "secrets": manifest.secrets.iter().map(|secret| json!({ "name": secret.name, "required": secret.required })).collect::<Vec<_>>(),
                    "network": manifest.network,
                    "map": manifest.map.as_ref().map(|map| map.entries.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>()),
                });
                if let (Some(object), Json::Object(runs)) = (value.as_object_mut(), runs_json(&self.dir, manifest)) {
                    object.extend(runs);
                }
                value
            }
            None => Json::Null,
        }
    }

    fn manifest_or_read(&self) -> Option<Manifest> {
        self.manifest.clone().or_else(|| manifest::load(&self.dir).0)
    }
}

fn report_text(report: &Report, out: &mut Output) {
    out.line(format!("Checking {}", report.dir.display()));
    let manifest = report.manifest_or_read();
    if let Some(manifest) = &manifest {
        out.line(format!("  widget     {} \"{}\" (apiVersion {}; in layouts: \"{}\")", manifest.id, manifest.name, manifest.api_version, super::layout_id(&manifest.id)));
        let sizes: Vec<String> = manifest.variants.iter().map(|variant| format!("{} {}x{}", variant.id, variant.min_cols, variant.min_rows)).collect();
        out.line(format!("  variants   {} (minimum tile, in grid steps)", sizes.join(", ")));
        match &manifest.source {
            Source::None => out.line("  data       none (UI only)"),
            Source::File { path, refresh } => out.line(format!("  data       file {path}, re-read every {} s", refresh.as_secs())),
            Source::Script { run, refresh } => {
                out.line(format!("  script     {} in Dwell's sandbox (no files, no programs)", run.file));
                out.line(format!("             every {} s while the dashboard is open, stopped after {} s", refresh.as_secs(), run.timeout.as_secs()));
                out.line(if manifest.network.is_empty() {
                    "             may contact no host (\"network\" is empty)".to_string()
                } else {
                    format!("             may contact only {} (enforced, https only)", manifest.network.join(", "))
                });
                if !manifest.runs_commands() {
                    for secret in &manifest.secrets {
                        out.line(format!("  sends      {} only to {}, in requests the script makes", secret.name, manifest.network.join(", ")));
                    }
                }
            }
            Source::Command { runs, refresh } => match manifest::for_this_os(runs) {
                Some(run) => {
                    let line = runner::resolve_program(&run.command, &report.dir).map(|program| runner::command_line(&program, &run.args)).unwrap_or_else(|_| run.command.clone());
                    out.line(format!("  runs       {line}"));
                    out.line(format!("             every {} s while the dashboard is open, stopped after {} s; a command for {} only", refresh.as_secs(), run.timeout.as_secs(), manifest::systems(runs)));
                }
                None => out.line(format!("  runs       nothing here: its command is for {} only", manifest::systems(runs))),
            },
            Source::Url { request, refresh } => {
                out.line(format!("  fetches    {} {}", request.method.as_str(), request.display_url()));
                out.line(format!(
                    "             every {} s while the dashboard is open, stopped after {} s; only {} (enforced)",
                    refresh.as_secs(),
                    request.timeout.as_secs(),
                    request.allowed_hosts(&manifest.network).join(", ")
                ));
                for used in request.secret_uses() {
                    out.line(format!("  sends      {} in {}, only to {}", used.name, used.place, request.host));
                }
            }
        }
        if let Some(map) = &manifest.map {
            let keys: Vec<&str> = map.entries.iter().map(|(key, _)| key.as_str()).collect();
            out.line(format!("  map        {} (picked from the data by widget.json)", keys.join(", ")));
        }
        for action in &manifest.actions {
            let line = match &action.run {
                manifest::Run::Script(spec) => match &spec.function {
                    Some(function) => format!("{function}(arg) of {} in the sandbox", spec.file),
                    None => format!("{} in the sandbox", spec.file),
                },
                manifest::Run::Command(runs) => match manifest::for_this_os(runs) {
                    Some(run) => runner::resolve_program(&run.command, &report.dir).map(|program| runner::command_line(&program, &run.args)).unwrap_or_else(|_| run.command.clone()),
                    None => format!("nothing here (a command for {} only)", manifest::systems(runs)),
                },
            };
            out.line(format!("  action     {} runs {line}", action.name));
        }
        if !manifest.secrets.is_empty() && manifest.runs_commands() {
            let names: Vec<&str> = manifest.secrets.iter().map(|secret| secret.name.as_str()).collect();
            out.line(format!("  secrets    {} (environment variables of the command)", names.join(", ")));
        }
        if !manifest.network.is_empty() && manifest.runs_commands() {
            out.line(format!("  network    {} (declared, not enforced for commands)", manifest.network.join(", ")));
        }
    }
    if let Some(compiled) = &report.compiled {
        out.line(format!("  component  {} in {}", compiled.definition.name(), manifest.as_ref().map_or("widget.slint", |manifest| manifest.ui.as_str())));
        for prop in &compiled.props {
            let set = if report.set_by_data.contains(&prop.name) { "set by the data" } else { "not in the data" };
            out.line(format!("    in {:<16} {}  ({set})", prop.name, prop.ty.describe()));
        }
    }
    // No data line for a command that isn't for this system: nothing ran.
    let unsupported = manifest.as_ref().is_some_and(|manifest| manifest.unsupported_here());
    match report.data.from {
        "none" => {}
        _ if unsupported => {}
        from => {
            let mut line = format!("  data from  {from}");
            if let Some(status) = report.data.status {
                line.push_str(&format!(", HTTP {status}"));
            }
            if let Some(millis) = report.data.millis {
                line.push_str(&format!(", {} in {:.1} s", if report.data.status.is_some() { "fetched" } else { "ran" }, millis as f64 / 1000.0));
            }
            if report.data.bytes > 0 {
                line.push_str(&format!(", {} bytes", report.data.bytes));
            }
            if let Some(operations) = report.data.operations {
                line.push_str(&format!(", {operations} steps"));
            }
            out.line(line);
        }
    }
    for (index, request) in report.data.requests.iter().enumerate() {
        out.line(format!("  {}{request}", if index == 0 { "requests   " } else { "           " }));
    }
    if report.data.ran && report.data.from == "script" && report.data.requests.is_empty() {
        out.line("  requests   none");
    }
    for (index, line) in report.data.log.iter().enumerate() {
        out.line(format!("  {}{line}", if index == 0 { "log        " } else { "           " }));
    }
    for rendered in &report.rendered {
        out.line(format!(
            "  rendered   {} at {}x{} ({}x{} px): {}",
            rendered["variant"].as_str().unwrap_or(""),
            rendered["cols"],
            rendered["rows"],
            rendered["width"],
            rendered["height"],
            if rendered["ok"].as_bool() == Some(true) { "ok" } else { "FAILED" }
        ));
    }
    if !report.problems.is_empty() {
        out.line("");
    }
    for problem in &report.problems {
        out.line(problem.render());
    }
    if report.data.ran && !report.data.stderr_tail.trim().is_empty() && report.errors() > 0 {
        out.line("  stderr (last lines):");
        for line in report.data.stderr_tail.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
            out.line(format!("    {}", runner::clip(line, 200)));
        }
    }
    out.line("");
    let (errors, warnings) = (report.errors(), report.warnings());
    out.line(format!("{}: {errors} error{}, {warnings} warning{}.", if errors == 0 { "OK" } else { "FAILED" }, if errors == 1 { "" } else { "s" }, if warnings == 1 { "" } else { "s" }));
    if let (Some(manifest), Some(fingerprint)) = (&manifest, &report.fingerprint) {
        if manifest.unsupported_here() {
            out.line("Dwell runs nothing from this widget on this system; where its command is supported, the user presses ALLOW on its tile first.");
        } else if manifest.needs_approval() {
            let allowed = approvals().get(&manifest.id) == Some(fingerprint);
            out.line(if allowed {
                "This exact version is allowed in Dwell.".to_string()
            } else if manifest.runs_commands() {
                "Dwell runs nothing from this widget until the user presses ALLOW on its tile (any edit asks again).".to_string()
            } else if manifest.uses_scripts() {
                "Dwell doesn't run its script until the user presses ALLOW on its tile, because it may send a secret (any edit asks again).".to_string()
            } else {
                "Dwell sends the secret nowhere until the user presses ALLOW on its tile (any edit asks again).".to_string()
            });
        } else if let Some(request) = manifest.url() {
            out.line(format!("No approval needed: it runs nothing, sends no secret, and can reach only {}.", request.allowed_hosts(&manifest.network).join(", ")));
        } else if manifest.uses_scripts() {
            let reach = if manifest.network.is_empty() { "no host".to_string() } else { format!("only {}", manifest.network.join(", ")) };
            out.line(format!("No approval needed: its script runs in Dwell's sandbox (no files, no programs), sends no secret, and can reach {reach}."));
        }
    }
}

// ── preview ─────────────────────────────────────────────────────────

fn preview(args: &Args, out: &mut Output) -> i32 {
    let dir = match target(args) {
        Ok(dir) => dir,
        Err(why) => return usage_error(out, args.json, &why),
    };
    let mode = if args.sample { DataMode::Sample } else if args.no_run { DataMode::NoRun } else { DataMode::Run };
    let report = examine(&dir, mode, args.data.as_deref(), false);
    let (Some(manifest), Some(compiled)) = (report.manifest_or_read(), report.compiled.clone()) else {
        if args.json {
            out.json(&report_json(&report));
        } else {
            report_text(&report, out);
        }
        return 1;
    };
    let variant = match manifest.variant(args.variant.as_deref()) {
        Some((_, variant)) => variant.clone(),
        None => {
            let known: Vec<&str> = manifest.variants.iter().map(|variant| variant.id.as_str()).collect();
            return usage_error(out, args.json, &format!("there is no variant \"{}\"; {} has {}", args.variant.clone().unwrap_or_default(), manifest.name, known.join(", ")));
        }
    };
    let (cols, rows) = args.size.unwrap_or((variant.min_cols, variant.min_rows));
    let mut warnings: Vec<String> = report.problems.iter().map(Problem::render).collect();
    if cols < variant.min_cols || rows < variant.min_rows {
        warnings.push(format!("warning: {cols}x{rows} is below the {}x{} minimum of variant \"{}\"; Dwell won't place it that small", variant.min_cols, variant.min_rows, variant.id));
    }
    let (width, height) = tile_size(cols, rows);
    let scale = args.scale.unwrap_or(1.0);
    match &args.shot {
        Some(path) => {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
            let result = shoot(&manifest, &compiled, report.values.clone().unwrap_or_default(), &variant.id, (width, height), scale, &path);
            let ok = result.is_ok() && report.errors() == 0;
            if args.json {
                out.json(&json!({
                    "ok": ok,
                    "shot": result.as_ref().ok().map(|_| path.display().to_string()),
                    "pixels": result.as_ref().ok().map(|(w, h)| json!([w, h])),
                    "error": result.as_ref().err(),
                    "variant": variant.id,
                    "size": { "cols": cols, "rows": rows, "width": width, "height": height, "scale": scale },
                    "data": report.data.from,
                    "problems": report.problems.iter().map(Problem::to_json).collect::<Vec<_>>(),
                }));
            } else {
                for warning in &warnings {
                    out.line(warning);
                }
                match &result {
                    Ok((w, h)) => out.line(format!(
                        "Saved {} ({w}x{h} px): {}, variant \"{}\" at {cols}x{rows} ({width}x{height} design px, scale {scale}), data from {}.",
                        path.display(),
                        manifest.name,
                        variant.id,
                        report.data.from
                    )),
                    Err(why) => out.line(format!("dwell widget preview: {why}")),
                }
            }
            i32::from(!ok)
        }
        None => {
            for warning in &warnings {
                out.line(warning);
            }
            let mut text = std::mem::take(&mut out.text);
            text.push_str("Previewing; close the window or press Esc to stop. Saving a file in the widget folder reloads it.\n");
            Output { file: None, text }.finish();
            match live_preview(&dir, mode, args.data.clone(), &variant.id, (width, height), scale) {
                Ok(()) => 0,
                Err(why) => {
                    out.line(format!("dwell widget preview: {why}"));
                    1
                }
            }
        }
    }
}

fn shoot(
    manifest: &Manifest,
    compiled: &Rc<slint_rt::Compiled>,
    values: Vec<(String, slint_interpreter::Value)>,
    variant: &str,
    (width, height): (f32, f32),
    scale: f32,
    path: &Path,
) -> Result<(u32, u32), String> {
    let headless = slint_rt::Headless::install()?;
    let preview = crate::WidgetPreview::new().map_err(|error| format!("couldn't create the preview: {error}"))?;
    let shared = Shared::new(Wake::new(|| {}));
    shared.set_compiled(Some(compiled.clone()));
    shared.set_values(values);
    preview.set_tile_width(width);
    preview.set_tile_height(height);
    preview.set_factory(shared.factory(variant.to_string()));
    let view = preview.global::<crate::CustomView>();
    view.set_tiles(ModelRc::new(VecModel::from(vec![live_state(&manifest.name, "")])));
    preview.show().map_err(|error| format!("couldn't show the preview: {error}"))?;
    headless.settle(width + 48.0, height + 48.0, scale);
    // The subtitle comes from the instance, which exists only now.
    let subtitle = shared.subtitle().unwrap_or_default();
    view.set_tiles(ModelRc::new(VecModel::from(vec![live_state(&manifest.name, &subtitle)])));
    headless.settle(width + 48.0, height + 48.0, scale);
    headless.save_png(slint_rt::preview_window(&preview), path)
}

/// A window that follows the files: on every save it recompiles and
/// fetches the data again.
fn live_preview(dir: &Path, mode: DataMode, data_file: Option<PathBuf>, variant: &str, (width, height): (f32, f32), scale: f32) -> Result<(), String> {
    let preview = crate::WidgetPreview::new().map_err(|error| format!("couldn't open the preview: {error}"))?;
    // The standalone preview starts its own Slint context outside run_app.
    #[cfg(not(windows))]
    slint::set_xdg_app_id(crate::win::XDG_APP_ID).map_err(|error| error.to_string())?;
    preview.set_tile_width(width);
    preview.set_tile_height(height);
    let shared = Shared::new(Wake::new(|| {}));
    let view_state = |name: &str, subtitle: &str, problem: Option<String>| match problem {
        None => live_state(name, subtitle),
        Some(text) => crate::CustomTileState { name: name.into(), state: 2, dot: 1, title: "Not loaded".into(), body: text.into(), ..Default::default() },
    };
    let load = {
        let shared = shared.clone();
        let dir = dir.to_path_buf();
        let preview = preview.as_weak();
        let variant = variant.to_string();
        move || {
            let report = examine(&dir, mode, data_file.as_deref(), false);
            let Some(preview) = preview.upgrade() else {
                return;
            };
            let name = report.manifest_or_read().map(|manifest| manifest.name).unwrap_or_else(|| "widget".into());
            let errors: Vec<String> = report.problems.iter().filter(|problem| problem.is_error()).take(4).map(Problem::render).collect();
            for problem in &report.problems {
                crate::complain(&format!("{}\n", plain(&problem.render())));
            }
            shared.set_compiled(report.compiled.clone());
            shared.set_values(report.values.clone().unwrap_or_default());
            preview.set_factory(shared.factory(variant.clone()));
            let problem = (report.compiled.is_none() || !errors.is_empty()).then(|| errors.join("\n"));
            preview.global::<crate::CustomView>().set_tiles(ModelRc::new(VecModel::from(vec![view_state(&name, "", problem)])));
        }
    };
    load();
    preview.on_close_preview({
        let preview = preview.as_weak();
        move || {
            if let Some(preview) = preview.upgrade() {
                let _ = preview.hide();
            }
            let _ = slint::quit_event_loop();
        }
    });
    preview.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
    if (scale - 1.0).abs() > 0.01 {
        preview.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
    }
    let signature = std::cell::RefCell::new(super::signature(dir));
    let started = Instant::now();
    let watcher = slint::Timer::default();
    let dir = dir.to_path_buf();
    let weak = preview.as_weak();
    let shared_for_title = shared.clone();
    watcher.start(slint::TimerMode::Repeated, Duration::from_millis(700), move || {
        let now = super::signature(&dir);
        if *signature.borrow() != now {
            *signature.borrow_mut() = now;
            crate::complain(&format!("reloading ({:.0} s)\n", started.elapsed().as_secs_f32()));
            load();
        }
        if let (Some(preview), Some(subtitle)) = (weak.upgrade(), shared_for_title.subtitle()) {
            let view = preview.global::<crate::CustomView>();
            use slint::Model;
            if let Some(mut state) = view.get_tiles().row_data(0) {
                if state.state == 0 && state.subtitle.as_str() != subtitle {
                    state.subtitle = subtitle.into();
                    view.set_tiles(ModelRc::new(VecModel::from(vec![state])));
                }
            }
        }
    });
    preview.run().map_err(|error| format!("the preview window failed: {error}"))
}

// ── list ────────────────────────────────────────────────────────────

fn list(args: &Args, out: &mut Output) -> i32 {
    let root = widgets_root();
    let approved = approvals();
    let store = crate::secrets::CredentialStore::dwell();
    let mut rows = Vec::new();
    let mut any_errors = false;
    for installed in super::scan(&root) {
        let errors: Vec<&Problem> = installed.problems.iter().filter(|problem| problem.is_error()).collect();
        any_errors |= !errors.is_empty();
        let fingerprint = installed.fingerprint().ok();
        let manifest = installed.manifest.as_ref();
        let runs = manifest.is_some_and(Manifest::needs_approval);
        let allowed = runs && fingerprint.is_some() && approved.get(installed.id()) == fingerprint.as_ref();
        let origin = super::repo::Origin::read(&root, installed.id());
        let missing: Vec<String> = manifest
            .map(|manifest| {
                manifest
                    .secrets
                    .iter()
                    .filter(|secret| secret.required && !matches!(store.get(&super::secret_id(&manifest.id, &secret.name)), Ok(Some(value)) if !value.is_empty()))
                    .map(|secret| secret.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let state = if !errors.is_empty() {
            "broken"
        } else if !runs {
            "no approval needed"
        } else if allowed {
            "allowed"
        } else if approved.contains_key(installed.id()) {
            "changed since allowed"
        } else {
            "not allowed yet"
        };
        rows.push(json!({
            "id": installed.id(),
            "layoutId": super::layout_id(installed.id()),
            "name": manifest.map(|manifest| manifest.name.clone()),
            "dir": installed.dir.display().to_string(),
            "state": state,
            "approved": if runs { Json::Bool(allowed) } else { Json::Null },
            "fingerprint": fingerprint,
            "missingSecrets": missing,
            "runs": manifest.map(|manifest| runs_json(&installed.dir, manifest)),
            "origin": origin.as_ref().map(super::repo::Origin::to_json),
            "problems": installed.problems.iter().map(Problem::to_json).collect::<Vec<_>>(),
        }));
    }
    if args.json {
        out.json(&json!({ "ok": !any_errors, "widgetsDir": root.display().to_string(), "widgets": rows }));
    } else {
        out.line(format!("Widgets in {}", root.display()));
        if rows.is_empty() {
            out.line("  (none; create one with `dwell widget new <id>`)");
        }
        for row in &rows {
            out.line(format!("  {:<22} {:<24} {}", row["layoutId"].as_str().unwrap_or(""), row["name"].as_str().unwrap_or("-"), row["state"].as_str().unwrap_or("")));
            if let Some(line) = row["runs"]["source"]["commandLine"].as_str() {
                out.line(format!("      runs {line} (a command for {})", row["runs"]["source"]["systems"].as_str().unwrap_or("")));
            } else if row["runs"]["source"]["supportedHere"] == false {
                out.line(format!("      doesn't support this system: its command is for {} only", row["runs"]["source"]["systems"].as_str().unwrap_or("")));
            }
            if let Some(file) = row["runs"]["source"]["script"].as_str() {
                let hosts: Vec<&str> = row["runs"]["source"]["hosts"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
                let reach = if hosts.is_empty() { "no host".to_string() } else { hosts.join(", ") };
                out.line(format!("      script {file} (sandboxed; reaches {reach})"));
            }
            if let (Some(method), Some(url)) = (row["runs"]["source"]["method"].as_str(), row["runs"]["source"]["url"].as_str()) {
                out.line(format!("      fetches {method} {url}"));
            }
            if let Some(origin) = row["origin"].as_object() {
                let commit = origin.get("commit").and_then(Json::as_str).unwrap_or("");
                out.line(format!(
                    "      from {} at {} ({})",
                    origin.get("source").and_then(Json::as_str).unwrap_or(""),
                    &commit[..commit.len().min(12)],
                    origin.get("installedAt").and_then(Json::as_str).unwrap_or("")
                ));
            }
            if let Some(missing) = row["missingSecrets"].as_array().filter(|missing| !missing.is_empty()) {
                let names: Vec<&str> = missing.iter().filter_map(Json::as_str).collect();
                out.line(format!("      needs secret {}", names.join(", ")));
            }
            for problem in row["problems"].as_array().into_iter().flatten().filter(|problem| problem["severity"] == "error").take(2) {
                out.line(format!("      {}: {}", problem["file"].as_str().unwrap_or(""), problem["message"].as_str().unwrap_or("")));
            }
        }
    }
    i32::from(any_errors)
}

// ── install ─────────────────────────────────────────────────────────

fn install(args: &Args, out: &mut Output) -> i32 {
    let Some(given) = args.positional.first() else {
        return usage_error(out, args.json, "install needs a widget folder or an https:// repository address");
    };
    let looks_remote = given.contains("://") || given.starts_with("git@") || given.ends_with(".git");
    if looks_remote {
        return match super::repo::parse_url(given, args.git_ref.as_deref(), args.path.as_deref()) {
            Ok(repo) => install_from_repo(&repo, &widgets_root(), args.force, None, args, out),
            Err(why) => usage_error(out, args.json, &why),
        };
    }
    if args.git_ref.is_some() || args.path.is_some() {
        return usage_error(out, args.json, "--ref and --path are for installing from a repository address");
    }
    let source = PathBuf::from(given);
    let installed = Installed::read(&source);
    let Some(manifest) = installed.manifest.clone() else {
        if args.json {
            out.json(&json!({ "ok": false, "problems": installed.problems.iter().map(Problem::to_json).collect::<Vec<_>>() }));
        } else {
            out.line(format!("{} isn't a valid widget folder:", source.display()));
            for problem in &installed.problems {
                out.line(problem.render());
            }
        }
        return 1;
    };
    let target = widgets_root().join(&manifest.id);
    if std::path::absolute(&source).ok() == std::path::absolute(&target).ok() {
        return usage_error(out, args.json, "that folder is already in the widgets folder");
    }
    if target.exists() {
        if !args.force {
            return usage_error(out, args.json, &format!("{} already exists; add --force to replace it", target.display()));
        }
        if let Err(error) = std::fs::remove_dir_all(&target) {
            return usage_error(out, args.json, &format!("couldn't remove the old copy: {error}"));
        }
    }
    if let Err(why) = copy_dir(&source, &target) {
        return usage_error(out, args.json, &why);
    }
    // A local copy has no repository to update from.
    super::repo::Origin::remove(&widgets_root(), &manifest.id);
    if args.json {
        out.json(&json!({ "ok": true, "dir": target.display().to_string(), "layoutId": super::layout_id(&manifest.id), "needsApproval": manifest.needs_approval() }));
    } else {
        out.line(format!("Installed {} into {}.", manifest.name, target.display()));
        out.line(format!("Place it in a layout as {{ \"widget\": \"{}\", ... }} in settings.json.", super::layout_id(&manifest.id)));
        if manifest.needs_approval() {
            out.line("It runs nothing until you press ALLOW on its tile in Dwell.");
        }
    }
    0
}

/// Downloads, checks (as `check --no-run`) and installs a widget from a
/// repository. `updating` is the installed widget's id and commit.
fn install_from_repo(repo: &super::repo::RepoUrl, root: &Path, force: bool, updating: Option<(&str, &str)>, args: &Args, out: &mut Output) -> i32 {
    let fail = |out: &mut Output, message: String, problems: &[Problem]| {
        if args.json {
            out.json(&json!({ "ok": false, "error": message, "problems": problems.iter().map(Problem::to_json).collect::<Vec<_>>() }));
        } else {
            out.line(format!("dwell widget {}: {message}", if updating.is_some() { "update" } else { "install" }));
            for problem in problems {
                out.line(problem.render());
            }
        }
        1
    };
    let download = match super::repo::download(repo) {
        Ok(download) => download,
        Err(why) => return fail(out, why, &[]),
    };
    if let Some((_, installed_commit)) = updating {
        if download.commit == installed_commit {
            if args.json {
                out.json(&json!({ "ok": true, "updated": false, "commit": download.commit }));
            } else {
                out.line(format!("Already up to date: {} is at {}.", repo.display(), &download.commit[..12]));
            }
            return 0;
        }
    }
    let where_ = if repo.path.is_empty() { "the repository's top folder".to_string() } else { format!("folder {}", repo.path) };
    let Some((_, manifest_bytes)) = download.files.iter().find(|(path, _)| path.as_os_str() == manifest::MANIFEST_FILE) else {
        let others: Vec<&str> = download.candidates.iter().filter(|candidate| **candidate != repo.path).map(String::as_str).collect();
        let hint = if download.files.is_empty() && !repo.path.is_empty() {
            format!("{} has no folder {}", repo.repo, repo.path)
        } else {
            format!("{where_} of {} has no widget.json", repo.repo)
        };
        let hint = if others.is_empty() {
            hint
        } else {
            format!("{hint}; folders with one: {} (pick one with --path)", others.iter().map(|candidate| if candidate.is_empty() { "(top folder)" } else { candidate }).collect::<Vec<_>>().join(", "))
        };
        return fail(out, hint, &[]);
    };
    let id = serde_json::from_slice::<Json>(manifest_bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(manifest_bytes))
        .ok()
        .and_then(|root| root.get("id").and_then(Json::as_str).map(str::to_string))
        .filter(|id| manifest::valid_id(id));
    let Some(id) = id else {
        return fail(out, format!("the widget.json in {where_} has no valid \"id\""), &[]);
    };
    if let Some((installed, _)) = updating {
        if installed != id {
            return fail(out, format!("the repository's widget is now called \"{id}\", not \"{installed}\"; install it under its new id with `dwell widget install`"), &[]);
        }
    }
    let staging_parent = root.join(format!(".dwell-staging-{}", std::process::id()));
    let staging = staging_parent.join(&id);
    let _ = std::fs::remove_dir_all(&staging_parent);
    let cleanup = |staging_parent: &Path| {
        let _ = std::fs::remove_dir_all(staging_parent);
    };
    if let Err(why) = std::fs::create_dir_all(&staging).map_err(|error| format!("couldn't create {}: {error}", staging.display())).and_then(|_| super::repo::write_files(&staging, &download.files)) {
        cleanup(&staging_parent);
        return fail(out, why, &[]);
    }
    // Nothing from the download runs: the same check as `check --no-run`.
    let report = examine(&staging, DataMode::NoRun, None, true);
    if report.errors() > 0 {
        cleanup(&staging_parent);
        let problems: Vec<Problem> = report.problems.into_iter().filter(Problem::is_error).collect();
        return fail(out, format!("the widget in {where_} doesn't pass `dwell widget check --no-run`, so it wasn't installed:"), &problems);
    }
    let Some(manifest) = report.manifest.clone() else {
        cleanup(&staging_parent);
        return fail(out, "the widget's manifest couldn't be read".into(), &[]);
    };
    let target = root.join(&id);
    let replaced = target.exists();
    if replaced && !force && updating.is_none() {
        cleanup(&staging_parent);
        return usage_error(out, args.json, &format!("{} already exists; add --force to replace it (its stored secrets are kept)", target.display()));
    }
    let old = root.join(format!(".dwell-old-{id}-{}", std::process::id()));
    if replaced {
        if let Err(error) = std::fs::rename(&target, &old) {
            cleanup(&staging_parent);
            return fail(out, format!("couldn't move the old copy aside ({error}); close anything that has files of it open"), &[]);
        }
    }
    if let Err(error) = std::fs::rename(&staging, &target) {
        if replaced {
            let _ = std::fs::rename(&old, &target);
        }
        cleanup(&staging_parent);
        return fail(out, format!("couldn't move the widget into place: {error}"), &[]);
    }
    let _ = std::fs::remove_dir_all(&old);
    cleanup(&staging_parent);
    let origin = super::repo::Origin::new(repo, &download.commit);
    let origin_note = origin.write(root, &id).err();
    let approval = manifest.needs_approval();
    if args.json {
        out.json(&json!({
            "ok": true,
            "dir": target.display().to_string(),
            "layoutId": super::layout_id(&id),
            "origin": origin.to_json(),
            "replaced": replaced,
            "needsApproval": approval,
            "warnings": report.problems.iter().filter(|problem| !problem.is_error()).map(Problem::to_json).collect::<Vec<_>>(),
        }));
    } else {
        let verb = if updating.is_some() { "Updated" } else { "Installed" };
        out.line(format!("{verb} {} from {} at commit {} into {}.", manifest.name, repo.display(), &download.commit[..12], target.display()));
        if updating.is_none() {
            out.line(format!("Place it in a layout as {{ \"widget\": \"{}\", ... }} in settings.json.", super::layout_id(&id)));
        }
        if approval {
            out.line(if updating.is_some() {
                "Its files changed, so Dwell asks again on its tile before anything of it runs; secrets you saved for it are kept."
            } else {
                "Nothing of it runs until you press ALLOW on its tile in Dwell. Read its files first."
            });
        }
        if let Some(why) = origin_note {
            out.line(format!("(Couldn't record where it came from, so `update` won't work for it: {why})"));
        }
    }
    0
}

fn update(args: &Args, out: &mut Output) -> i32 {
    let Some(id) = args.positional.first() else {
        return usage_error(out, args.json, "update needs the id of a widget installed from a repository");
    };
    let root = widgets_root();
    if !manifest::valid_id(id) || !root.join(id).is_dir() {
        return usage_error(out, args.json, &format!("there is no widget \"{id}\" in {}", root.display()));
    }
    let Some(origin) = super::repo::Origin::read(&root, id) else {
        return usage_error(out, args.json, &format!("\"{id}\" wasn't installed from a repository, so there is nothing to update from; reinstall it from its address with `dwell widget install <url> --force`"));
    };
    if args.git_ref.is_none() && origin.git_ref.as_deref().is_some_and(|git_ref| git_ref.len() == 40 && git_ref.chars().all(|c| c.is_ascii_hexdigit())) {
        return usage_error(out, args.json, &format!("\"{id}\" was installed at a fixed commit; pass --ref <branch or tag> to move it"));
    }
    match origin.repo_url(args.git_ref.as_deref()) {
        Ok(repo) => install_from_repo(&repo, &root, true, Some((id, &origin.commit)), args, out),
        Err(why) => usage_error(out, args.json, &why),
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|error| format!("couldn't create {}: {error}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|error| format!("couldn't read {}: {error}", from.display()))?.flatten() {
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if entry.file_name() == ".git" {
            continue;
        }
        if kind.is_symlink() {
            return Err(format!("{} is a link; widgets can't contain links", entry.path().display()));
        }
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).map_err(|error| format!("couldn't copy {}: {error}", entry.path().display()))?;
        }
    }
    Ok(())
}

// ── secret ──────────────────────────────────────────────────────────

fn secret(args: &Args, out: &mut Output) -> i32 {
    let (Some(verb), Some(id), Some(name)) = (args.positional.first(), args.positional.get(1), args.positional.get(2)) else {
        return usage_error(out, args.json, "use `dwell widget secret set <id> <NAME>` (value on standard input) or `secret delete <id> <NAME>`");
    };
    if !manifest::valid_id(id) || !manifest::valid_secret_name(name) {
        return usage_error(out, args.json, "that isn't a widget id and a secret NAME");
    }
    let declared = manifest::load(&widgets_root().join(id)).0.is_some_and(|manifest| manifest.secrets.iter().any(|secret| &secret.name == name));
    if !declared {
        return usage_error(out, args.json, &format!("the installed widget \"{id}\" doesn't declare a secret {name}"));
    }
    let store = crate::secrets::CredentialStore::dwell();
    let result = match verb.as_str() {
        "set" => {
            use std::io::Read;
            let mut value = String::new();
            if std::io::stdin().read_to_string(&mut value).is_err() || value.trim().is_empty() {
                return usage_error(out, args.json, "pipe the value in, e.g. `Get-Clipboard | dwell widget secret set <id> <NAME>`");
            }
            store.set(&super::secret_id(id, name), value.trim())
        }
        "delete" => store.delete(&super::secret_id(id, name)),
        other => return usage_error(out, args.json, &format!("unknown secret command \"{other}\"")),
    };
    match result {
        Ok(()) => {
            if args.json {
                out.json(&json!({ "ok": true }));
            } else {
                out.line(format!("{} {name} for {id}.", if verb == "set" { "Saved" } else { "Deleted" }));
            }
            0
        }
        Err(why) => {
            if args.json {
                out.json(&json!({ "ok": false, "error": why }));
            } else {
                out.line(format!("dwell widget secret: {why}"));
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_parse() {
        let args: Vec<String> = ["check", "mine", "--json", "--size", "7x5", "--out", "x.txt"].iter().map(|arg| arg.to_string()).collect();
        let parsed = Args::parse(&args).unwrap();
        assert_eq!(parsed.command, "check");
        assert_eq!(parsed.positional, ["mine"]);
        assert!(parsed.json);
        assert_eq!(parsed.size, Some((7, 5)));
        assert!(Args::parse(&["check".to_string(), "--bogus".to_string()]).is_err());
        assert!(Args::parse(&["preview".to_string(), "--size".to_string(), "1x1".to_string()]).is_err());
    }

    fn errors_and_warnings(report: &Report) -> Vec<String> {
        report.problems.iter().filter(|problem| problem.code != "data.no-sample").map(Problem::render).collect()
    }

    /// Compiles every template and example against the real `@dwell` API
    /// and maps its sample data, so a change to ui/custom_api.slint that
    /// breaks a widget fails here.
    #[test]
    fn templates_and_examples_check_clean_with_their_samples() {
        let root = std::env::temp_dir().join(format!("dwell-templates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for template in templates::TEMPLATES {
            let id = format!("t-{}", template.name);
            let dir = root.join(&id);
            templates::write(template, &dir, &id, "Test").unwrap();
            let report = examine(&dir, DataMode::Sample, None, false);
            assert!(report.compiled.is_some(), "{}: {:?}", template.name, errors_and_warnings(&report));
            assert_eq!(errors_and_warnings(&report), Vec::<String>::new(), "template {}", template.name);
        }
        let _ = std::fs::remove_dir_all(&root);
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("widgets");
        let mut seen = 0;
        for entry in std::fs::read_dir(&examples).unwrap().flatten() {
            let report = examine(&entry.path(), DataMode::Sample, None, false);
            assert_eq!(errors_and_warnings(&report), Vec::<String>::new(), "example {}", entry.path().display());
            assert!(!report.set_by_data.is_empty(), "example {} maps no data", entry.path().display());
            seen += 1;
        }
        assert!(seen >= 3);
    }

    #[test]
    fn a_broken_widget_is_reported_precisely() {
        let dir = std::env::temp_dir().join(format!("dwell-broken-{}", std::process::id())).join("broken-one");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("widget.json"),
            "{\n  \"apiVersion\": 1,\n  \"id\": \"broken-one\",\n  \"name\": \"Broken\",\n  \"variants\": [ { \"id\": \"list\", \"minCols\": 6, \"minRows\": 4 } ],\n  \"source\": { \"file\": \"data.json\", \"refreshSecs\": 30 }\n}",
        )
        .unwrap();
        std::fs::write(dir.join("data.json"), r#"{ "items": [ { "title": "a", "done": "yes" } ], "count": "3" }"#).unwrap();
        std::fs::write(
            dir.join("widget.slint"),
            "import { T, Label } from \"@dwell\";\nexport struct Row { title: string, done: bool }\nexport component W inherits Rectangle {\n    in property <[Row]> items;\n    in property <int> count;\n    Label { text: root.count; colour: T.mint; }\n}\n",
        )
        .unwrap();
        let report = examine(&dir, DataMode::Run, None, false);
        let rendered: Vec<String> = report.problems.iter().map(Problem::render).collect();
        assert!(rendered.iter().any(|text| text.starts_with("widget.json:6:") && text.contains("refreshSeconds")), "{rendered:#?}");
        assert!(rendered.iter().any(|text| text.starts_with("widget.slint:6:") && text.contains("error")), "{rendered:#?}");
        assert!(report.compiled.is_none());
        // With the UI fixed, the data's mistakes are reported by path.
        std::fs::write(
            dir.join("widget.slint"),
            "import { T, Label } from \"@dwell\";\nexport struct Row { title: string, done: bool }\nexport component W inherits Rectangle {\n    in property <[Row]> items;\n    in property <int> count;\n    Label { text: root.count; color: T.mint; }\n}\n",
        )
        .unwrap();
        let report = examine(&dir, DataMode::Run, None, false);
        let errors: Vec<String> = report.problems.iter().filter(|problem| problem.is_error()).map(Problem::render).collect();
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(errors[0].contains("items[0].done: expected bool, got a string"), "{errors:#?}");
        assert!(errors[1].contains("count: expected int"), "{errors:#?}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn map_failures_name_the_key_the_pointer_and_the_line() {
        let dir = std::env::temp_dir().join(format!("dwell-mapfail-{}", std::process::id())).join("url-map");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("widget.json"),
            "{\n  \"apiVersion\": 1,\n  \"id\": \"url-map\",\n  \"name\": \"Map\",\n  \"variants\": [ { \"id\": \"list\", \"minCols\": 6, \"minRows\": 4 } ],\n  \"source\": { \"url\": \"https://api.example.org/v1/things\" },\n  \"map\": {\n    \"items\": { \"each\": \"/results\", \"fields\": { \"title\": \"/name\", \"count\": \"/n\" } }\n  }\n}",
        )
        .unwrap();
        std::fs::write(
            dir.join("widget.slint"),
            "import { Label } from \"@dwell\";\nexport struct Item { title: string, count: int }\nexport component W inherits Rectangle {\n    in property <[Item]> items;\n    for item[i] in root.items: Label { y: i * 20px; text: item.title; }\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("ok.json"), r#"{ "results": [ { "name": "a", "n": 1 } ] }"#).unwrap();
        std::fs::write(dir.join("missing.json"), r#"{ "results": [ { "name": "a", "n": 1 }, { "title": "b", "n": 2 } ] }"#).unwrap();
        std::fs::write(dir.join("typed.json"), r#"{ "results": [ { "name": "a", "n": "many" } ] }"#).unwrap();
        let ok = examine(&dir, DataMode::Run, Some(&dir.join("ok.json")), false);
        assert_eq!(ok.errors(), 0, "{:?}", ok.problems);
        assert_eq!(ok.set_by_data, ["items"]);
        let missing = examine(&dir, DataMode::Run, Some(&dir.join("missing.json")), false);
        let errors: Vec<String> = missing.problems.iter().filter(|problem| problem.is_error()).map(Problem::render).collect();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].starts_with("widget.json:8:5: error: map.items[1].title: /results/1/name matches nothing: /results/1 is an object with keys title, n [data.map]"), "{}", errors[0]);
        let typed = examine(&dir, DataMode::Run, Some(&dir.join("typed.json")), false);
        let errors: Vec<String> = typed.problems.iter().filter(|problem| problem.is_error()).map(Problem::render).collect();
        assert!(errors[0].starts_with("widget.json (map): error: items[0].count: expected int, got a string \"many\""), "{errors:#?}");
        // Without --data and without running, a URL widget uses its sample, and there is none.
        let quiet = examine(&dir, DataMode::NoRun, None, false);
        assert_eq!(quiet.errors(), 0, "{:?}", quiet.problems);
        assert!(!quiet.manifest.unwrap().needs_approval());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Install, refuse, update and keep a widget from a local git
    /// repository, end to end (the https download path differs only in how
    /// the files arrive). Skipped without git.
    #[test]
    fn installs_and_updates_from_a_repository() {
        use super::super::repo::{Forge, Origin, RepoUrl};
        let Ok(git) = runner::resolve_program("git", &std::env::temp_dir()) else {
            eprintln!("git not on PATH; skipped");
            return;
        };
        let base = std::env::temp_dir().join(format!("dwell-repo-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (repo, root) = (base.join("repo"), base.join("widgets"));
        let folder = repo.join("widgets").join("hn-front-page");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("widgets").join("hn-front-page");
        for file in ["widget.json", "widget.slint", "data.rhai", "sample.json"] {
            std::fs::copy(example.join(file), folder.join(file)).unwrap();
        }
        let commit = |message: &str| {
            for args in [vec!["add", "-A"], vec!["commit", "-q", "-m", message]] {
                let status = std::process::Command::new(&git)
                    .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.autocrlf=false"])
                    .args(&args)
                    .current_dir(&repo)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .stdout(std::process::Stdio::null())
                    .status()
                    .unwrap();
                assert!(status.success());
            }
        };
        assert!(std::process::Command::new(&git).args(["init", "-q", "-b", "main"]).current_dir(&repo).status().unwrap().success());
        commit("one");
        let url = RepoUrl { forge: Forge::Git, repo: repo.display().to_string(), project: String::new(), git_ref: Some("main".into()), path: "widgets/hn-front-page".into() };
        let args = Args::default();
        let mut out = Output { file: None, text: String::new() };
        assert_eq!(install_from_repo(&url, &root, false, None, &args, &mut out), 0, "{}", out.text);
        assert!(out.text.contains("Installed Hacker News from"), "{}", out.text);
        let installed = root.join("hn-front-page");
        assert!(installed.join("widget.slint").is_file());
        let first = Origin::read(&root, "hn-front-page").unwrap();
        assert_eq!((first.forge.as_str(), first.path.as_str(), first.commit.len()), ("git", "widgets/hn-front-page", 40));
        // Again without --force: refused, nothing touched.
        out.text.clear();
        assert_eq!(install_from_repo(&url, &root, false, None, &args, &mut out), 2);
        // Nothing new: already up to date.
        out.text.clear();
        assert_eq!(install_from_repo(&url, &root, true, Some(("hn-front-page", &first.commit)), &args, &mut out), 0);
        assert!(out.text.contains("Already up to date"), "{}", out.text);
        // A new commit is installed by an update.
        let text = std::fs::read_to_string(folder.join("widget.json")).unwrap().replace("Hacker News\"", "HN\"");
        std::fs::write(folder.join("widget.json"), text).unwrap();
        commit("two");
        out.text.clear();
        assert_eq!(install_from_repo(&url, &root, true, Some(("hn-front-page", &first.commit)), &args, &mut out), 0, "{}", out.text);
        assert!(out.text.contains("Updated HN"), "{}", out.text);
        let second = Origin::read(&root, "hn-front-page").unwrap();
        assert_ne!(second.commit, first.commit);
        // A version that doesn't pass the check isn't installed; the old copy stays.
        std::fs::write(folder.join("widget.slint"), "export component W inherits Rectangle { colour: red; }").unwrap();
        commit("three");
        out.text.clear();
        assert_eq!(install_from_repo(&url, &root, true, Some(("hn-front-page", &second.commit)), &args, &mut out), 1);
        assert!(out.text.contains("doesn't pass `dwell widget check --no-run`") && out.text.contains("widget.slint:1:"), "{}", out.text);
        assert!(std::fs::read_to_string(installed.join("widget.slint")).unwrap().contains("HackerNews"));
        assert_eq!(Origin::read(&root, "hn-front-page").unwrap().commit, second.commit);
        let leftovers: Vec<String> = std::fs::read_dir(&root).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(leftovers.len(), 2, "{leftovers:?}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A script widget runs in `check` (disk-space needs no network), and
    /// script mistakes are located in the script and the manifest.
    #[test]
    fn script_widgets_run_in_check_and_their_mistakes_are_located() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("widgets").join("disk-space");
        let report = examine(&example, DataMode::Run, None, false);
        assert_eq!(report.errors(), 0, "{:?}", report.problems);
        assert!(report.data.ran && report.data.from == "script" && report.data.operations.is_some_and(|steps| steps > 0));
        assert!(report.set_by_data.contains(&"drives".to_string()), "{:?}", report.set_by_data);
        assert!(!report.manifest.as_ref().unwrap().needs_approval());

        let dir = std::env::temp_dir().join(format!("dwell-scriptcheck-{}", std::process::id())).join("script-check");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("widget.json"),
            "{\n  \"apiVersion\": 1,\n  \"id\": \"script-check\",\n  \"name\": \"S\",\n  \"variants\": [ { \"id\": \"list\", \"minCols\": 6, \"minRows\": 4 } ],\n  \"source\": { \"script\": \"data.rhai\" },\n  \"actions\": { \"go\": { \"function\": \"go\" }, \"old\": { \"command\": \"powershell\", \"args\": [\"-NoProfile\", \"-ExecutionPolicy\", \"Bypass\", \"-File\", \"old.ps1\"] } },\n  \"secrets\": [ { \"name\": \"SPARE\", \"required\": false } ]\n}",
        )
        .unwrap();
        std::fs::write(dir.join("old.ps1"), "exit 0").unwrap();
        std::fs::write(dir.join("widget.slint"), "import { Label } from \"@dwell\";\nexport component W inherits Rectangle {\n    in property <string> title;\n    Label { text: root.title; }\n}\n").unwrap();
        std::fs::write(dir.join("data.rhai"), "let n = 1;\nlet title = `n is ${n}`;\nlog(title);\n#{ title: title, extra: http_get(\"https://example.org/\") }").unwrap();
        let report = examine(&dir, DataMode::Run, None, false);
        let rendered: Vec<String> = report.problems.iter().map(Problem::render).collect();
        assert!(rendered.iter().any(|text| text.starts_with("widget.json:7:") && text.contains("calls go(arg), which data.rhai doesn't define")), "{rendered:#?}");
        assert!(rendered.iter().any(|text| text.contains("actions.old runs a command, which works only on Windows [command.portability]")), "{rendered:#?}");
        assert!(rendered.iter().any(|text| text.contains("[script.no-network]")), "{rendered:#?}");
        assert!(rendered.iter().any(|text| text.starts_with("data.rhai:4:") && text.contains("example.org isn't in widget.json's \"network\"")), "{rendered:#?}");
        assert_eq!(report.data.log, ["n is 1"]);
        // A syntax error stops before running, with its place.
        std::fs::write(dir.join("data.rhai"), "let n = 1;\nlet title = n +;\n#{ title: title }").unwrap();
        let report = examine(&dir, DataMode::Run, None, false);
        let compile: Vec<String> = report.problems.iter().filter(|problem| problem.code == "script.compile").map(Problem::render).collect();
        assert_eq!(compile.len(), 1, "{:?}", report.problems);
        assert!(compile[0].starts_with("data.rhai:2:"), "{compile:?}");
        assert!(!report.data.ran);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn self_sized_positions_are_found() {
        let text = "component A inherits Rectangle {\n    Text {\n        x: parent.width - self.width;\n        text: \"a · b {\";\n    }\n    Text {\n        x: parent.width - self.width;\n        width: 100px;\n    }\n    // x: self.width;\n    Rectangle { y: parent.height - self.height; Text { height: 3px; } }\n}\n";
        assert_eq!(self_sized_positions(text), [(3, 9, 'x'), (11, 17, 'y')]);
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("widgets");
        for entry in std::fs::read_dir(examples).unwrap().flatten() {
            let mut problems = Vec::new();
            check_ui_patterns(&entry.path(), &mut problems);
            assert!(problems.is_empty(), "{}: {problems:?}", entry.path().display());
        }
    }

    #[test]
    fn json_output_is_ascii() {
        assert_eq!(ascii_json("\"Zürich 😀\""), "\"Z\\u00fcrich \\ud83d\\ude00\"");
        assert_eq!(plain("a · b … c"), "a - b ... c");
    }
}
