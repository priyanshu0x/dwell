//! Replacing the running exe, and putting the old one back.
//!
//! Windows won't overwrite or delete a running exe, but it will rename one.
//! So: copy the verified new exe next to the current one (`dwell.new.exe`),
//! rename the current one to `dwell.previous.exe`, rename the new one into
//! place. The previous version stays for rollback; older leftovers are
//! removed at the next start. update-install.json in the data directory
//! records the swap so the supervisor can run the new version on trial and
//! roll back if it doesn't start.

use super::sign;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const RECORD_FILE: &str = "update-install.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// Swapped in; not yet seen running for long enough.
    #[default]
    Trial,
    Confirmed,
    RolledBack,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub phase: Phase,
    pub from: String,
    pub to: String,
    pub exe: PathBuf,
    pub previous: PathBuf,
    pub at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The user has been told how it went.
    pub announced: bool,
}

pub fn record_path(data_dir: &Path) -> PathBuf {
    data_dir.join(RECORD_FILE)
}

pub fn load(data_dir: &Path) -> Option<Record> {
    std::fs::read_to_string(record_path(data_dir)).ok().and_then(|text| serde_json::from_str(&text).ok())
}

pub fn save(data_dir: &Path, record: &Record) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(record).map_err(std::io::Error::other)?;
    crate::settings::store::write_atomic(&record_path(data_dir), &text)
}

/// `.exe` where programs have one: the neighbours of `dwell.exe` are
/// `dwell.previous.exe` and so on, those of `dwell` are `dwell.previous`.
const EXT: &str = if cfg!(windows) { ".exe" } else { "" };

/// The files around one exe: `dwell.exe`, `dwell.previous.exe`, ...
#[derive(Clone, Debug, PartialEq)]
pub struct Files {
    pub exe: PathBuf,
    pub new: PathBuf,
    pub previous: PathBuf,
    pub failed: PathBuf,
}

impl Files {
    pub fn of(exe: &Path) -> Files {
        let dir = exe.parent().unwrap_or(Path::new("."));
        let stem = Files::stem(exe).unwrap_or_else(|| "dwell".into());
        Files {
            exe: exe.to_path_buf(),
            new: dir.join(format!("{stem}.new{EXT}")),
            previous: dir.join(format!("{stem}.previous{EXT}")),
            failed: dir.join(format!("{stem}.failed{EXT}")),
        }
    }

    /// The name the side files are built on. Without an extension to keep,
    /// a dot is part of the name: "dwell-0.2.0-linux-x64" is not
    /// "dwell-0.2" plus an extension.
    fn stem(exe: &Path) -> Option<String> {
        let stem = if EXT.is_empty() { exe.file_name() } else { exe.file_stem() };
        stem.map(|stem| stem.to_string_lossy().to_string())
    }

    fn aside(&self) -> PathBuf {
        let dir = self.exe.parent().unwrap_or(Path::new("."));
        let stem = Files::stem(&self.exe).unwrap_or_default();
        dir.join(format!("{stem}.old-{}-{}{EXT}", std::process::id(), crate::recovery::now_unix()))
    }

    /// Clears `path`: deleted, or (if it is a running exe, which can't be
    /// deleted) renamed aside for a later cleanup.
    fn clear(&self, path: &Path) -> std::io::Result<()> {
        if !path.exists() {
            return Ok(());
        }
        if std::fs::remove_file(path).is_ok() {
            return Ok(());
        }
        std::fs::rename(path, self.aside())
    }
}

#[derive(Debug, PartialEq)]
pub enum SwapError {
    /// The exe's folder can't be written: (folder, OS error).
    NotWritable(PathBuf, String),
    Failed(String),
}

impl SwapError {
    /// For the tray and the dashboard: what happened and the fix.
    pub fn explain(&self) -> String {
        match self {
            #[cfg(not(windows))]
            SwapError::NotWritable(dir, error) => format!(
                "Dwell can't replace itself in {} ({error}). The folder isn't yours to write (/usr/bin, /opt and the like, or a package manager's): move the dwell program to a folder of your own, such as ~/.local/bin, and start it from there; or update it the way it was installed.",
                dir.display()
            ),
            #[cfg(windows)]
            SwapError::NotWritable(dir, error) => format!(
                "Dwell can't replace itself in {} ({error}). Either the folder isn't yours to write (Program Files and the like): move dwell.exe to a folder of your own, such as %LOCALAPPDATA%\\Programs\\Dwell, and start it from there; or Windows Security's Controlled folder access blocked it: allow dwell.exe under Ransomware protection > Allow an app.",
                dir.display()
            ),
            SwapError::Failed(why) => why.clone(),
        }
    }
}

