//! `dwell widget install <repository URL>` and `dwell widget update`.
//!
//! GitHub and GitLab repositories are downloaded as a .tar.gz of one
//! resolved commit over HTTPS, so git needn't be installed; any other https
//! host goes through `git` on PATH, with the user's git configuration,
//! hooks, filters and credential helpers switched off. Either way the
//! download is only read: nothing in it is executed, links and non-text or
//! oversized files are refused, and every path is checked before anything
//! is written. Where a widget came from is kept beside the widgets, in
//! `.dwell-origins\<id>.json`, for `list` and `update`.

use super::fingerprint;
use serde_json::{json, Value as Json};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const MAX_DOWNLOAD: u64 = 25 * 1024 * 1024;
/// Uncompressed bytes read from an archive, files outside the widget's
/// folder included: a cap against gzip bombs.
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
const MAX_FILE: u64 = 1024 * 1024;
const MAX_FILES: usize = fingerprint::MAX_FILES;
const MAX_TOTAL: u64 = fingerprint::MAX_BYTES;
const ORIGINS: &str = ".dwell-origins";
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Forge {
    GitHub,
    GitLab,
    /// Any other https host: through `git`.
    Git,
}

impl Forge {
    fn name(self) -> &'static str {
        match self {
            Forge::GitHub => "github",
            Forge::GitLab => "gitlab",
            Forge::Git => "git",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RepoUrl {
    pub forge: Forge,
    /// `https://host/owner/repo` (no `.git`, no tree/ part).
    pub repo: String,
    /// `owner/repo` (GitLab: `group/subgroup/repo`); empty for `Git`.
    pub project: String,
    /// Branch, tag or commit; `None` is the default branch.
    pub git_ref: Option<String>,
    /// The widget's folder in the repository; "" is the root.
    pub path: String,
}

/// Accepts `https://github.com/o/r`, `.../o/r.git`, `.../o/r/tree/<ref>/<folder>`,
/// the GitLab equivalents (`.../-/tree/<ref>/<folder>`), and any other
/// https repository URL. A branch name with a `/` in it can't be told from
/// a folder in a tree URL: pass it with `--ref` instead.
pub fn parse_url(input: &str, git_ref: Option<&str>, path: Option<&str>) -> Result<RepoUrl, String> {
    let input = input.trim();
    let lower = input.to_ascii_lowercase();
    if lower.starts_with("git@") || lower.starts_with("ssh://") || lower.starts_with("git://") {
        return Err("SSH and git:// addresses aren't supported; use the repository's https:// address".into());
    }
    if lower.starts_with("http://") {
        return Err("plain http:// isn't supported; use the repository's https:// address".into());
    }
    let Some(rest) = input.get("https://".len()..).filter(|_| lower.starts_with("https://")) else {
        return Err(format!("\"{input}\" isn't an https:// repository address"));
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
    let (host, path_part) = rest.split_once('/').unwrap_or((rest, ""));
    if host.is_empty() || host.contains('@') || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == ':') {
        return Err(format!("\"{input}\" has no usable host"));
    }
    let host = host.to_ascii_lowercase();
    let segments: Vec<&str> = path_part.split('/').filter(|segment| !segment.is_empty()).collect();
    let (forge, project, url_ref, url_path) = match host.as_str() {
        "github.com" | "www.github.com" => {
            if segments.len() < 2 {
                return Err("a GitHub address needs an owner and a repository: https://github.com/<owner>/<repo>".into());
            }
            let repo = segments[1].trim_end_matches(".git");
            let (url_ref, url_path) = match segments.get(2) {
                Some(&"tree") if segments.len() >= 4 => (Some(segments[3].to_string()), segments[4..].join("/")),
                Some(&"blob") => return Err("that address is a file; give the folder that holds widget.json (a /tree/ address) or the repository".into()),
                Some(_) => return Err(format!("\"{input}\" isn't a repository or folder address (expected .../<owner>/<repo>/tree/<branch>/<folder>)")),
                None => (None, String::new()),
            };
            (Forge::GitHub, format!("{}/{repo}", segments[0]), url_ref, url_path)
        }
        "gitlab.com" => {
            let dash = segments.iter().position(|segment| *segment == "-");
            let project_segments = &segments[..dash.unwrap_or(segments.len())];
            if project_segments.len() < 2 {
                return Err("a GitLab address needs a group and a project: https://gitlab.com/<group>/<project>".into());
            }
            let mut project: Vec<&str> = project_segments.to_vec();
            if let Some(last) = project.last_mut() {
                *last = last.trim_end_matches(".git");
            }
            let (url_ref, url_path) = match dash {
                Some(at) if segments.get(at + 1) == Some(&"tree") && segments.len() > at + 2 => (Some(segments[at + 2].to_string()), segments[at + 3..].join("/")),
                Some(_) => return Err(format!("\"{input}\" isn't a project or folder address (expected .../-/tree/<branch>/<folder>)")),
                None => (None, String::new()),
            };
            (Forge::GitLab, project.join("/"), url_ref, url_path)
        }
        _ => (Forge::Git, String::new(), None, String::new()),
    };
    let repo = match forge {
        Forge::Git => format!("https://{host}/{}", segments.join("/")),
        _ => format!("https://{host}/{project}"),
    };
    let git_ref = git_ref.map(str::to_string).or(url_ref).filter(|value| !value.trim().is_empty());
    if let Some(value) = &git_ref {
        if value.starts_with('-') || value.chars().any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c)) || value.contains("..") {
            return Err(format!("\"{value}\" isn't a branch, tag or commit name"));
        }
    }
    let path = path.map(str::to_string).unwrap_or(url_path).replace('\\', "/").trim_matches('/').to_string();
    if !path.is_empty() && !super::manifest::is_inside_relative(&path) {
        return Err(format!("--path \"{path}\" must be a folder inside the repository"));
    }
    Ok(RepoUrl { forge, repo, project, git_ref, path })
}

