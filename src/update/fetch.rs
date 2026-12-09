//! The network half of updating: asking GitHub for the latest release,
//! downloading its exe and signature into the data directory, and checking
//! both before anything is installed. Blocking: call off the UI thread.

use super::github::{self, Offer};
use super::sign::{self, Statement};
use super::version::{self, Version};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Larger than any Dwell exe will be; a bigger download is refused.
pub const MAX_EXE: u64 = 64 * 1024 * 1024;
const MAX_SIG: u64 = 4 * 1024;
const MAX_API: u64 = 2 * 1024 * 1024;
const API_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const FOLDER: &str = "updates";
/// Longer than any download may take (`DOWNLOAD_TIMEOUT`).
const STALE_PART: Duration = Duration::from_secs(60 * 60);

/// Where releases come from. Normal builds always ask GitHub over HTTPS;
/// `test-hooks` builds honour `DWELL_UPDATE_URL` (and then allow plain
/// HTTP, for a local test server).
pub struct Source {
    pub base: String,
    pub allow_http: bool,
}

pub fn source() -> Source {
    #[cfg(feature = "test-hooks")]
    if let Some(base) = std::env::var("DWELL_UPDATE_URL").ok().filter(|base| !base.is_empty()) {
        return Source { base, allow_http: true };
    }
    Source { base: github::API.to_string(), allow_http: false }
}

/// No user, machine or install identifiers: only the app and its version.
pub fn user_agent() -> String {
    format!("Dwell/{}", version::current())
}

fn agent(source: &Source, timeout: Duration) -> ureq::Agent {
    crate::net::agent_config()
        .timeout_global(Some(timeout))
        .user_agent(user_agent())
        // Redirects too (GitHub sends downloads to its CDN).
        .https_only(!source.allow_http)
        .build()
        .into()
}

fn describe(error: ureq::Error) -> String {
    // ureq's messages can quote URLs; GitHub's are public, but keep it short.
    match error {
        ureq::Error::StatusCode(404) => "no published release found (HTTP 404)".into(),
        ureq::Error::StatusCode(403) | ureq::Error::StatusCode(429) => "GitHub is rate-limiting requests; try again later".into(),
        ureq::Error::StatusCode(code) => format!("the server answered HTTP {code}"),
        ureq::Error::Timeout(_) => "the server took too long to answer".into(),
        ureq::Error::HostNotFound => "couldn't reach GitHub (offline?)".into(),
        ureq::Error::BodyExceedsLimit(_) => "the download is larger than allowed".into(),
        ureq::Error::RequireHttpsOnly(_) => "the server tried to send the download over plain HTTP; refused".into(),
        ref error if crate::net::tls_failed(error) => "a secure connection couldn't be made".into(),
        _ => "couldn't reach the update server".into(),
    }
}

#[derive(Debug, PartialEq)]
pub enum CheckError {
    /// No trusted key compiled in: updates can't be verified, so none are offered.
    NotConfigured,
    Failed(String),
}

impl CheckError {
    pub fn message(&self) -> String {
        match self {
            CheckError::NotConfigured => "Updates are not configured in this build.".into(),
            CheckError::Failed(why) => format!("Couldn't check for updates: {why}."),
        }
    }
}

/// The newest release newer than this build, if any.
pub fn check(prerelease: bool) -> Result<Option<Offer>, CheckError> {
    if sign::trusted_keys().is_empty() {
        return Err(CheckError::NotConfigured);
    }
    let source = source();
    let url = github::releases_url(&source.base, prerelease);
    let mut response = agent(&source, API_TIMEOUT)
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2026-03-10")
        .call()
        .map_err(|error| CheckError::Failed(describe(error)))?;
    let text = response.body_mut().with_config().limit(MAX_API).read_to_string().map_err(|error| CheckError::Failed(describe(error)))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| CheckError::Failed("GitHub's answer isn't JSON".into()))?;
    let current = Version::parse(version::current()).ok_or_else(|| CheckError::Failed("this build's version doesn't parse".into()))?;
    github::pick(&json, &current, prerelease).map_err(CheckError::Failed)
}

