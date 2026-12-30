//! Words and numbers for the tile, the tray and the alerts. Pure, so the
//! phrasing is tested without Slint.

use super::engine::{Event, Hold, Phase, Plan, Run, Timer};
use chrono::NaiveDateTime;
use std::time::Duration;

/// Tile tint: 0 idle · 1 focus running · 2 break running · 3 waits for the user.
pub const TONE_IDLE: i32 = 0;
pub const TONE_FOCUS: i32 = 1;
pub const TONE_BREAK: i32 = 2;
pub const TONE_WAITING: i32 = 3;

/// "25:00", "04:05", "1:02:03": whole seconds rounded up, so the display
/// reads 0:01 until the phase is really over.
pub fn clock(left: Duration) -> String {
    let total = seconds_left(left);
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

pub fn seconds_left(left: Duration) -> u64 {
    left.as_millis().div_ceil(1000) as u64
}

/// "25 min", "90 s", "1 h 15 min" for lengths and totals.
pub fn span(length: Duration) -> String {
    let seconds = length.as_secs();
    if seconds < 60 {
        return format!("{seconds} s");
    }
    let minutes = (seconds + 30) / 60;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn wall(at: NaiveDateTime, hour24: bool) -> String {
    if hour24 {
        at.format("%H:%M").to_string()
    } else {
        at.format("%-I:%M %p").to_string()
    }
}

pub(super) fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Focus => "Focus",
        Phase::ShortBreak => "Short break",
        Phase::LongBreak => "Long break",
    }
}

fn away_reason(hold: Hold) -> &'static str {
    match hold {
        Hold::User => "paused",
        Hold::Locked => "the PC was locked",
        Hold::Away => "you were away",
        Hold::Asleep => "the PC slept",
        Hold::Restarted => "Dwell restarted",
    }
}

/// Short enough for the caption of the smallest tile.
fn away_short(hold: Hold) -> &'static str {
    match hold {
        Hold::User => "Paused",
        Hold::Locked => "Paused: PC locked",
        Hold::Away => "Paused: you were away",
        Hold::Asleep => "Paused: PC slept",
        Hold::Restarted => "Paused: Dwell restarted",
    }
}

/// The round in progress (or next), 1-based, for "round 2 of 4".
pub fn round(timer: &Timer, plan: &Plan) -> u32 {
    let rounds = plan.rounds.max(1);
    match timer.phase {
        Phase::Focus => (timer.done + 1).min(rounds),
        _ => timer.done.clamp(1, rounds),
    }
}

pub struct Tile {
    pub tone: i32,
    pub subtitle: String,
    pub time: String,
    pub progress: f32,
    pub caption: String,
    pub caption_warn: bool,
    pub primary: &'static str,
    pub can_skip: bool,
    pub can_reset: bool,
}

pub fn tile(timer: &Timer, plan: &Plan, now: NaiveDateTime, hour24: bool) -> Tile {
    let round = round(timer, plan);
    let left = timer.remaining();
    let ends = now + chrono::Duration::from_std(left).unwrap_or_default();
    let progress = if timer.length.is_zero() { 0.0 } else { (timer.elapsed.as_secs_f32() / timer.length.as_secs_f32()).clamp(0.0, 1.0) };
    // Short: the smallest tile has ~18 characters beside the menu button.
    let of = format!("{round} OF {}", plan.rounds);
    let (tone, subtitle, caption, warn, primary) = match (timer.phase, timer.run) {
        (_, Run::Idle) => (
            TONE_IDLE,
            "READY".to_string(),
            format!("{} rounds, then a {} break", plan.rounds, span(plan.long_break)),
            false,
            "START",
        ),
        (Phase::Focus, Run::Running) => (TONE_FOCUS, format!("FOCUS · {of}"), format!("until {}", wall(ends, hour24)), false, "PAUSE"),
        (phase, Run::Running) => (
            TONE_BREAK,
            phase_name(phase).to_uppercase(),
            format!("back at {}", wall(ends, hour24)),
            false,
            "PAUSE",
        ),
        (Phase::Focus, Run::Ready) => {
            let caption = if timer.done == 0 { "Break's over. Start when you're ready".to_string() } else { format!("Round {} of {} next", round, plan.rounds) };
            (TONE_WAITING, format!("READY · {of}"), caption, false, "START FOCUS")
        }
        (phase, Run::Ready) => (
            TONE_WAITING,
            format!("{} · READY", phase_name(phase).to_uppercase()),
            format!("Focus done. Take your {} break", span(timer.length)),
            false,
            "START BREAK",
        ),
        (phase, Run::Paused { hold }) => (
            TONE_WAITING,
            if phase == Phase::Focus { format!("PAUSED · {of}") } else { format!("{} · PAUSED", phase_name(phase).to_uppercase()) },
            away_short(hold).to_string(),
            hold.while_away(),
            "RESUME",
        ),
    };
    Tile {
        tone,
        subtitle,
        time: clock(left),
        progress,
        caption,
        caption_warn: warn,
        primary,
        can_skip: timer.run != Run::Idle,
        can_reset: timer.run != Run::Idle,
    }
}