impl RepoUrl {
    /// As a person would write it, for messages and the origin file.
    pub fn display(&self) -> String {
        let mut text = self.repo.clone();
        if !self.path.is_empty() {
            text.push_str(&format!(" (folder {})", self.path));
        }
        if let Some(git_ref) = &self.git_ref {
            text.push_str(&format!(" at {git_ref}"));
        }
        text
    }
}

/// The widget's files from one commit, paths relative to its folder.
pub struct Download {
    pub files: Vec<(PathBuf, Vec<u8>)>,
    pub commit: String,
    /// Folders in the repository that hold a widget.json, when the given
    /// folder has none (for the error message).
    pub candidates: Vec<String>,
}

pub fn download(repo: &RepoUrl) -> Result<Download, String> {
    match repo.forge {
        Forge::GitHub => {
            let agent = agent();
            let wanted = repo.git_ref.clone().unwrap_or_else(|| "HEAD".into());
            let commit = get_text(
                &agent,
                &format!("https://api.github.com/repos/{}/commits/{}", repo.project, super::http::encode_component(&wanted)),
                Some("application/vnd.github.sha"),
                "GitHub",
            )
            .map_err(|why| if why.contains("HTTP 404") || why.contains("HTTP 422") { format!("GitHub has no repository {} with a branch, tag or commit \"{wanted}\" (or it is private)", repo.project) } else { why })?;
            let commit = commit.trim().to_string();
            if commit.len() != 40 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err("GitHub didn't answer with a commit id".into());
            }
            let archive = get_bytes(&agent, &format!("https://codeload.github.com/{}/tar.gz/{commit}", repo.project), "GitHub")?;
            let (files, candidates) = extract(&archive, &repo.path)?;
            Ok(Download { files, commit, candidates })
        }
        Forge::GitLab => {
            let agent = agent();
            let project = super::http::encode_component(&repo.project);
            let api = format!("https://gitlab.com/api/v4/projects/{project}");
            let wanted = match &repo.git_ref {
                Some(git_ref) => git_ref.clone(),
                None => {
                    let info: Json = serde_json::from_str(&get_text(&agent, &api, None, "GitLab")?).map_err(|_| "GitLab's answer about the project isn't JSON".to_string())?;
                    info.get("default_branch").and_then(Json::as_str).ok_or("GitLab didn't say which branch is the default; pass --ref")?.to_string()
                }
            };
            let commit: Json = serde_json::from_str(&get_text(&agent, &format!("{api}/repository/commits/{}", super::http::encode_component(&wanted)), None, "GitLab").map_err(|why| {
                if why.contains("HTTP 404") {
                    format!("GitLab has no project {} with a branch, tag or commit \"{wanted}\" (or it is private)", repo.project)
                } else {
                    why
                }
            })?)
            .map_err(|_| "GitLab's answer about the commit isn't JSON".to_string())?;
            let commit = commit.get("id").and_then(Json::as_str).filter(|id| id.len() == 40).ok_or("GitLab didn't answer with a commit id")?.to_string();
            let archive = get_bytes(&agent, &format!("{api}/repository/archive.tar.gz?sha={commit}"), "GitLab")?;
            let (files, candidates) = extract(&archive, &repo.path)?;
            Ok(Download { files, commit, candidates })
        }
        // Tests install from local repositories; real use is https only.
        Forge::Git => git_download(&repo.repo, repo.git_ref.as_deref(), &repo.path, cfg!(test)),
    }
}