/// A downloaded, verified update waiting in the data directory.
#[derive(Clone, Debug, PartialEq)]
pub struct Staged {
    pub exe: PathBuf,
    pub sig: PathBuf,
    pub statement: Statement,
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// Downloads the offer's signature, then its exe, checking both. `progress`
/// gets (bytes so far, total).
pub fn download(offer: &Offer, data_dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<Staged, String> {
    let keys = sign::trusted_keys();
    let source = source();
    let agent = agent(&source, DOWNLOAD_TIMEOUT);
    let sig_text = {
        let mut response = agent.get(&offer.sig_url).call().map_err(describe)?;
        response.body_mut().with_config().limit(MAX_SIG).read_to_string().map_err(describe)?
    };
    let statement = sign::verify(&sig_text, &keys)?;
    check_statement(&statement, Some(&offer.version))?;

    let dir = folder(data_dir);
    std::fs::create_dir_all(&dir).map_err(|error| format!("couldn't create {}: {error}", dir.display()))?;
    let name = format!("dwell-{}.exe", statement.version);
    let (exe, sig) = (dir.join(&name), dir.join(format!("{name}.sig")));
    // Already here and intact (the tray and `dwell update install` can both
    // be asked for the same version): nothing to fetch.
    if let Ok(statement) = verify_staged(&exe, &sig) {
        return Ok(Staged { exe, sig, statement });
    }
    // A name of its own: two downloads of one version must not write, check
    // and rename the same file under each other.
    let part = dir.join(format!("{name}.{}.part", std::process::id()));
    let mut response = agent.get(&offer.exe_url).call().map_err(describe)?;
    // One byte over the signed size is already wrong; stop there.
    let mut reader = response.body_mut().with_config().limit(statement.size + 1).reader();
    let mut file = std::fs::File::create(&part).map_err(|error| format!("couldn't write {}: {error}", part.display()))?;
    let mut buffer = vec![0u8; 128 * 1024];
    let mut received = 0u64;
    let result = loop {
        match reader.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(read) => {
                received += read as u64;
                if received > statement.size {
                    break Err("the download is larger than its signature says".to_string());
                }
                if let Err(error) = file.write_all(&buffer[..read]) {
                    break Err(format!("couldn't write {}: {error}", part.display()));
                }
                progress(received, statement.size);
            }
            Err(error) => break Err(format!("the download stopped: {}", error.kind())),
        }
    };
    drop(file);
    let result = result.and_then(|_| {
        let (size, digest) = sign::digest_file(&part)?;
        if size != statement.size || digest != statement.sha256 {
            return Err("the downloaded file doesn't match its signature (tampered with or corrupted); it was deleted".into());
        }
        Ok(())
    });
    if let Err(why) = result {
        let _ = std::fs::remove_file(&part);
        return Err(why);
    }
    // The smoke test runs it from here before it replaces anything.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::write(&sig, &sig_text).map_err(|error| format!("couldn't write {}: {error}", sig.display()))?;
    let _ = std::fs::remove_file(&exe);
    if let Err(error) = std::fs::rename(&part, &exe) {
        let _ = std::fs::remove_file(&part);
        // Another download of the same version finished first and its file
        // is in use; that copy is as good as this one.
        return match verify_staged(&exe, &sig) {
            Ok(statement) => Ok(Staged { exe, sig, statement }),
            Err(_) => Err(format!("couldn't keep the download: {error}")),
        };
    }
    Ok(Staged { exe, sig, statement })
}

/// The statement's version must be newer than this build (no downgrades,
/// no reinstalls) and, when known, the one offered.
pub fn check_statement(statement: &Statement, offered: Option<&Version>) -> Result<Version, String> {
    let signed = Version::parse(&statement.version).ok_or("the signed version doesn't parse")?;
    if offered.is_some_and(|offered| *offered != signed) {
        return Err(format!("the release says {} but its signature is for {}; refused", offered.map(|v| v.to_string()).unwrap_or_default(), signed));
    }
    let current = Version::parse(version::current()).ok_or("this build's version doesn't parse")?;
    if signed <= current {
        return Err(format!("{signed} is not newer than the running {current}; downgrades are refused"));
    }
    if statement.size == 0 || statement.size > MAX_EXE {
        return Err(format!("the signed size ({} bytes) is outside what Dwell accepts", statement.size));
    }
    Ok(signed)
}

/// Checks a staged update again right before installing: the files may
/// have been touched since the download.
pub fn verify_staged(exe: &Path, sig: &Path) -> Result<Statement, String> {
    let text = std::fs::read_to_string(sig).map_err(|error| format!("couldn't read {}: {error}", sig.display()))?;
    let statement = sign::verify(&text, &sign::trusted_keys())?;
    check_statement(&statement, None)?;
    let (size, digest) = sign::digest_file(exe)?;
    if size != statement.size || digest != statement.sha256 {
        return Err("the downloaded update was changed after it was verified; refused".into());
    }
    Ok(statement)
}

/// The newest verified update already in the data directory, if any.
pub fn staged(data_dir: &Path) -> Option<Staged> {
    let entries = std::fs::read_dir(folder(data_dir)).ok()?;
    let mut best: Option<(Version, Staged)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name()?.to_string_lossy().to_string();
        if !(name.starts_with("dwell-") && name.ends_with(".exe")) {
            continue;
        }
        let sig = path.with_file_name(format!("{name}.sig"));
        let Ok(statement) = verify_staged(&path, &sig) else { continue };
        let Some(version) = Version::parse(&statement.version) else { continue };
        if best.as_ref().is_none_or(|(have, _)| version > *have) {
            best = Some((version, Staged { exe: path, sig, statement }));
        }
    }
    best.map(|(_, staged)| staged)
}

