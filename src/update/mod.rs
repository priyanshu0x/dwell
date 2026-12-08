//! Self-update from the project's GitHub releases. See docs/updates.md.
//!
//! - `version`: semantic versions and this build's
//! - `github`: the release API and picking an offer
//! - `sign`: the signed statement, keys, Ed25519
//! - `fetch`: checking, downloading and verifying (blocking, off the UI thread)
//! - `install`: swapping the exe, rollback, the install record
//! - `cli`: `dwell update ...`, `dwell version`
//!
//! `Updater` below is the daemon's side: when to check, what the tray and
//! dashboard say, and when a requested install may run.

pub mod cli;
pub mod fetch;
pub mod github;
pub mod handover;
pub mod install;
pub mod sign;
pub mod version;

use fetch::{CheckError, Staged};
use github::Offer;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CHECK_FILE: &str = "update-check.json";
/// First automatic check: this long after start, plus up to `FIRST_JITTER`.
/// Short, because updates install by themselves and a PC that is only on for
/// an hour should still get one; late enough to stay out of the login rush.
const FIRST_CHECK: Duration = Duration::from_secs(2 * 60);
const FIRST_JITTER: u64 = 3 * 60;
/// Four checks a day: a fix reaches a running PC the same day, and one small
/// request every six hours is far inside GitHub's unauthenticated limit.
const EVERY: i64 = 6 * 3600;
const EVERY_JITTER: u64 = 3600;
/// After a failed or skipped check (offline, fullscreen app), try again in.
const RETRY: Duration = Duration::from_secs(60 * 60);

/// What is remembered between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Remembered {
    pub last_check: i64,
    /// The version the user was last told about, so it is said once.
    pub notified: String,
    /// A version that was installed and rolled back: not offered again.
    pub failed: String,
}