fn agent() -> ureq::Agent {
    crate::net::agent_config()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .https_only(true)
        .user_agent("Dwell (widget install)")
        .build()
        .into()
}

fn get_bytes(agent: &ureq::Agent, url: &str, who: &str) -> Result<Vec<u8>, String> {
    get(agent, url, None, who, MAX_DOWNLOAD)
}

fn get_text(agent: &ureq::Agent, url: &str, accept: Option<&str>, who: &str) -> Result<String, String> {
    String::from_utf8(get(agent, url, accept, who, 1024 * 1024)?).map_err(|_| format!("{who}'s answer isn't text"))
}

fn get(agent: &ureq::Agent, url: &str, accept: Option<&str>, who: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut request = agent.get(url);
    if let Some(accept) = accept {
        request = request.header("Accept", accept);
    }
    let mut response = request.call().map_err(|error| match error {
        ureq::Error::Timeout(_) => format!("{who} didn't answer in time"),
        ureq::Error::HostNotFound => format!("couldn't find {who}'s server; check the network connection"),
        _ => format!("couldn't reach {who}"),
    })?;
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(limit).read_to_vec().map_err(|error| match error {
        ureq::Error::BodyExceedsLimit(_) => format!("the download from {who} is larger than {} MB; a widget repository should be small", limit / 1024 / 1024),
        _ => format!("the download from {who} broke off"),
    })?;
    match status {
        200..=299 => Ok(body),
        403 | 429 => Err(format!("{who} refused the request (HTTP {status}), probably its rate limit for downloads without an account; try again later")),
        _ => Err(format!("{who} answered HTTP {status}")),
    }
}