/// "3 today · 1 h 15 min"; "No focus rounds yet today".
pub fn today(count: u32, seconds: u32) -> String {
    match count {
        0 => "No rounds yet today".to_string(),
        1 => format!("1 round today · {}", span(Duration::from_secs(seconds.into()))),
        n => format!("{n} rounds today · {}", span(Duration::from_secs(seconds.into()))),
    }
}

/// The tray tooltip line. Minutes only, so it changes rarely.
pub fn tray_status(timer: &Timer, plan: &Plan, now: NaiveDateTime, hour24: bool) -> String {
    let ends = wall(now + chrono::Duration::from_std(timer.remaining()).unwrap_or_default(), hour24);
    let round = round(timer, plan);
    match (timer.phase, timer.run) {
        (_, Run::Idle) => String::new(),
        (Phase::Focus, Run::Running) => format!("Pomodoro: focus until {ends} (round {round} of {})", plan.rounds),
        (_, Run::Running) => format!("Pomodoro: break until {ends}"),
        (Phase::Focus, Run::Ready) => format!("Pomodoro: round {round} of {} is ready to start", plan.rounds),
        (_, Run::Ready) => "Pomodoro: break is ready to start".to_string(),
        (Phase::Focus, Run::Paused { .. }) => format!("Pomodoro: focus paused, {} left", span(timer.remaining())),
        (_, Run::Paused { .. }) => "Pomodoro: break paused".to_string(),
    }
}

/// Tray menu items as (id, title).
pub fn tray_items(timer: &Timer, plan: &Plan) -> Vec<(&'static str, String)> {
    match (timer.phase, timer.run) {
        (_, Run::Idle) => vec![("toggle", format!("Start focus ({})", span(plan.focus)))],
        (Phase::Focus, Run::Running) => vec![("toggle", "Pause focus".to_string())],
        (_, Run::Running) => vec![("skip", "Skip break, start focus".to_string())],
        (Phase::Focus, Run::Ready) => vec![("toggle", format!("Start focus ({})", span(timer.length)))],
        (_, Run::Ready) => vec![
            ("toggle", format!("Start break ({})", span(timer.length))),
            ("skip", "Skip break, start focus".to_string()),
        ],
        (Phase::Focus, Run::Paused { .. }) => vec![("toggle", format!("Resume focus ({} left)", span(timer.remaining())))],
        (_, Run::Paused { .. }) => vec![("toggle", "Resume break".to_string()), ("skip", "Skip break, start focus".to_string())],
    }
}

/// Title and body for a phase change.
pub fn announce(event: &Event, timer: &Timer, plan: &Plan) -> Option<(String, String)> {
    match *event {
        Event::FocusDone { next, started, .. } => {
            let break_length = span(plan.length(next));
            let done = format!("Round {} of {} done.", timer.done.max(1).min(plan.rounds), plan.rounds);
            let kind = if next == Phase::LongBreak { "long break" } else { "break" };
            Some(if started {
                (format!("Time for a {kind}"), format!("{done} Your {break_length} {kind} has started."))
            } else {
                ("Focus done".to_string(), format!("{done} Start your {break_length} {kind} from the tray or the dashboard."))
            })
        }
        Event::BreakDone { started: true, .. } => {
            Some(("Back to focus".to_string(), format!("Break's over. Focus for {} has started.", span(plan.focus))))
        }
        Event::BreakDone { started: false, .. } => {
            Some(("Break's over".to_string(), "Start the next focus round from the tray or the dashboard when you're ready.".to_string()))
        }
        Event::Held(_) => None,
    }
}