fn load_remembered(data_dir: &Path) -> Remembered {
    std::fs::read_to_string(data_dir.join(CHECK_FILE)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn save_remembered(data_dir: &Path, remembered: &Remembered) {
    if let Ok(text) = serde_json::to_string_pretty(remembered) {
        let _ = crate::settings::store::write_atomic(&data_dir.join(CHECK_FILE), &text);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    Checking { manual: bool },
    UpToDate,
    NotConfigured,
    Failed(String),
    Available(Offer),
    Downloading { offer: Offer, done: u64, total: u64 },
    /// Downloaded and verified; installs at the next good moment.
    Ready { staged: Staged, notes: String },
    Installing,
}

/// The moment, as the host sees it, for deciding what may happen now.
#[derive(Clone)]
pub struct Moment {
    pub auto_check: bool,
    pub prerelease: bool,
    pub auto_install: bool,
    /// A fullscreen app has the screen: no checks, no installs.
    pub fullscreen: bool,
    pub dashboard_visible: bool,
    /// Why an install would interrupt the user now (a focus round).
    pub busy: Option<String>,
}

/// What the host must do.
#[derive(Debug, PartialEq)]
pub enum Effect {
    Notify { title: String, body: String },
    /// Swap verified; exit so the supervisor starts the new version.
    Restart,
}

enum Done {
    Checked(Result<Option<Offer>, CheckError>, bool),
    Downloaded(Result<Staged, String>),
    Installed(Result<(), String>),
}

pub struct Updater {
    data_dir: PathBuf,
    persist: bool,
    pub status: Status,
    remembered: Remembered,
    next_check: Instant,
    /// The user clicked Update (or auto-install is on).
    wanted: bool,
    /// Why a wanted install is waiting, for the tray and dashboard.
    pub waiting: Option<String>,
    done: Arc<Mutex<Vec<Done>>>,
    progress: Arc<Mutex<(u64, u64)>>,
    wake: crate::widgets::Wake,
}

fn jitter(range: u64) -> u64 {
    // Not security-relevant: only spreads checks out.
    let mixed = crate::recovery::crumb::tick() ^ (std::process::id() as u64).rotate_left(17);
    mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15) % range.max(1)
}

impl Updater {
    pub fn new(data_dir: &Path, persist: bool, wake: crate::widgets::Wake) -> Updater {
        let remembered = if persist { load_remembered(data_dir) } else { Remembered::default() };
        let now = crate::recovery::now_unix();
        let since_last = now - remembered.last_check;
        // A restart doesn't mean another check: the rhythm carries on.
        let wait = if remembered.last_check > 0 && (0..EVERY).contains(&since_last) {
            Duration::from_secs((EVERY - since_last) as u64 + jitter(EVERY_JITTER))
        } else {
            FIRST_CHECK + Duration::from_secs(jitter(FIRST_JITTER))
        };
        let mut updater = Updater {
            data_dir: data_dir.to_path_buf(),
            persist,
            status: Status::Idle,
            remembered,
            next_check: Instant::now() + wait,
            wanted: false,
            waiting: None,
            done: Arc::new(Mutex::new(Vec::new())),
            progress: Arc::new(Mutex::new((0, 0))),
            wake,
        };
        if persist {
            fetch::prune(data_dir);
            // A download verified in an earlier run (or by `dwell update install`).
            if let Some(staged) = fetch::staged(data_dir).filter(|staged| staged.statement.version != updater.remembered.failed) {
                updater.status = Status::Ready { staged, notes: String::new() };
            }
        }
        updater
    }

    /// Remembers a version that was rolled back, so it isn't offered again.
    pub fn mark_failed(&mut self, version: &str) {
        self.remembered.failed = version.to_string();
        if self.persist {
            save_remembered(&self.data_dir, &self.remembered);
            fetch::prune(&self.data_dir);
            let staged = fetch::folder(&self.data_dir).join(format!("dwell-{version}.exe"));
            let _ = std::fs::remove_file(&staged);
            let _ = std::fs::remove_file(staged.with_file_name(format!("dwell-{version}.exe.sig")));
        }
        if matches!(&self.status, Status::Ready { staged, .. } if staged.statement.version == version) {
            self.status = Status::Idle;
        }
    }

    pub fn check_now(&mut self, manual: bool, prerelease: bool) {
        if matches!(self.status, Status::Checking { .. } | Status::Downloading { .. } | Status::Installing) {
            return;
        }
        self.status = Status::Checking { manual };
        let (done, wake) = (self.done.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = fetch::check(prerelease);
            if let Ok(mut list) = done.lock() {
                list.push(Done::Checked(result, manual));
            }
            wake.wake();
        });
    }

    /// The tray's or dashboard's "Update to vX…".
    pub fn request(&mut self) {
        match &self.status {
            Status::Available(offer) => {
                self.wanted = true;
                self.start_download(offer.clone());
            }
            Status::Ready { .. } | Status::Downloading { .. } => self.wanted = true,
            _ => {}
        }
    }

    /// `dwell update install` downloaded and verified an update and asked
    /// this daemon to install it.
    pub fn adopt_staged(&mut self) {
        if !self.persist {
            return;
        }
        if let Some(staged) = fetch::staged(&self.data_dir) {
            self.status = Status::Ready { staged, notes: String::new() };
            self.wanted = true;
        }
    }

    fn start_download(&mut self, offer: Offer) {
        if !self.persist {
            self.status = Status::Failed("--dev windows don't install updates".into());
            return;
        }
        self.status = Status::Downloading { offer: offer.clone(), done: 0, total: offer.exe_size };
        let (done, wake, progress, data_dir) = (self.done.clone(), self.wake.clone(), self.progress.clone(), self.data_dir.clone());
        if let Ok(mut slot) = progress.lock() {
            *slot = (0, offer.exe_size);
        }
        std::thread::spawn(move || {
            let last = std::sync::atomic::AtomicU64::new(0);
            let report = |received: u64, total: u64| {
                if let Ok(mut slot) = progress.lock() {
                    *slot = (received, total);
                }
                // Wake the UI every 2 % or so, not for every packet.
                let step = (total / 50).max(1);
                if received / step != last.swap(received / step, std::sync::atomic::Ordering::Relaxed) {
                    wake.wake();
                }
            };
            let result = fetch::download(&offer, &data_dir, &report);
            if let Ok(mut list) = done.lock() {
                list.push(Done::Downloaded(result));
            }
            wake.wake();
        });
    }

    fn start_install(&mut self, staged: Staged) {
        self.status = Status::Installing;
        self.waiting = None;
        let (done, wake, data_dir) = (self.done.clone(), self.wake.clone(), self.data_dir.clone());
        std::thread::spawn(move || {
            let result = install_staged(&staged, &data_dir);
            if let Ok(mut list) = done.lock() {
                list.push(Done::Installed(result));
            }
            wake.wake();
        });
    }

    /// Once a second, and after a wake.
    pub fn tick(&mut self, moment: &Moment) -> Vec<Effect> {
        let mut effects = Vec::new();
        let finished: Vec<Done> = self.done.lock().map(|mut list| list.drain(..).collect()).unwrap_or_default();
        for done in finished {
            self.finish(done, moment, &mut effects);
        }
        if let Status::Downloading { done, total, .. } = &mut self.status {
            if let Ok(slot) = self.progress.lock() {
                (*done, *total) = *slot;
            }
        }
        if moment.auto_check && Instant::now() >= self.next_check {
            self.next_check = Instant::now() + RETRY;
            let idle = matches!(self.status, Status::Idle | Status::UpToDate | Status::Failed(_) | Status::Available(_));
            if idle && !moment.fullscreen && crate::win::network_reachable() {
                self.check_now(false, moment.prerelease);
            }
        }
        if let Status::Ready { staged, .. } = &self.status {
            if self.wanted || moment.auto_install {
                self.waiting = if moment.fullscreen {
                    Some("installs when the fullscreen app closes".into())
                } else if moment.dashboard_visible {
                    Some("installs when the dashboard is hidden".into())
                } else {
                    moment.busy.as_ref().map(|why| format!("installs when {why} ends"))
                };
                if self.waiting.is_none() {
                    let staged = staged.clone();
                    self.start_install(staged);
                }
            }
        }
        effects
    }

    fn finish(&mut self, done: Done, moment: &Moment, effects: &mut Vec<Effect>) {
        match done {
            Done::Checked(result, manual) => {
                if self.persist {
                    self.remembered.last_check = crate::recovery::now_unix();
                }
                let next = Duration::from_secs(EVERY as u64 + jitter(EVERY_JITTER));
                match result {
                    Ok(Some(offer)) if offer.version.to_string() == self.remembered.failed && !manual => {
                        self.status = Status::UpToDate;
                        self.next_check = Instant::now() + next;
                    }
                    Ok(Some(offer)) => {
                        let version = offer.version.to_string();
                        // Installing by itself stays quiet until it is done:
                        // the one note is "Updated to vX" after the trial.
                        if manual && moment.auto_install {
                            effects.push(Effect::Notify { title: format!("Dwell {version} is available"), body: "It installs by itself at the next quiet moment.".into() });
                        } else if !moment.auto_install && (self.remembered.notified != version || manual) {
                            let body = if offer.notes.is_empty() { "Tray > Update to install it.".to_string() } else { offer.notes.clone() };
                            effects.push(Effect::Notify { title: format!("Dwell {version} is available"), body });
                            self.remembered.notified = version;
                        }
                        self.next_check = Instant::now() + next;
                        let wanted = self.wanted || moment.auto_install;
                        self.status = Status::Available(offer.clone());
                        if wanted {
                            self.wanted = true;
                            self.start_download(offer);
                        }
                    }
                    Ok(None) => {
                        self.status = Status::UpToDate;
                        self.next_check = Instant::now() + next;
                        if manual {
                            effects.push(Effect::Notify { title: "Dwell is up to date".into(), body: format!("Version {} is the latest.", version::current()) });
                        }
                    }
                    Err(CheckError::NotConfigured) => {
                        self.status = Status::NotConfigured;
                        if manual {
                            effects.push(Effect::Notify { title: "Updates are not configured in this build".into(), body: "This copy of Dwell has no update signing key, so it can't verify updates and won't install any.".into() });
                        }
                    }
                    Err(CheckError::Failed(why)) => {
                        self.status = Status::Failed(why.clone());
                        if manual {
                            effects.push(Effect::Notify { title: "Couldn't check for updates".into(), body: why });
                        }
                    }
                }
                if self.persist {
                    save_remembered(&self.data_dir, &self.remembered);
                }
            }
            Done::Downloaded(Ok(staged)) => {
                let notes = match &self.status {
                    Status::Downloading { offer, .. } => offer.notes.clone(),
                    _ => String::new(),
                };
                self.status = Status::Ready { staged, notes };
            }
            Done::Downloaded(Err(why)) => {
                self.wanted = false;
                effects.push(Effect::Notify { title: "The update wasn't installed".into(), body: why.clone() });
                self.status = Status::Failed(why);
            }
            Done::Installed(Ok(())) => effects.push(Effect::Restart),
            Done::Installed(Err(why)) => {
                self.wanted = false;
                effects.push(Effect::Notify { title: "The update wasn't installed".into(), body: why.clone() });
                self.status = Status::Failed(why);
            }
        }
    }

    /// The tray item: (title, enabled). Empty title: none.
    pub fn tray_item(&self) -> (String, bool) {
        match &self.status {
            Status::Available(offer) => (format!("Update to v{}…", offer.version), true),
            Status::Downloading { offer, done, total } => (format!("Downloading v{} … {}%", offer.version, percent(*done, *total)), false),
            Status::Ready { staged, .. } if self.wanted => {
                (format!("Update to v{} ({})", staged.statement.version, self.waiting.as_deref().unwrap_or("installing")), false)
            }
            Status::Ready { staged, .. } => (format!("Update to v{}…", staged.statement.version), true),
            Status::Installing => ("Installing update…".into(), false),
            _ => (String::new(), false),
        }
    }

    /// A line for the tray tooltip.
    pub fn tooltip(&self) -> Option<String> {
        match &self.status {
            Status::Available(offer) => Some(format!("Update available: v{}", offer.version)),
            Status::Ready { staged, .. } => Some(format!("Update v{} ready", staged.statement.version)),
            Status::Downloading { done, total, .. } => Some(format!("Downloading update… {}%", percent(*done, *total))),
            _ => None,
        }
    }

    /// One line for the settings screen; "" when there is nothing to say.
    pub fn status_line(&self) -> String {
        let current = version::current();
        match &self.status {
            Status::Idle => String::new(),
            Status::Checking { .. } => "Checking…".into(),
            Status::UpToDate => format!("Dwell {current} is up to date."),
            Status::NotConfigured => "This copy of Dwell has no update signing key, so it can't verify updates and won't install any.".into(),
            Status::Failed(why) => format!("That didn't work: {why}"),
            Status::Available(offer) => format!("Dwell {} is available (this is {current}). Update in the tray menu installs it.", offer.version),
            Status::Downloading { offer, done, total } => format!("Downloading Dwell {} · {}%", offer.version, percent(*done, *total)),
            Status::Ready { staged, .. } if self.wanted => {
                format!("Dwell {} is downloaded and verified; it {}.", staged.statement.version, self.waiting.as_deref().unwrap_or("installs now"))
            }
            Status::Ready { staged, .. } => format!("Dwell {} is downloaded and verified. Update in the tray menu installs it.", staged.statement.version),
            Status::Installing => "Installing the update…".into(),
        }
    }

    /// The dashboard notice: (title, body, button) or None.
    pub fn notice(&self) -> Option<(String, String, String)> {
        match &self.status {
            Status::Available(offer) => Some((format!("Dwell {} is available", offer.version), offer.notes.clone(), "UPDATE".into())),
            Status::Downloading { offer, done, total } => Some((format!("Downloading Dwell {} · {}%", offer.version, percent(*done, *total)), offer.notes.clone(), String::new())),
            Status::Ready { staged, .. } if self.wanted => Some((
                format!("Dwell {} is ready", staged.statement.version),
                format!("Verified; it {}.", self.waiting.as_deref().unwrap_or("installs now")),
                String::new(),
            )),
            Status::Ready { staged, notes } => Some((format!("Dwell {} is ready to install", staged.statement.version), notes.clone(), "UPDATE".into())),
            _ => None,
        }
    }
}

fn percent(done: u64, total: u64) -> u64 {
    if total == 0 {
        0
    } else {
        (done.min(total) * 100) / total
    }
}

/// Verifies the staged files again, runs the new exe once, swaps it in and
/// records the trial. Blocking.
pub fn install_staged(staged: &Staged, data_dir: &Path) -> Result<(), String> {
    let statement = fetch::verify_staged(&staged.exe, &staged.sig)?;
    fetch::smoke_test(&staged.exe, &statement.version)?;
    let exe = std::env::current_exe().map_err(|error| format!("couldn't find Dwell's own exe: {error}"))?;
    let files = install::swap(&staged.exe, &statement.sha256, &exe).map_err(|error| error.explain())?;
    let record = install::Record {
        phase: install::Phase::Trial,
        from: version::current().to_string(),
        to: statement.version.clone(),
        exe: files.exe,
        previous: files.previous,
        at: crate::recovery::now_unix(),
        reason: None,
        announced: false,
    };
    install::save(data_dir, &record).map_err(|error| format!("couldn't record the update: {error}"))?;
    let _ = std::fs::remove_file(&staged.exe);
    let _ = std::fs::remove_file(&staged.sig);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updater() -> Updater {
        Updater::new(Path::new("."), false, crate::widgets::Wake::new(|| {}))
    }

    fn offer() -> Offer {
        Offer {
            version: version::Version::parse("9.0.0").unwrap(),
            tag: "v9.0.0".into(),
            notes: "Faster".into(),
            exe_name: "dwell-9.0.0-windows-x64.exe".into(),
            exe_url: "https://example.invalid/x.exe".into(),
            exe_size: 100,
            sig_url: "https://example.invalid/x.exe.sig".into(),
        }
    }

    fn staged() -> Staged {
        Staged { exe: PathBuf::from("x.exe"), sig: PathBuf::from("x.sig"), statement: sign::Statement { version: "9.0.0".into(), size: 1, sha256: String::new() } }
    }

    fn moment() -> Moment {
        Moment { auto_check: false, prerelease: false, auto_install: false, fullscreen: false, dashboard_visible: false, busy: None }
    }

    #[test]
    fn an_offer_shows_in_the_tray_and_is_announced_once() {
        let mut updater = updater();
        let mut effects = Vec::new();
        updater.finish(Done::Checked(Ok(Some(offer())), false), &moment(), &mut effects);
        assert_eq!(updater.tray_item(), ("Update to v9.0.0…".to_string(), true));
        assert_eq!(updater.tooltip().as_deref(), Some("Update available: v9.0.0"));
        assert!(matches!(&effects[..], [Effect::Notify { title, body }] if title == "Dwell 9.0.0 is available" && body == "Faster"));
        let mut again = Vec::new();
        updater.finish(Done::Checked(Ok(Some(offer())), false), &moment(), &mut again);
        assert!(again.is_empty(), "said once");
    }

    #[test]
    fn with_install_by_itself_off_nothing_installs_without_the_click() {
        let mut updater = updater();
        updater.status = Status::Ready { staged: staged(), notes: String::new() };
        updater.tick(&moment());
        assert!(matches!(updater.status, Status::Ready { .. }));
        assert_eq!(updater.waiting, None);
    }

    #[test]
    fn installing_by_itself_is_quiet_and_still_waits_for_a_good_moment() {
        let mut updater = updater();
        let auto = Moment { auto_install: true, ..moment() };
        let mut effects = Vec::new();
        updater.finish(Done::Checked(Ok(Some(offer())), false), &auto, &mut effects);
        assert!(effects.is_empty(), "no note until it is installed");
        assert!(updater.wanted, "the download starts without a click");

        updater.status = Status::Ready { staged: staged(), notes: String::new() };
        for (blocked, why) in [
            (Moment { dashboard_visible: true, ..auto.clone() }, "installs when the dashboard is hidden"),
            (Moment { fullscreen: true, ..auto.clone() }, "installs when the fullscreen app closes"),
            (Moment { busy: Some("the focus round".into()), ..auto.clone() }, "installs when the focus round ends"),
        ] {
            updater.tick(&blocked);
            assert_eq!(updater.waiting.as_deref(), Some(why));
            assert!(matches!(updater.status, Status::Ready { .. }));
        }
    }

    #[test]
    fn a_rolled_back_version_is_not_fetched_again_by_itself() {
        let mut updater = updater();
        updater.remembered.failed = "9.0.0".into();
        let auto = Moment { auto_install: true, ..moment() };
        let mut effects = Vec::new();
        updater.finish(Done::Checked(Ok(Some(offer())), false), &auto, &mut effects);
        assert!(matches!(updater.status, Status::UpToDate));
        assert!(!updater.wanted && effects.is_empty());
    }

    #[test]
    fn a_wanted_install_waits_for_a_good_moment() {
        let mut updater = updater();
        updater.status = Status::Ready { staged: staged(), notes: String::new() };
        updater.request();
        let focus = Moment { busy: Some("the focus round".into()), ..moment() };
        updater.tick(&focus);
        assert_eq!(updater.waiting.as_deref(), Some("installs when the focus round ends"));
        assert_eq!(updater.tray_item(), ("Update to v9.0.0 (installs when the focus round ends)".to_string(), false));
        updater.tick(&Moment { fullscreen: true, ..moment() });
        assert_eq!(updater.waiting.as_deref(), Some("installs when the fullscreen app closes"));
    }

    #[test]
    fn manual_checks_always_answer_automatic_ones_stay_quiet() {
        let mut updater = updater();
        let mut effects = Vec::new();
        updater.finish(Done::Checked(Ok(None), false), &moment(), &mut effects);
        updater.finish(Done::Checked(Err(CheckError::NotConfigured), false), &moment(), &mut effects);
        assert!(effects.is_empty());
        updater.finish(Done::Checked(Err(CheckError::NotConfigured), true), &moment(), &mut effects);
        assert!(matches!(&effects[..], [Effect::Notify { title, .. }] if title.contains("not configured")));
        assert_eq!(updater.status, Status::NotConfigured);
    }

    #[test]
    fn a_rolled_back_version_is_not_offered_again_automatically() {
        let mut updater = updater();
        updater.mark_failed("9.0.0");
        let mut effects = Vec::new();
        updater.finish(Done::Checked(Ok(Some(offer())), false), &moment(), &mut effects);
        assert_eq!(updater.status, Status::UpToDate);
        updater.finish(Done::Checked(Ok(Some(offer())), true), &moment(), &mut effects);
        assert!(matches!(updater.status, Status::Available(_)), "asked by hand, it is shown");
    }

    #[test]
    fn percent_is_safe() {
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(50, 200), 25);
        assert_eq!(percent(300, 200), 100);
    }
}