/// Reads a .tar.gz of a repository (one top-level folder, as GitHub and
/// GitLab make them) and returns the files under `folder`. Refuses links,
/// device files, unsafe or Windows-reserved names, binary and oversized
/// files, and too many or too large files in total.
pub fn extract(archive: &[u8], folder: &str) -> Result<(Vec<(PathBuf, Vec<u8>)>, Vec<String>), String> {
    let gz = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(gz.take(MAX_UNPACKED));
    let entries = tar.entries().map_err(|_| "the download isn't a .tar.gz archive".to_string())?;
    let folder: Vec<String> = folder.split('/').filter(|part| !part.is_empty()).map(str::to_string).collect();
    let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut candidates = Vec::new();
    let mut total = 0u64;
    for entry in entries {
        let mut entry = entry.map_err(|_| "the archive is damaged (or larger than Dwell reads)".to_string())?;
        let kind = entry.header().entry_type();
        if matches!(kind, tar::EntryType::XGlobalHeader | tar::EntryType::XHeader | tar::EntryType::GNULongName | tar::EntryType::GNULongLink) {
            continue;
        }
        let raw = entry.path().map_err(|_| "the archive has a file name that isn't valid".to_string())?.into_owned();
        let parts = safe_parts(&raw)?;
        // The archive's own top folder ("repo-<commit>/").
        let Some((_, inside)) = parts.split_first() else {
            continue;
        };
        if inside.last().is_some_and(|name| name == "widget.json") && kind.is_file() {
            candidates.push(inside[..inside.len() - 1].join("/"));
        }
        if inside.len() <= folder.len() || inside[..folder.len()] != folder[..] {
            continue;
        }
        let relative: Vec<String> = inside[folder.len()..].to_vec();
        let shown = relative.join("/");
        if !relative.iter().all(|name| safe_name(name)) {
            return Err(format!("the widget has a file name Windows can't hold safely: {shown}"));
        }
        match kind {
            tar::EntryType::Directory => continue,
            tar::EntryType::Regular | tar::EntryType::Continuous => {}
            tar::EntryType::Symlink | tar::EntryType::Link => return Err(format!("{shown} is a link; Dwell doesn't install widgets with links")),
            _ => return Err(format!("{shown} isn't a regular file; Dwell doesn't install it")),
        }
        if entry.size() > MAX_FILE {
            return Err(format!("{shown} is {} KB; widget files must be text files under {} KB", entry.size() / 1024, MAX_FILE / 1024));
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|_| "the archive is damaged (or larger than Dwell reads)".to_string())?;
        check_text(&shown, &bytes)?;
        total += bytes.len() as u64;
        if total > MAX_TOTAL {
            return Err(format!("the widget's folder holds more than {} MB", MAX_TOTAL / 1024 / 1024));
        }
        add_file(&mut files, relative, bytes)?;
    }
    Ok((files, candidates))
}

fn add_file(files: &mut Vec<(PathBuf, Vec<u8>)>, relative: Vec<String>, bytes: Vec<u8>) -> Result<(), String> {
    let path: PathBuf = relative.iter().collect();
    let lower = path.to_string_lossy().to_lowercase();
    // Windows can't hold two names that differ only in case.
    if files.iter().any(|(existing, _)| existing.to_string_lossy().to_lowercase() == lower) {
        return Err(format!("{} appears twice (names differ only in case)", relative.join("/")));
    }
    if files.len() >= MAX_FILES {
        return Err(format!("the widget's folder holds more than {MAX_FILES} files"));
    }
    files.push((path, bytes));
    Ok(())
}

/// A path from an archive as plain names, or why it is unsafe: `..`,
/// absolute paths, drive letters. (Names are checked with `safe_name`
/// once it is known they belong to the widget.)
fn safe_parts(path: &Path) -> Result<Vec<String>, String> {
    let text = path.to_string_lossy();
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_str().ok_or_else(|| format!("the archive has a file name that isn't valid: {text}"))?;
                parts.push(name.to_string());
            }
            Component::CurDir => {}
            _ => return Err(format!("the archive has a path that leads outside its folder: {text}")),
        }
    }
    Ok(parts)
}

fn safe_name(name: &str) -> bool {
    const RESERVED: &[&str] = &["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9"];
    let stem = name.split('.').next().unwrap_or("").to_ascii_lowercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.chars().any(|c| c.is_control() || "<>:\"|?*\\/".contains(c))
        && !RESERVED.contains(&stem.as_str())
}