/// Can files be created and renamed in the exe's folder?
pub fn check_writable(dir: &Path) -> Result<(), SwapError> {
    let probe = dir.join(format!(".dwell-write-test-{}", std::process::id()));
    let result = std::fs::write(&probe, b"x").and_then(|_| std::fs::rename(&probe, probe.with_extension("renamed")));
    let _ = std::fs::remove_file(&probe);
    let _ = std::fs::remove_file(probe.with_extension("renamed"));
    result.map_err(|error| SwapError::NotWritable(dir.to_path_buf(), error.to_string()))
}

/// Puts `staged` (already verified, SHA-256 `sha256`) in place of `exe`.
pub fn swap(staged: &Path, sha256: &str, exe: &Path) -> Result<Files, SwapError> {
    let files = Files::of(exe);
    let dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
    check_writable(&dir)?;
    let not_writable = |error: std::io::Error| SwapError::NotWritable(dir.clone(), error.to_string());
    files.clear(&files.new).map_err(not_writable)?;
    std::fs::copy(staged, &files.new).map_err(not_writable)?;
    // The copy is what will run: check it, not just the download.
    match sign::digest_file(&files.new) {
        Ok((_, digest)) if digest == sha256 => {}
        Ok(_) => {
            let _ = std::fs::remove_file(&files.new);
            return Err(SwapError::Failed("the copied update doesn't match its signature; nothing was changed".into()));
        }
        Err(why) => {
            let _ = std::fs::remove_file(&files.new);
            return Err(SwapError::Failed(why));
        }
    }
    // A download has no execute bit; the program it replaces had one.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&files.new, std::fs::Permissions::from_mode(0o755)).map_err(not_writable)?;
    }
    files.clear(&files.previous).map_err(not_writable)?;
    if let Err(error) = std::fs::rename(exe, &files.previous) {
        let _ = std::fs::remove_file(&files.new);
        return Err(not_writable(error));
    }
    if let Err(error) = std::fs::rename(&files.new, exe) {
        let _ = std::fs::rename(&files.previous, exe);
        let _ = std::fs::remove_file(&files.new);
        return Err(not_writable(error));
    }
    Ok(files)
}

/// Puts the previous exe back; the failed one is kept as `dwell.failed.exe`
/// until the next start.
pub fn rollback(record: &Record) -> Result<(), String> {
    let files = Files::of(&record.exe);
    if !record.previous.is_file() {
        return Err(format!("the previous version ({}) is gone", record.previous.display()));
    }
    files.clear(&files.failed).map_err(|error| format!("couldn't clear {}: {error}", files.failed.display()))?;
    if record.exe.exists() {
        std::fs::rename(&record.exe, &files.failed).map_err(|error| format!("couldn't move the failed version aside: {error}"))?;
    }
    if let Err(error) = std::fs::rename(&record.previous, &record.exe) {
        let _ = std::fs::rename(&files.failed, &record.exe);
        return Err(format!("couldn't put the previous version back: {error}"));
    }
    Ok(())
}

