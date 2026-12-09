//! What the supervisor does when its daemon exits: restart, back off,
//! quarantine a custom widget, enter safe mode, or give up. Pure: time and
//! the breadcrumb snapshot come in, a decision and the new state go out, so
//! every rule is unit-tested here.

use super::crumb::{Kind, Phase, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Crashes this close together count as one streak.
pub const WINDOW_SECS: i64 = 10 * 60;
/// How long a custom widget stays a suspect after a crash.
pub const SUSPICION_SECS: i64 = 60 * 60;
/// Unexplained crashes in a streak before safe mode.
pub const SAFE_MODE_AFTER: usize = 3;
/// Crashes in safe mode in a streak before the supervisor stops.
pub const GIVE_UP_AFTER: usize = 3;
/// Restart delays by crash number in the streak (1st, 2nd, ...).
pub const DELAYS_SECS: [u64; 5] = [1, 5, 15, 30, 60];
/// A custom widget whose tiles or data changed this recently is the prime
/// suspect of a crash that happened while painting.
pub const RECENT_MS: u64 = 3000;
/// Suspicion that gets a custom widget quarantined.
pub const QUARANTINE_AT: u32 = 2;
const KEEP_CRASHES: usize = 30;

/// Exit codes the daemon uses to talk to its supervisor (protocol 1).
pub mod code {
    pub const QUIT: u32 = 0;
    /// TerminateProcess's usual code: Task Manager's End task, taskkill /F.
    pub const KILLED: u32 = 1;
    /// .NET's Process.Kill and PowerShell's Stop-Process.
    pub const KILLED_DOTNET: u32 = 0xFFFF_FFFF;
    pub const STARTUP_FAILED: u32 = 3;
    pub const RESTART: u32 = 10;
    pub const UPDATE_INSTALLED: u32 = 11;
    pub const ALREADY_RUNNING: u32 = 12;
    /// The supervisor itself is going away.
    pub const DBG_TERMINATE_PROCESS: u32 = 0x4001_0004;
    pub const CONTROL_C_EXIT: u32 = 0xC000_013A;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// Tray Quit (or any exit after it was chosen).
    Quit,
    /// Someone ended the process on purpose.
    Killed,
    /// "Try again normally" and the like: start again now.
    Restart,
    UpdateInstalled,
    AlreadyRunning,
    Crash,
}

pub fn classify(exit_code: u32, quitting: bool) -> Exit {
    if quitting {
        return Exit::Quit;
    }
    match exit_code {
        code::QUIT => Exit::Quit,
        code::KILLED | code::KILLED_DOTNET | code::DBG_TERMINATE_PROCESS | code::CONTROL_C_EXIT => Exit::Killed,
        // Unix: ended by a signal someone sent on purpose (128 + its number).
        #[cfg(unix)]
        129 | 130 | 137 | 143 => Exit::Killed,
        code::RESTART => Exit::Restart,
        code::UPDATE_INSTALLED => Exit::UpdateInstalled,
        code::ALREADY_RUNNING => Exit::AlreadyRunning,
        _ => Exit::Crash,
    }
}

pub fn describe_exit(exit_code: u32) -> String {
    let what = match exit_code {
        0xC000_0409 => "stopped after a panic (fail-fast abort)",
        0xC000_0005 => "access violation",
        0xC000_00FD => "stack overflow",
        0xC000_0017 | 0xC000_009A => "out of memory",
        #[cfg(windows)]
        101 => "panic",
        super::fault::PANIC_EXIT => "panic",
        super::fault::STUCK_EXIT => "stuck in Windows' crash reporting; ended by the supervisor",
        #[cfg(unix)]
        139 => "segmentation fault",
        #[cfg(unix)]
        134 => "aborted (a stack overflow ends this way too)",
        #[cfg(unix)]
        135 => "bus error",
        #[cfg(unix)]
        132 => "illegal instruction",
        #[cfg(unix)]
        136 => "arithmetic fault",
        code::STARTUP_FAILED => "couldn't start its window or tray",
        _ => "unexpected exit",
    };
    if exit_code > 0xFFFF {
        format!("0x{exit_code:08X} ({what})")
    } else {
        format!("{exit_code} ({what})")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub safe: Option<SafeMode>,
    pub crashes: Vec<Crash>,
    pub quarantined: BTreeMap<String, Quarantine>,
    pub suspicion: Vec<Suspicion>,
    /// Told to the user once by the next daemon, then cleared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<Notice>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SafeMode {
    pub since: i64,
    pub reason: String,
    /// Built-in widgets implicated in the crashes: paused, tile says so.
    pub suspended: Vec<String>,
    /// The crashes came while the dashboard was up and nobody knows why:
    /// don't open it on idle, only when asked.
    pub no_auto_show: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Crash {
    pub at: i64,
    pub code: u32,
    pub safe: bool,
    /// It got a custom widget quarantined: the cause is dealt with.
    pub explained: bool,
    pub visible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Quarantine {
    pub crashes: u32,
    pub since: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Suspicion {
    pub id: String,
    pub weight: u32,
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

/// Who most likely caused a crash, from the breadcrumbs.
#[derive(Clone, Debug, PartialEq)]
pub enum Culprit {
    Custom(String, Phase),
    BuiltIn(String, Phase),
    Host(Phase),
    /// No crumb, dashboard up: something went wrong while painting. Custom
    /// widgets on screen, with their suspicion weight.
    Painting(Vec<(String, u32)>),
    Unknown,
}

impl Culprit {
    pub fn from(snapshot: &Snapshot) -> Culprit {
        if let Some((kind, id, phase)) = &snapshot.crumb {
            return match kind {
                Kind::Custom => Culprit::Custom(id.clone(), *phase),
                Kind::BuiltIn => Culprit::BuiltIn(id.clone(), *phase),
                Kind::Host => Culprit::Host(*phase),
            };
        }
        if !snapshot.visible {
            return Culprit::Unknown;
        }
        let on_screen: Vec<&(String, bool, Option<u64>)> = snapshot.custom.iter().filter(|(_, shown, _)| *shown).collect();
        let recent: Vec<&String> = on_screen.iter().filter(|(_, _, ago)| ago.is_some_and(|ago| ago <= RECENT_MS)).map(|(id, _, _)| id).collect();
        let suspects = on_screen
            .iter()
            .map(|(id, _, _)| {
                // Sole recent change: as good as a crumb. Otherwise each one
                // on screen is a weak suspect, and repeats add up.
                let weight = if recent.len() == 1 && recent[0] == id { QUARANTINE_AT } else { 1 };
                (id.clone(), weight)
            })
            .collect();
        Culprit::Painting(suspects)
    }

    /// For the crash log and notices.
    pub fn describe(&self, builtin_name: impl Fn(&str) -> String) -> String {
        match self {
            Culprit::Custom(id, phase) => format!("custom widget \"{id}\" ({})", phase.describe()),
            Culprit::BuiltIn(id, phase) => format!("the {} widget ({})", builtin_name(id), phase.describe()),
            Culprit::Host(phase) => phase.describe().to_string(),
            Culprit::Painting(suspects) if suspects.is_empty() => "drawing the dashboard".to_string(),
            Culprit::Painting(suspects) => {
                let ids: Vec<String> = suspects.iter().map(|(id, _)| format!("\"{id}\"")).collect();
                format!("drawing the dashboard (custom widgets on screen: {})", ids.join(", "))
            }
            Culprit::Unknown => "unknown".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Restart { delay_secs: u64 },
    GiveUp,
}

/// What a crash did, for the log line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub quarantined: Vec<String>,
    pub entered_safe_mode: bool,
}

impl State {
    pub fn in_safe_mode(&self) -> bool {
        self.safe.is_some()
    }

    pub fn is_quarantined(&self, id: &str) -> bool {
        self.quarantined.contains_key(id)
    }

    pub fn is_suspended(&self, builtin: &str) -> bool {
        self.safe.as_ref().is_some_and(|safe| safe.suspended.iter().any(|id| id == builtin))
    }

    /// The daemon crashed at `now` (unix seconds).
    pub fn on_crash(&mut self, now: i64, exit_code: u32, snapshot: &Snapshot, builtin_name: impl Fn(&str) -> String) -> (Decision, Outcome) {
        self.crashes.retain(|crash| now - crash.at < SUSPICION_SECS);
        self.suspicion.retain(|entry| now - entry.at < SUSPICION_SECS);
        let culprit = Culprit::from(snapshot);
        let safe = self.in_safe_mode();
        let mut outcome = Outcome::default();

        let suspects: Vec<(String, u32)> = match &culprit {
            Culprit::Custom(id, _) => vec![(id.clone(), QUARANTINE_AT)],
            Culprit::Painting(suspects) => suspects.clone(),
            _ => Vec::new(),
        };
        for (id, weight) in suspects {
            if self.is_quarantined(&id) {
                continue;
            }
            self.suspicion.push(Suspicion { id: id.clone(), weight, at: now });
            let total: u32 = self.suspicion.iter().filter(|entry| entry.id == id).map(|entry| entry.weight).sum();
            if total >= QUARANTINE_AT {
                let crashes = self.suspicion.iter().filter(|entry| entry.id == id).count() as u32;
                self.quarantined.insert(id.clone(), Quarantine { crashes, since: now });
                self.suspicion.retain(|entry| entry.id != id);
                outcome.quarantined.push(id);
            }
        }
        let builtin = match &culprit {
            Culprit::BuiltIn(id, _) => Some(id.clone()),
            _ => None,
        };
        self.crashes.push(Crash { at: now, code: exit_code, safe, explained: !outcome.quarantined.is_empty(), visible: snapshot.visible, builtin: builtin.clone() });
        if self.crashes.len() > KEEP_CRASHES {
            self.crashes.drain(..self.crashes.len() - KEEP_CRASHES);
        }

        let streak: Vec<&Crash> = self.crashes.iter().filter(|crash| now - crash.at < WINDOW_SECS).collect();
        let delay_secs = DELAYS_SECS[streak.len().saturating_sub(1).min(DELAYS_SECS.len() - 1)];
        let what = culprit.describe(&builtin_name);

        if let Some(mode) = self.safe.as_mut() {
            if let Some(id) = &builtin {
                if !mode.suspended.contains(id) {
                    mode.suspended.push(id.clone());
                }
            }
            let safe_crashes = streak.iter().filter(|crash| crash.safe).count();
            if safe_crashes >= GIVE_UP_AFTER {
                self.notice = Some(Notice {
                    title: "Dwell stopped after crashing repeatedly".into(),
                    body: format!("It crashed {safe_crashes} times in safe mode too. Start Dwell again to retry; the crash log is in the data folder."),
                });
                return (Decision::GiveUp, outcome);
            }
            self.notice = Some(Notice {
                title: "Dwell restarted in safe mode".into(),
                body: "It closed unexpectedly again. Custom widgets stay off until you choose Try again normally.".into(),
            });
            return (Decision::Restart { delay_secs }, outcome);
        }

        let unexplained: Vec<&&Crash> = streak.iter().filter(|crash| !crash.explained && !crash.safe).collect();
        if unexplained.len() >= SAFE_MODE_AFTER {
            let mut suspended: Vec<String> = unexplained.iter().filter_map(|crash| crash.builtin.clone()).collect();
            suspended.sort();
            suspended.dedup();
            // Painting crashes with no culprit: the dashboard itself is the
            // risk, so it only opens when asked.
            let no_auto_show = unexplained.iter().all(|crash| crash.visible && crash.builtin.is_none());
            let mut paused = String::from("Custom widgets are off");
            if !suspended.is_empty() {
                let names: Vec<String> = suspended.iter().map(|id| builtin_name(id)).collect();
                paused.push_str(&format!(" and {} paused", names.join(", ")));
            }
            if no_auto_show {
                paused.push_str("; the dashboard opens only when you ask");
            }
            let last = if culprit == Culprit::Unknown { String::new() } else { format!("; the last while {what}") };
            self.safe = Some(SafeMode {
                since: now,
                reason: format!("{} crashes in {} minutes{last}", unexplained.len(), WINDOW_SECS / 60),
                suspended,
                no_auto_show,
            });
            outcome.entered_safe_mode = true;
            self.notice = Some(Notice {
                title: "Dwell is in safe mode".into(),
                body: format!("It closed unexpectedly {} times in a few minutes. {paused}. Tray > Try again normally when you are ready.", unexplained.len()),
            });
            return (Decision::Restart { delay_secs }, outcome);
        }

        self.notice = Some(match (&culprit, outcome.quarantined.first()) {
            (_, Some(id)) => Notice {
                title: format!("Dwell restarted: \"{id}\" was turned off"),
                body: format!("The custom widget \"{id}\" crashed Dwell, so it isn't loaded now. Its tile has Try again; the other widgets are fine."),
            },
            (Culprit::BuiltIn(id, phase), None) => Notice {
                title: "Dwell restarted after a problem".into(),
                body: format!("It closed while the {} widget was {}. If it happens again, Dwell starts in safe mode.", builtin_name(id), phase.describe()),
            },
            _ => Notice { title: "Dwell restarted after a problem".into(), body: "It closed unexpectedly and started again. Details are in the crash log (tray menu).".into() },
        });
        (Decision::Restart { delay_secs }, outcome)
    }

    /// "Try again normally": safe mode off and the streak forgotten.
    /// Quarantined widgets stay off until their own Try again.
    pub fn leave_safe_mode(&mut self) {
        self.safe = None;
        self.crashes.clear();
        self.suspicion.clear();
        self.notice = None;
    }

    /// A quarantined widget's Try again.
    pub fn release(&mut self, id: &str) {
        self.quarantined.remove(id);
        self.suspicion.retain(|entry| entry.id != id);
    }

    /// A new version is a fresh start: whatever crashed may be fixed.
    pub fn after_update(&mut self) {
        self.leave_safe_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(id: &str) -> String {
        id.to_uppercase()
    }

    fn hidden() -> Snapshot {
        Snapshot::default()
    }

    fn crumb(kind: Kind, id: &str, phase: Phase) -> Snapshot {
        Snapshot { crumb: Some((kind, id.into(), phase)), ..Snapshot::default() }
    }

    fn painting(custom: &[(&str, Option<u64>)]) -> Snapshot {
        Snapshot { visible: true, custom: custom.iter().map(|(id, ago)| (id.to_string(), true, *ago)).collect(), ..Snapshot::default() }
    }

    fn delay(decision: &Decision) -> u64 {
        match decision {
            Decision::Restart { delay_secs } => *delay_secs,
            Decision::GiveUp => panic!("gave up"),
        }
    }

    #[test]
    fn exits_are_classified() {
        assert_eq!(classify(0, false), Exit::Quit);
        assert_eq!(classify(0xC000_0409, true), Exit::Quit, "a crash while quitting is still a quit");
        assert_eq!(classify(1, false), Exit::Killed);
        assert_eq!(classify(0xFFFF_FFFF, false), Exit::Killed, "Stop-Process");
        assert_eq!(classify(code::DBG_TERMINATE_PROCESS, false), Exit::Killed);
        assert_eq!(classify(code::RESTART, false), Exit::Restart);
        assert_eq!(classify(code::UPDATE_INSTALLED, false), Exit::UpdateInstalled);
        assert_eq!(classify(code::ALREADY_RUNNING, false), Exit::AlreadyRunning);
        for crash in [0xC000_0409, 0xC000_0005, 0xC000_00FD, 101, code::STARTUP_FAILED] {
            assert_eq!(classify(crash, false), Exit::Crash, "{crash:x}");
        }
        assert_eq!(describe_exit(0xC000_0409), "0xC0000409 (stopped after a panic (fail-fast abort))");
        assert_eq!(classify(super::super::fault::PANIC_EXIT, false), Exit::Crash);
        assert_eq!(classify(super::super::fault::STUCK_EXIT, false), Exit::Crash);
        #[cfg(windows)]
        assert_eq!(describe_exit(super::super::fault::PANIC_EXIT), "0xD3E10001 (panic)");
        #[cfg(unix)]
        {
            assert_eq!(describe_exit(super::super::fault::PANIC_EXIT), "101 (panic)");
            assert_eq!(classify(128 + 15, false), Exit::Killed, "SIGTERM is a request, not a crash");
            assert_eq!(classify(128 + 11, false), Exit::Crash);
            assert_eq!(describe_exit(128 + 11), "139 (segmentation fault)");
        }
    }

    #[test]
    fn restarts_back_off_then_safe_mode_then_give_up() {
        let mut state = State::default();
        let mut delays = Vec::new();
        for minute in 0..3 {
            let (decision, outcome) = state.on_crash(1000 + minute * 60, 0xC000_0409, &hidden(), name);
            delays.push(delay(&decision));
            assert_eq!(outcome.entered_safe_mode, minute == 2);
        }
        assert_eq!(delays, [1, 5, 15]);
        let safe = state.safe.clone().unwrap();
        assert!(safe.suspended.is_empty() && !safe.no_auto_show, "{safe:?}");
        assert!(state.notice.as_ref().unwrap().title.contains("safe mode"));
        // Safe mode crashes keep backing off, then stop.
        assert_eq!(delay(&state.on_crash(1200, 5, &hidden(), name).0), 30);
        assert_eq!(delay(&state.on_crash(1210, 5, &hidden(), name).0), 60);
        assert_eq!(state.on_crash(1220, 5, &hidden(), name).0, Decision::GiveUp);
    }

    #[test]
    fn crashes_far_apart_never_add_up() {
        let mut state = State::default();
        for hour in 0..10 {
            let (decision, _) = state.on_crash(hour * WINDOW_SECS, 5, &hidden(), name);
            assert_eq!(delay(&decision), 1);
        }
        assert!(!state.in_safe_mode());
        assert!(state.crashes.len() <= 7, "old crashes are pruned");
    }

    #[test]
    fn a_crumbed_custom_widget_is_quarantined_at_once_without_safe_mode() {
        let mut state = State::default();
        let (decision, outcome) = state.on_crash(100, 5, &crumb(Kind::Custom, "boom", Phase::Data), name);
        assert_eq!(delay(&decision), 1);
        assert_eq!(outcome.quarantined, ["boom"]);
        assert_eq!(state.quarantined["boom"].crashes, 1);
        assert!(state.notice.as_ref().unwrap().title.contains("\"boom\" was turned off"));
        // Quarantine crashes are explained: two more unknown ones don't make three.
        state.on_crash(110, 5, &hidden(), name);
        state.on_crash(120, 5, &hidden(), name);
        assert!(!state.in_safe_mode());
        state.on_crash(130, 5, &hidden(), name);
        assert!(state.in_safe_mode(), "but the streak does go on");
    }

    #[test]
    fn painting_crashes_point_at_the_widget_that_just_changed() {
        let mut state = State::default();
        let (_, outcome) = state.on_crash(100, 5, &painting(&[("calm", Some(60_000)), ("fresh", Some(200))]), name);
        assert_eq!(outcome.quarantined, ["fresh"]);
        assert!(!state.is_quarantined("calm"));
        assert_eq!(state.suspicion.len(), 1, "calm is a weak suspect");
    }

    #[test]
    fn weak_suspicion_adds_up_over_crashes() {
        let mut state = State::default();
        let screen = painting(&[("a", None), ("b", None)]);
        assert!(state.on_crash(100, 5, &screen, name).1.quarantined.is_empty());
        let (_, outcome) = state.on_crash(200, 5, &screen, name);
        assert_eq!(outcome.quarantined, ["a", "b"]);
        assert_eq!(state.quarantined["a"].crashes, 2);
        // Suspicion older than an hour is forgotten.
        let mut state = State::default();
        state.on_crash(100, 5, &painting(&[("a", None)]), name);
        assert!(state.on_crash(100 + SUSPICION_SECS, 5, &painting(&[("a", None)]), name).1.quarantined.is_empty());
    }

    #[test]
    fn built_ins_are_never_quarantined_but_are_named_and_paused_in_safe_mode() {
        let mut state = State::default();
        state.on_crash(100, 5, &crumb(Kind::BuiltIn, "calendar", Phase::Update), name);
        assert!(state.quarantined.is_empty());
        assert!(state.notice.as_ref().unwrap().body.contains("CALENDAR widget was updating"));
        state.on_crash(110, 5, &crumb(Kind::BuiltIn, "calendar", Phase::Update), name);
        state.on_crash(120, 5, &hidden(), name);
        let safe = state.safe.clone().unwrap();
        assert_eq!(safe.suspended, ["calendar"]);
        assert!(state.is_suspended("calendar") && !state.is_suspended("pomodoro"));
        assert!(state.notice.as_ref().unwrap().body.contains("CALENDAR paused"));
    }

    #[test]
    fn unknown_crashes_while_the_dashboard_is_up_stop_idle_auto_show() {
        let mut state = State::default();
        for at in [100, 110, 120] {
            state.on_crash(at, 5, &painting(&[]), name);
        }
        assert!(state.safe.as_ref().unwrap().no_auto_show);
    }

    #[test]
    fn try_again_leaves_safe_mode_and_releases_quarantine() {
        let mut state = State::default();
        state.on_crash(100, 5, &crumb(Kind::Custom, "boom", Phase::Compile), name);
        for at in [110, 120, 130] {
            state.on_crash(at, 5, &hidden(), name);
        }
        assert!(state.in_safe_mode());
        state.leave_safe_mode();
        assert!(!state.in_safe_mode() && state.crashes.is_empty() && state.notice.is_none());
        assert!(state.is_quarantined("boom"), "per-widget Try again is separate");
        state.release("boom");
        assert!(!state.is_quarantined("boom"));
        // After leaving, it takes a full streak again.
        assert_eq!(delay(&state.on_crash(140, 5, &hidden(), name).0), 1);
        assert!(!state.in_safe_mode());
    }

    #[test]
    fn state_round_trips_and_tolerates_old_files() {
        let mut state = State::default();
        state.on_crash(100, 5, &crumb(Kind::Custom, "boom", Phase::Data), name);
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<State>(&text).unwrap(), state);
        assert_eq!(serde_json::from_str::<State>("{\"future\":1}").unwrap(), State::default());
    }
}