/// Widget files are UTF-8 text: no NUL bytes, valid UTF-8 (a BOM is fine).
fn check_text(shown: &str, bytes: &[u8]) -> Result<(), String> {
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if body.contains(&0) || std::str::from_utf8(body).is_err() {
        return Err(format!("{shown} isn't a UTF-8 text file; Dwell installs only text files (SVG images are text, PNG and programs aren't)"));
    }
    Ok(())
}

/// Fetches with `git`, for hosts Dwell doesn't download from itself.
/// `allow_file` lets tests use a local repository.
pub fn git_download(url: &str, git_ref: Option<&str>, folder: &str, allow_file: bool) -> Result<Download, String> {
    let git = super::runner::resolve_program("git", &std::env::temp_dir()).map_err(|_| {
        "Dwell downloads GitHub and GitLab repositories itself; for other hosts it needs git (https://git-scm.com) on PATH. Or clone the repository yourself and run `dwell widget install <folder>`.".to_string()
    })?;
    let work = std::env::temp_dir().join(format!("dwell-git-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_nanos())));
    std::fs::create_dir_all(&work).map_err(|error| format!("couldn't create a temporary folder: {error}"))?;
    let result = git_into(&git, &work, url, git_ref, folder, allow_file);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn git_into(git: &Path, work: &Path, url: &str, git_ref: Option<&str>, folder: &str, allow_file: bool) -> Result<Download, String> {
    let checkout = work.join("repo");
    // An empty global config: no hooks path, filters, credential helpers or
    // aliases of the user's take part.
    let empty_config = work.join("empty.gitconfig");
    std::fs::write(&empty_config, "").map_err(|error| format!("couldn't prepare git: {error}"))?;
    let mut env = super::runner::base_env();
    env.extend([
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), empty_config.display().to_string()),
        ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
        ("GCM_INTERACTIVE".to_string(), "never".to_string()),
        ("GIT_LFS_SKIP_SMUDGE".to_string(), "1".to_string()),
    ]);
    let mut safety = vec!["-c", "protocol.allow=never", "-c", "protocol.https.allow=always", "-c", "core.symlinks=false", "-c", "credential.helper=", "-c", "submodule.recurse=false"];
    if allow_file {
        safety.extend(["-c", "protocol.file.allow=always"]);
    }
    let run = |args: Vec<String>| -> Result<String, String> {
        let job = super::runner::Job { program: git.to_path_buf(), args, cwd: work.to_path_buf(), env: env.clone(), timeout: GIT_TIMEOUT };
        let outcome = super::runner::run(&job);
        match outcome.result {
            Ok(stdout) => Ok(String::from_utf8_lossy(&stdout).to_string()),
            Err(failure) => Err(format!("git failed: {}", failure.describe(&outcome.stderr_tail))),
        }
    };
    let with = |extra: &[&str]| -> Vec<String> {
        let mut args: Vec<String> = safety.iter().map(|arg| arg.to_string()).collect();
        args.extend(["-C".to_string(), checkout.display().to_string()]);
        args.extend(extra.iter().map(|arg| arg.to_string()));
        args
    };
    run(vec!["init".into(), "-q".into(), "--template=".into(), checkout.display().to_string()])?;
    run(with(&["fetch", "-q", "--depth", "1", "--no-tags", "--", url, git_ref.unwrap_or("HEAD")])).map_err(|why| format!("{why}\n(check the address and --ref; private repositories aren't supported)"))?;
    let commit = run(with(&["rev-parse", "FETCH_HEAD"]))?.trim().to_string();
    // Links and submodules are refused before anything is checked out.
    let tree = run(with(&["ls-tree", "-r", "--full-tree", "FETCH_HEAD"]))?;
    let mut candidates = Vec::new();
    let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
    for line in tree.lines() {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        if path.ends_with("widget.json") && (path == "widget.json" || path.ends_with("/widget.json")) {
            candidates.push(path.trim_end_matches("widget.json").trim_end_matches('/').to_string());
        }
        if !path.starts_with(&prefix) {
            continue;
        }
        let mode = meta.split(' ').next().unwrap_or("");
        if mode == "120000" {
            return Err(format!("{} is a link; Dwell doesn't install widgets with links", &path[prefix.len()..]));
        }
        if mode == "160000" {
            return Err(format!("{} is a git submodule; Dwell doesn't install those", &path[prefix.len()..]));
        }
    }
    run(with(&["checkout", "-q", "FETCH_HEAD"]))?;
    let root = if folder.is_empty() { checkout.clone() } else { checkout.join(folder) };
    let mut files = Vec::new();
    let mut total = 0u64;
    if root.is_dir() {
        collect(&root, &root, &mut files, &mut total)?;
    }
    Ok(Download { files, commit, candidates })
}

fn collect(root: &Path, dir: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>, total: &mut u64) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("couldn't read the checkout: {error}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if dir == root && entry.file_name() == ".git" {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        let parts = safe_parts(&relative)?;
        let shown = parts.join("/");
        if !parts.iter().all(|name| safe_name(name)) {
            return Err(format!("the widget has a file name Windows can't hold safely: {shown}"));
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|error| format!("couldn't read {shown}: {error}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{shown} is a link; Dwell doesn't install widgets with links"));
        }
        if meta.is_dir() {
            collect(root, &path, files, total)?;
            continue;
        }
        if meta.len() > MAX_FILE {
            return Err(format!("{shown} is {} KB; widget files must be text files under {} KB", meta.len() / 1024, MAX_FILE / 1024));
        }
        let bytes = std::fs::read(&path).map_err(|error| format!("couldn't read {shown}: {error}"))?;
        check_text(&shown, &bytes)?;
        *total += bytes.len() as u64;
        if *total > MAX_TOTAL {
            return Err(format!("the widget's folder holds more than {} MB", MAX_TOTAL / 1024 / 1024));
        }
        add_file(files, parts, bytes)?;
    }
    Ok(())
}