/// Removes downloads that are no longer newer than this build.
pub fn prune(data_dir: &Path) {
    let Ok(current) = Version::parse(version::current()).ok_or(()) else { return };
    let Ok(entries) = std::fs::read_dir(folder(data_dir)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let version = name.strip_prefix("dwell-").and_then(|rest| rest.split(".exe").next()).and_then(Version::parse);
        // A fresh .part may be a download running in another process
        // right now (`dwell update install`); only an abandoned one goes.
        let abandoned = name.ends_with(".part") && entry.metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok()).is_none_or(|age| age > STALE_PART);
        if version.is_none_or(|version| version <= current) && !name.ends_with(".part") || abandoned {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Runs the verified new exe once (`version --json`) before it replaces
/// this one, so a build that can't even start is never swapped in.
pub fn smoke_test(exe: &Path, expected: &str) -> Result<(), String> {
    use crate::custom::runner;
    let job = runner::Job {
        program: exe.to_path_buf(),
        args: vec!["version".into(), "--json".into()],
        cwd: exe.parent().unwrap_or(Path::new(".")).to_path_buf(),
        env: runner::base_env(),
        timeout: Duration::from_secs(60),
    };
    let outcome = runner::run(&job);
    let stdout = outcome.result.map_err(|failure| format!("the new version didn't start: {}", failure.describe(&outcome.stderr_tail)))?;
    let json: serde_json::Value = serde_json::from_slice(&stdout).map_err(|_| "the new version didn't answer as expected".to_string())?;
    match json.get("version").and_then(serde_json::Value::as_str) {
        Some(version) if version == expected => Ok(()),
        Some(version) => Err(format!("the new exe says it is {version}, not {expected}; refused")),
        None => Err("the new version didn't say which it is".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downgrades_reinstalls_and_mismatches_are_refused() {
        let statement = |version: &str| Statement { version: version.into(), size: 10, sha256: "0".repeat(64) };
        let current = Version::parse(version::current()).unwrap();
        let newer = Version { major: current.major + 1, minor: 0, patch: 0, pre: vec![] };
        assert!(check_statement(&statement(&newer.to_string()), Some(&newer)).is_ok());
        assert!(check_statement(&statement(version::current()), None).unwrap_err().contains("downgrades are refused"));
        assert!(check_statement(&statement("0.0.1"), None).is_err());
        let other = Version { major: current.major + 2, ..newer.clone() };
        assert!(check_statement(&statement(&other.to_string()), Some(&newer)).unwrap_err().contains("signature is for"));
        let mut huge = statement(&newer.to_string());
        huge.size = MAX_EXE + 1;
        assert!(check_statement(&huge, None).is_err());
    }

    #[test]
    fn the_user_agent_names_only_the_app() {
        assert_eq!(user_agent(), format!("Dwell/{}", version::current()));
    }

    #[test]
    fn a_build_without_keys_says_updates_are_not_configured() {
        if sign::trusted_keys().is_empty() {
            assert_eq!(check(false), Err(CheckError::NotConfigured));
            assert_eq!(CheckError::NotConfigured.message(), "Updates are not configured in this build.");
        }
    }
}
