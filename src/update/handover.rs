//! A newer dwell.exe opened by hand while an older Dwell runs (someone
//! downloaded a release and double-clicked it). The exe is the app, not an
//! installer, so until this existed the launch only showed the old
//! dashboard. Now the older copy is asked to update itself: its own
//! `dwell update install` downloads the release, checks the signature and
//! hands it to its daemon. This file is never copied over anything: it
//! carries no signature, and the older copy trusts only signed releases.

use super::version::{self, Version};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The older copy's answer, when it has a newer release to install.
fn ask(exe: &Path, args: &[&str]) -> Option<Json> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new(exe).args(args).stdin(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).output().ok()?;
    serde_json::from_slice(&output.stdout).ok()
}

fn candidates() -> Vec<PathBuf> {
    // A test daemon runs beside the owner's real Dwell; looking at process
    // names would find that one.
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("DWELL_TEST_INSTANCE").is_some() {
        return std::env::var_os("DWELL_TEST_RUNNING_EXE").map(PathBuf::from).into_iter().collect();
    }
    crate::win::running_dwell_exes()
}

/// The running copy that is older than this one: (exe, its version).
fn older_running() -> Option<(PathBuf, Version)> {
    let ours = Version::parse(version::current())?;
    candidates().into_iter().find_map(|exe| {
        let answer = ask(&exe, &["version", "--json"])?;
        let theirs = Version::parse(answer.get("version")?.as_str()?)?;
        (theirs < ours).then_some((exe, theirs))
    })
}

fn tell(text: &str, problem: bool) {
    #[cfg(feature = "test-hooks")]
    if let Some(log) = std::env::var_os("DWELL_TEST_HANDOVER_LOG") {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(file, "{}", text.replace('\n', " "));
        }
        return;
    }
    crate::win::plain_box("Dwell", text, problem);
}

/// True when the launch was dealt with here; false leaves it to the usual
/// "show the dashboard".
pub fn run() -> bool {
    let Some((exe, theirs)) = older_running() else {
        return false;
    };
    // Its own check decides: what it can install is the newest signed
    // release, which need not be this file's version.
    let offered = ask(&exe, &["update", "check", "--json"]).filter(|answer| answer["available"] == true).and_then(|answer| answer["version"].as_str().map(str::to_string));
    let Some(offered) = offered else {
        return false;
    };
    let exe_for_thread = exe.clone();
    let install = std::thread::spawn(move || ask(&exe_for_thread, &["update", "install", "--json"]));
    tell(
        &format!(
            "Dwell {theirs} is already running, so this copy was not started.\n\nThe running Dwell is updating itself to {offered} now: it downloads the release, checks its signature and restarts once the dashboard is hidden. That takes a minute or two.\n\nThis downloaded file is not needed for that; you can delete it."
        ),
        false,
    );
    let answer = install.join().ok().flatten();
    if answer.as_ref().is_none_or(|answer| answer["ok"] != true) {
        let why = answer.as_ref().and_then(|answer| answer["error"].as_str()).unwrap_or("its updater gave no answer");
        tell(&format!("Dwell {theirs} could not update itself: {why}\n\nTry Update in its tray menu, or quit it (tray > Quit) and open this file again."), true);
    }
    true
}