/// Writes downloaded files into a new folder.
pub fn write_files(dir: &Path, files: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    for (relative, bytes) in files {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| format!("couldn't create {}: {error}", parent.display()))?;
        }
        std::fs::write(&path, bytes).map_err(|error| format!("couldn't write {}: {error}", path.display()))?;
    }
    Ok(())
}

/// Where an installed widget came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    pub source: String,
    pub forge: String,
    pub git_ref: Option<String>,
    pub path: String,
    pub commit: String,
    pub installed_at: String,
}

impl Origin {
    pub fn new(repo: &RepoUrl, commit: &str) -> Origin {
        Origin {
            source: repo.repo.clone(),
            forge: repo.forge.name().to_string(),
            git_ref: repo.git_ref.clone(),
            path: repo.path.clone(),
            commit: commit.to_string(),
            installed_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        }
    }

    fn file(root: &Path, id: &str) -> PathBuf {
        root.join(ORIGINS).join(format!("{id}.json"))
    }

    pub fn read(root: &Path, id: &str) -> Option<Origin> {
        let json: Json = serde_json::from_str(&std::fs::read_to_string(Origin::file(root, id)).ok()?).ok()?;
        let text = |key: &str| json.get(key).and_then(Json::as_str).map(str::to_string);
        Some(Origin {
            source: text("source")?,
            forge: text("forge").unwrap_or_else(|| "git".into()),
            git_ref: text("ref"),
            path: text("path").unwrap_or_default(),
            commit: text("commit").unwrap_or_default(),
            installed_at: text("installedAt").unwrap_or_default(),
        })
    }

    pub fn write(&self, root: &Path, id: &str) -> Result<(), String> {
        let path = Origin::file(root, id);
        std::fs::create_dir_all(root.join(ORIGINS)).map_err(|error| format!("couldn't create {}: {error}", root.join(ORIGINS).display()))?;
        std::fs::write(&path, serde_json::to_string_pretty(&self.to_json()).unwrap_or_default()).map_err(|error| format!("couldn't write {}: {error}", path.display()))
    }