/// What to tell someone who comes back to a timer that changed while they
/// were away.
pub fn welcome_back(timer: &Timer) -> Option<(String, String)> {
    match (timer.phase, timer.run) {
        (Phase::Focus, Run::Paused { hold }) if hold.while_away() => Some((
            "Focus is paused".to_string(),
            format!("Paused with {} left because {}. Resume from the tray or the dashboard.", clock(timer.remaining()), away_reason(hold)),
        )),
        (Phase::Focus, Run::Ready) => Some((
            "Break's over".to_string(),
            "It ended while you were away. Start the next focus round from the tray or the dashboard.".to_string(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::Presence;

    const S: Duration = Duration::from_secs(1);

    fn plan() -> Plan {
        Plan {
            focus: 25 * 60 * S,
            short_break: 5 * 60 * S,
            long_break: 15 * 60 * S,
            rounds: 4,
            auto_start_breaks: true,
            auto_start_focus: false,
        }
    }

    fn at(hour: u32, minute: u32) -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap().and_hms_opt(hour, minute, 0).unwrap()
    }

    #[test]
    fn clock_rounds_up_and_grows_hours() {
        assert_eq!(clock(25 * 60 * S), "25:00");
        assert_eq!(clock(Duration::from_millis(1)), "00:01");
        assert_eq!(clock(Duration::ZERO), "00:00");
        assert_eq!(clock(Duration::from_millis(59_001)), "01:00");
        assert_eq!(clock(3723 * S), "1:02:03");
    }

    #[test]
    fn spans_read_naturally() {
        assert_eq!(span(15 * S), "15 s");
        assert_eq!(span(5 * 60 * S), "5 min");
        assert_eq!(span(75 * 60 * S), "1 h 15 min");
        assert_eq!(span(120 * 60 * S), "2 h");
    }

    #[test]
    fn the_tile_says_what_runs_and_until_when() {
        let mut timer = Timer::new(&plan());
        let idle = tile(&timer, &plan(), at(10, 0), true);
        assert_eq!((idle.time.as_str(), idle.primary, idle.can_skip), ("25:00", "START", false));
        assert_eq!(idle.caption, "4 rounds, then a 15 min break");

        timer.start();
        timer.advance(60 * S, Duration::ZERO, Presence::Here, &plan());
        let running = tile(&timer, &plan(), at(10, 1), false);
        assert_eq!(running.subtitle, "FOCUS · 1 OF 4");
        assert_eq!(running.caption, "until 10:25 AM");
        assert_eq!((running.tone, running.primary), (TONE_FOCUS, "PAUSE"));
        assert!((running.progress - 0.04).abs() < 0.001);

        timer.advance(S, Duration::ZERO, Presence::Locked, &plan());
        let paused = tile(&timer, &plan(), at(10, 2), true);
        assert_eq!((paused.tone, paused.primary, paused.caption_warn), (TONE_WAITING, "RESUME", true));
        assert_eq!(paused.caption, "Paused: PC locked");
    }

    #[test]
    fn tray_lines_change_by_the_minute_not_the_second() {
        let mut timer = Timer::new(&plan());
        assert_eq!(tray_status(&timer, &plan(), at(10, 0), true), "");
        assert_eq!(tray_items(&timer, &plan()), vec![("toggle", "Start focus (25 min)".to_string())]);
        timer.start();
        assert_eq!(tray_status(&timer, &plan(), at(10, 0), true), "Pomodoro: focus until 10:25 (round 1 of 4)");
        timer.skip(&plan());
        assert_eq!(tray_items(&timer, &plan())[0].0, "skip");
    }

    #[test]
    fn alerts_and_welcome_back_explain_the_next_step() {
        let mut timer = Timer::new(&plan());
        timer.start();
        let events = timer.advance(25 * 60 * S, Duration::ZERO, Presence::Here, &plan());
        let (title, body) = announce(&events[0], &timer, &plan()).unwrap();
        assert_eq!(title, "Time for a break");
        assert_eq!(body, "Round 1 of 4 done. Your 5 min break has started.");

        let mut focus = Timer::new(&plan());
        focus.start();
        focus.advance(S, Duration::ZERO, Presence::Idle, &plan());
        let (title, body) = welcome_back(&focus).unwrap();
        assert_eq!(title, "Focus is paused");
        assert!(body.contains("24:59 left because you were away"), "{body}");
        focus.start();
        assert_eq!(welcome_back(&focus), None);
    }

    #[test]
    fn rounds_count_from_one_and_breaks_name_the_round_just_done() {
        let mut timer = Timer::new(&plan());
        assert_eq!(round(&timer, &plan()), 1);
        timer.start();
        timer.advance(25 * 60 * S, Duration::ZERO, Presence::Here, &plan());
        assert_eq!((timer.phase, round(&timer, &plan())), (Phase::ShortBreak, 1));
        timer.skip(&plan());
        assert_eq!(round(&timer, &plan()), 2);
    }

    #[test]
    fn today_line() {
        assert_eq!(today(0, 0), "No rounds yet today");
        assert_eq!(today(3, 4500), "3 rounds today · 1 h 15 min");
    }
}