/// Removes what earlier updates left: a failed version, a half-done copy,
/// renamed-aside exes no longer running. Keeps `dwell.previous.exe`.
pub fn cleanup(exe: &Path) {
    let files = Files::of(exe);
    let _ = std::fs::remove_file(&files.failed);
    let _ = std::fs::remove_file(&files.new);
    let Some(stem) = Files::stem(exe) else { return };
    let prefix = format!("{stem}.old-");
    let Some(dir) = exe.parent() else { return };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(&prefix)).and_then(|name| name.strip_suffix(EXT)) else {
            continue;
        };
        let Some((pid, time)) = suffix.split_once('-') else { continue };
        if let (Ok(pid), Ok(time)) = (pid.parse::<u32>(), time.parse::<u64>()) {
            if suffix != format!("{pid}-{time}") {
                continue;
            }
            // Fails while an older supervisor still runs from it.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwell-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn staged(dir: &Path, text: &str) -> (PathBuf, String) {
        let path = dir.join("staged.bin");
        std::fs::write(&path, text).unwrap();
        let (_, sha) = sign::digest_file(&path).unwrap();
        (path, sha)
    }

    #[test]
    fn cleanup_only_removes_generated_asides_for_this_exact_binary() {
        let dir = folder("cleanup");
        let exe = dir.join(format!("dwell-0.2.0-linux-x64{EXT}"));
        let aside = Files::of(&exe).aside();
        let keep = ["dwell-0.2.old-123-456", "dwell-0.2.0-linux-x64.old-notes.txt", "dwell-0.2.0-linux-x64.old-1-2-more"];
        std::fs::write(&aside, "").unwrap();
        for name in keep {
            std::fs::write(dir.join(format!("{name}{EXT}")), "").unwrap();
        }
        cleanup(&exe);
        assert!(!aside.exists());
        for name in keep {
            assert!(dir.join(format!("{name}{EXT}")).exists());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn swap_keeps_the_previous_version_and_rollback_restores_it() {
        let dir = folder("swap");
        let exe = dir.join("dwell.exe");
        std::fs::write(&exe, "v1").unwrap();
        let (new, sha) = staged(&dir, "v2");
        let files = swap(&new, &sha, &exe).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
        assert_eq!(std::fs::read_to_string(&files.previous).unwrap(), "v1");
        assert!(!files.new.exists());

        let record = Record { exe: exe.clone(), previous: files.previous.clone(), ..Record::default() };
        rollback(&record).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v1");
        assert_eq!(std::fs::read_to_string(&files.failed).unwrap(), "v2");
        cleanup(&exe);
        assert!(!files.failed.exists() && exe.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_second_update_replaces_the_previous_version() {
        let dir = folder("twice");
        let exe = dir.join("dwell.exe");
        std::fs::write(&exe, "v1").unwrap();
        let (new, sha) = staged(&dir, "v2");
        swap(&new, &sha, &exe).unwrap();
        let (new, sha) = staged(&dir, "v3");
        let files = swap(&new, &sha, &exe).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v3");
        assert_eq!(std::fs::read_to_string(&files.previous).unwrap(), "v2");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_wrong_copy_changes_nothing() {
        let dir = folder("wrong");
        let exe = dir.join("dwell.exe");
        std::fs::write(&exe, "v1").unwrap();
        let (new, _) = staged(&dir, "v2");
        let error = swap(&new, &"0".repeat(64), &exe).unwrap_err();
        assert!(matches!(error, SwapError::Failed(_)));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v1");
        assert!(!Files::of(&exe).previous.exists() && !Files::of(&exe).new.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unwritable_folder_says_how_to_fix_it() {
        let error = check_writable(Path::new(if cfg!(windows) { "Z:\\no\\such\\folder" } else { "/no/such/folder" })).unwrap_err();
        let text = error.explain();
        #[cfg(not(windows))]
        assert!(text.contains("~/.local/bin") && text.contains("/no/such/folder"), "{text}");
        #[cfg(windows)]
        assert!(text.contains("%LOCALAPPDATA%\\Programs\\Dwell") && text.contains("Controlled folder access"), "{text}");
    }

    #[test]
    #[cfg(not(windows))]
    fn files_follow_the_exe_name() {
        let files = Files::of(Path::new("/apps/dwell-0.2.0-linux-x64"));
        assert_eq!(files.previous, PathBuf::from("/apps/dwell-0.2.0-linux-x64.previous"));
        assert_eq!(files.failed, PathBuf::from("/apps/dwell-0.2.0-linux-x64.failed"));
    }

    #[test]
    #[cfg(windows)]
    fn files_follow_the_exe_name() {
        let files = Files::of(Path::new("C:\\apps\\Dwell.exe"));
        assert_eq!(files.previous, PathBuf::from("C:\\apps\\Dwell.previous.exe"));
        assert_eq!(files.failed, PathBuf::from("C:\\apps\\Dwell.failed.exe"));
    }
}