    pub fn remove(root: &Path, id: &str) {
        let _ = std::fs::remove_file(Origin::file(root, id));
    }

    pub fn to_json(&self) -> Json {
        json!({ "source": self.source, "forge": self.forge, "ref": self.git_ref, "path": self.path, "commit": self.commit, "installedAt": self.installed_at })
    }

    /// The address to download again.
    pub fn repo_url(&self, git_ref: Option<&str>) -> Result<RepoUrl, String> {
        parse_url(&self.source, git_ref.or(self.git_ref.as_deref()), Some(&self.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_addresses_parse() {
        let parsed = parse_url("https://github.com/Owner/Repo.git", None, None).unwrap();
        assert_eq!((parsed.forge, parsed.project.as_str(), parsed.repo.as_str(), parsed.git_ref.clone(), parsed.path.as_str()), (Forge::GitHub, "Owner/Repo", "https://github.com/Owner/Repo", None, ""));
        let tree = parse_url("https://github.com/o/r/tree/v1.2/widgets/hn/", None, None).unwrap();
        assert_eq!((tree.git_ref.as_deref(), tree.path.as_str()), (Some("v1.2"), "widgets/hn"));
        let overridden = parse_url("https://github.com/o/r/tree/main/a", Some("feature/x"), Some("b\\c")).unwrap();
        assert_eq!((overridden.git_ref.as_deref(), overridden.path.as_str()), (Some("feature/x"), "b/c"));
        let lab = parse_url("https://gitlab.com/group/sub/proj/-/tree/main/w", None, None).unwrap();
        assert_eq!((lab.forge, lab.project.as_str(), lab.git_ref.as_deref(), lab.path.as_str()), (Forge::GitLab, "group/sub/proj", Some("main"), "w"));
        let other = parse_url("https://codeberg.org/o/r.git", None, Some("w")).unwrap();
        assert_eq!((other.forge, other.repo.as_str()), (Forge::Git, "https://codeberg.org/o/r.git"));
        for bad in ["git@github.com:o/r.git", "http://github.com/o/r", "C:\\widgets\\x", "https://github.com/o", "https://github.com/o/r/blob/main/widget.json"] {
            assert!(parse_url(bad, None, None).is_err(), "{bad}");
        }
        assert!(parse_url("https://github.com/o/r", Some("--upload-pack=x"), None).is_err());
        assert!(parse_url("https://github.com/o/r", None, Some("../x")).is_err());
    }

    fn tar_gz(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        build(&mut builder);
        let tar = builder.into_inner().unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut encoder, &tar).unwrap();
        encoder.finish().unwrap()
    }

    fn file(builder: &mut tar::Builder<Vec<u8>>, path: &str, bytes: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        // set_path refuses `..`; write the raw name to test what a hostile archive holds.
        let name = &mut header.as_old_mut().name;
        name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        builder.append(&header, bytes).unwrap();
    }

    #[test]
    fn archives_yield_the_widget_folder_only() {
        let archive = tar_gz(|builder| {
            file(builder, "repo-abc/README.md", b"# hi");
            file(builder, "repo-abc/widgets/hn/widget.json", b"{}");
            file(builder, "repo-abc/widgets/hn/ui/row.slint", b"// row");
            file(builder, "repo-abc/widgets/other/widget.json", b"{}");
        });
        let (files, candidates) = extract(&archive, "widgets/hn").unwrap();
        let names: Vec<String> = files.iter().map(|(path, _)| path.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, ["widget.json", "ui/row.slint"]);
        assert_eq!(candidates, ["widgets/hn", "widgets/other"]);
        let (root, _) = extract(&archive, "").unwrap();
        assert_eq!(root.len(), 4);
    }

    #[test]
    fn hostile_archives_are_refused() {
        let refuse = |build: &dyn Fn(&mut tar::Builder<Vec<u8>>)| extract(&tar_gz(|builder| build(builder)), "").err().unwrap_or_default();
        assert!(refuse(&|b| file(b, "repo/../../evil.ps1", b"x")).contains("outside its folder"));
        assert!(refuse(&|b| file(b, "/abs/evil.ps1", b"x")).contains("outside its folder"));
        assert!(refuse(&|b| file(b, "repo/CON.txt", b"x")).contains("Windows can't hold"));
        assert!(refuse(&|b| file(b, "repo/tool.exe", b"MZ\x90\x00\x03")).contains("isn't a UTF-8 text file"));
        assert!(refuse(&|b| file(b, "repo/big.json", &vec![b'a'; (MAX_FILE + 1) as usize])).contains("under 1024 KB"));
        assert!(refuse(&|b| {
            file(b, "repo/a.txt", b"1");
            file(b, "repo/A.TXT", b"2");
        })
        .contains("differ only in case"));
        let link = refuse(&|b| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            b.append_link(&mut header, "repo/data.ps1", "C:/Windows/System32/x").unwrap();
        });
        assert!(link.contains("is a link"), "{link}");
        let many = refuse(&|b| {
            for index in 0..=MAX_FILES {
                file(b, &format!("repo/f{index}.txt"), b"x");
            }
        });
        assert!(many.contains("more than 400 files"), "{many}");
        assert!(extract(b"not an archive", "").is_err());
    }

    #[test]
    fn origins_round_trip() {
        let root = std::env::temp_dir().join(format!("dwell-origin-{}", std::process::id()));
        let repo = parse_url("https://github.com/o/r/tree/main/w", None, None).unwrap();
        let origin = Origin::new(&repo, "0123456789012345678901234567890123456789");
        origin.write(&root, "my-widget").unwrap();
        assert_eq!(Origin::read(&root, "my-widget").unwrap(), origin);
        assert_eq!(origin.repo_url(None).unwrap(), repo);
        assert_eq!(origin.repo_url(Some("v2")).unwrap().git_ref.as_deref(), Some("v2"));
        Origin::remove(&root, "my-widget");
        assert!(Origin::read(&root, "my-widget").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    /// A local repository through the git path (skipped without git).
    #[test]
    fn git_downloads_a_folder_and_refuses_links() {
        let Ok(git) = super::super::runner::resolve_program("git", &std::env::temp_dir()) else {
            eprintln!("git not on PATH; skipped");
            return;
        };
        let repo = std::env::temp_dir().join(format!("dwell-git-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(repo.join("widgets").join("w")).unwrap();
        std::fs::write(repo.join("widgets").join("w").join("widget.json"), "{}").unwrap();
        std::fs::write(repo.join("README.md"), "x").unwrap();
        let git_run = |args: &[&str]| {
            let status = std::process::Command::new(&git)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.autocrlf=false"])
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git_run(&["init", "-q", "-b", "main"]);
        git_run(&["add", "."]);
        git_run(&["commit", "-q", "-m", "one"]);
        let url = repo.display().to_string();
        let download = git_download(&url, Some("main"), "widgets/w", true).unwrap();
        assert_eq!(download.files.len(), 1);
        assert_eq!(download.commit.len(), 40);
        assert_eq!(download.candidates, ["widgets/w"]);
        // A symlink committed into the folder is refused, though checked out as text.
        let blob = std::process::Command::new(&git).args(["rev-parse", "HEAD:README.md"]).current_dir(&repo).output().unwrap();
        let blob = String::from_utf8(blob.stdout).unwrap();
        git_run(&["update-index", "--add", "--cacheinfo", format!("120000,{},widgets/w/link", blob.trim()).as_str()]);
        git_run(&["commit", "-q", "-m", "link"]);
        let refused = git_download(&url, None, "widgets/w", true).err().unwrap();
        assert!(refused.contains("is a link"), "{refused}");
        let _ = std::fs::remove_dir_all(repo);
    }
}
