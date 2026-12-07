//! The pomodoro state machine. No clocks and no I/O: the widget feeds it
//! elapsed time and presence, so every rule here is unit-tested.
//!
//! Rules that differ from a plain countdown:
//! - Focus only counts while someone is here. It pauses when the workstation
//!   locks, the idle dashboard is up or the PC sleeps, and never resumes by
//!   itself; breaks keep running through all of that, sleep included.
//! - A phase keeps the length it started with; changed settings apply from
//!   the next phase (or at once when nothing is running).
//! - Only a focus phase that runs out counts as done. Skipping earns nothing.

use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Focus,
    ShortBreak,
    LongBreak,
}

impl Phase {
    pub fn is_break(self) -> bool {
        self != Phase::Focus
    }
}

/// Why a phase stands still.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hold {
    /// Paused by hand.
    User,
    Locked,
    /// The idle dashboard came up while nobody was at the machine.
    Away,
    Asleep,
    /// Dwell (or Windows) restarted mid-focus; nobody knows what happened since.
    Restarted,
}

impl Hold {
    /// Held because the user wasn't there, rather than by their choice.
    pub fn while_away(self) -> bool {
        self != Hold::User
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Run {
    /// No session: the next press starts the first focus of a cycle.
    Idle,
    /// The next phase is set up and waits for the user to start it.
    Ready,
    Running,
    Paused { hold: Hold },
}

/// Lengths and cadence, from the settings slice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub focus: Duration,
    pub short_break: Duration,
    pub long_break: Duration,
    /// Focus phases before a long break.
    pub rounds: u32,
    pub auto_start_breaks: bool,
    pub auto_start_focus: bool,
}

impl Plan {
    pub fn length(&self, phase: Phase) -> Duration {
        match phase {
            Phase::Focus => self.focus,
            Phase::ShortBreak => self.short_break,
            Phase::LongBreak => self.long_break,
        }
    }
}

/// What happened during `advance`, for alerts and the session log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A focus phase ran out. `next` is the break that follows; `started`
    /// says whether it is already running.
    FocusDone { length: Duration, next: Phase, started: bool },
    /// A break ran out; `started` says whether focus is already running.
    BreakDone { long: bool, started: bool },
    /// Running focus stopped because the user went away.
    Held(Hold),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timer {
    pub phase: Phase,
    #[serde(flatten)]
    pub run: Run,
    #[serde(with = "millis")]
    pub elapsed: Duration,
    /// Fixed when the phase began.
    #[serde(with = "millis")]
    pub length: Duration,
    /// Focus phases completed since the last long break or reset.
    pub done: u32,
}

impl Timer {
    pub fn new(plan: &Plan) -> Timer {
        Timer { phase: Phase::Focus, run: Run::Idle, elapsed: Duration::ZERO, length: plan.focus, done: 0 }
    }

    pub fn remaining(&self) -> Duration {
        self.length.saturating_sub(self.elapsed)
    }

    pub fn running(&self) -> bool {
        self.run == Run::Running
    }

    /// Start, resume, or start the phase that is ready.
    pub fn start(&mut self) {
        if self.run != Run::Running {
            self.run = Run::Running;
        }
    }

    pub fn pause(&mut self) {
        if self.run == Run::Running {
            self.run = Run::Paused { hold: Hold::User };
        }
    }

    /// The one button: start what waits, pause what runs.
    pub fn toggle(&mut self) {
        if self.running() {
            self.pause();
        } else {
            self.start();
        }
    }

    /// Moves to the next phase without credit and runs it: the user is here
    /// and asked for it.
    pub fn skip(&mut self, plan: &Plan) {
        match self.phase {
            Phase::Focus => {
                let next = if self.done >= plan.rounds { Phase::LongBreak } else { Phase::ShortBreak };
                self.enter(next, plan, Run::Running);
            }
            Phase::ShortBreak => self.enter(Phase::Focus, plan, Run::Running),
            Phase::LongBreak => {
                self.done = 0;
                self.enter(Phase::Focus, plan, Run::Running);
            }
        }
    }

    pub fn reset(&mut self, plan: &Plan) {
        *self = Timer::new(plan);
    }

    /// New settings: a phase that hasn't started takes the new length now;
    /// a started one keeps its own.
    pub fn replan(&mut self, plan: &Plan) {
        if matches!(self.run, Run::Idle | Run::Ready) {
            self.length = plan.length(self.phase);
            self.elapsed = Duration::ZERO;
        }
    }

    fn enter(&mut self, phase: Phase, plan: &Plan, run: Run) {
        self.phase = phase;
        self.length = plan.length(phase);
        self.elapsed = Duration::ZERO;
        self.run = run;
    }

    /// Moves time forward by one beat. `awake` and `asleep` are the time since
    /// the previous call; sleep is assumed to come after the awake part.
    pub fn advance(&mut self, awake: Duration, asleep: Duration, presence: super::Presence, plan: &Plan) -> Vec<Event> {
        use super::Presence;
        let mut events = Vec::new();
        if !self.running() {
            return events;
        }
        let away = match presence {
            _ if !asleep.is_zero() => Some(Hold::Asleep),
            Presence::Here => None,
            Presence::Idle => Some(Hold::Away),
            Presence::Locked => Some(Hold::Locked),
        };
        // Focus counts the awake part only; a break counts everything.
        let mut credit = if self.phase.is_break() { awake + asleep } else { awake };
        // Bounded: focus never starts on its own while away, so a long sleep
        // ends at most one focus and one break.
        for _ in 0..4 {
            if !self.running() {
                break;
            }
            let room = self.remaining();
            if credit < room {
                self.elapsed += credit;
                break;
            }
            credit -= room;
            self.elapsed = self.length;
            match self.phase {
                Phase::Focus => {
                    self.done += 1;
                    let next = if self.done >= plan.rounds { Phase::LongBreak } else { Phase::ShortBreak };
                    let started = plan.auto_start_breaks;
                    events.push(Event::FocusDone { length: self.length, next, started });
                    self.enter(next, plan, if started { Run::Running } else { Run::Ready });
                    // Breaks count sleep; the rest of this beat's sleep is break time.
                    if away == Some(Hold::Asleep) {
                        credit += asleep;
                    }
                }
                Phase::ShortBreak | Phase::LongBreak => {
                    let long = self.phase == Phase::LongBreak;
                    if long {
                        self.done = 0;
                    }
                    let started = plan.auto_start_focus && away.is_none();
                    events.push(Event::BreakDone { long, started });
                    self.enter(Phase::Focus, plan, if started { Run::Running } else { Run::Ready });
                }
            }
        }
        if let Some(hold) = away {
            if self.phase == Phase::Focus && self.running() {
                self.run = Run::Paused { hold };
                events.push(Event::Held(hold));
            }
        }
        events
    }

    /// The state after Dwell was not running for `gap` of wall-clock time.
    /// Focus can't know what happened, so it waits paused; a break counts the
    /// gap and, if that finished it, focus waits ready.
    pub fn restored(mut self, gap: Duration, plan: &Plan) -> Timer {
        if !self.running() {
            return self;
        }
        if self.phase == Phase::Focus {
            self.run = Run::Paused { hold: Hold::Restarted };
            return self;
        }
        if gap < self.remaining() {
            self.elapsed += gap;
        } else {
            if self.phase == Phase::LongBreak {
                self.done = 0;
            }
            self.enter(Phase::Focus, plan, Run::Ready);
        }
        self
    }
}

mod millis {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;

    pub fn serialize<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(value.as_millis() as u64)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        u64::deserialize(deserializer).map(Duration::from_millis)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Presence::{self, *};
    use super::*;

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

    fn run(timer: &mut Timer, seconds: u64, presence: Presence) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..seconds {
            events.extend(timer.advance(S, Duration::ZERO, presence, &plan()));
        }
        events
    }

    fn started() -> Timer {
        let mut timer = Timer::new(&plan());
        timer.start();
        timer
    }

    #[test]
    fn idle_timer_does_not_move() {
        let mut timer = Timer::new(&plan());
        assert!(run(&mut timer, 60, Here).is_empty());
        assert_eq!(timer.elapsed, Duration::ZERO);
        assert_eq!(timer.remaining(), 25 * 60 * S);
    }

    #[test]
    fn focus_runs_out_into_a_running_break() {
        let mut timer = started();
        let events = run(&mut timer, 25 * 60, Here);
        assert_eq!(events, vec![Event::FocusDone { length: 25 * 60 * S, next: Phase::ShortBreak, started: true }]);
        assert_eq!((timer.phase, timer.run, timer.done), (Phase::ShortBreak, Run::Running, 1));
    }

    #[test]
    fn a_break_ends_with_focus_ready_unless_asked_to_start_it() {
        let mut timer = started();
        run(&mut timer, 30 * 60, Here);
        assert_eq!((timer.phase, timer.run), (Phase::Focus, Run::Ready));
        assert_eq!(timer.remaining(), 25 * 60 * S);

        let auto = Plan { auto_start_focus: true, ..plan() };
        let mut timer = started();
        for _ in 0..30 * 60 {
            timer.advance(S, Duration::ZERO, Here, &auto);
        }
        assert_eq!((timer.phase, timer.run), (Phase::Focus, Run::Running));
    }

    #[test]
    fn breaks_wait_when_not_auto_started() {
        let manual = Plan { auto_start_breaks: false, ..plan() };
        let mut timer = started();
        for _ in 0..26 * 60 {
            timer.advance(S, Duration::ZERO, Here, &manual);
        }
        assert_eq!((timer.phase, timer.run, timer.elapsed), (Phase::ShortBreak, Run::Ready, Duration::ZERO));
    }

    #[test]
    fn every_fourth_focus_earns_the_long_break_and_it_resets_the_count() {
        let mut timer = started();
        for round in 1..=4 {
            run(&mut timer, 25 * 60, Here);
            let expected = if round == 4 { Phase::LongBreak } else { Phase::ShortBreak };
            assert_eq!(timer.phase, expected, "round {round}");
            timer.skip(&plan());
        }
        assert_eq!((timer.phase, timer.done), (Phase::Focus, 0));
    }

    #[test]
    fn locking_pauses_running_focus_and_unlocking_does_not_resume() {
        let mut timer = started();
        run(&mut timer, 60, Here);
        let events = run(&mut timer, 1, Locked);
        assert_eq!(events, vec![Event::Held(Hold::Locked)]);
        assert_eq!(timer.run, Run::Paused { hold: Hold::Locked });
        let at = timer.elapsed;
        run(&mut timer, 600, Locked);
        run(&mut timer, 600, Here);
        assert_eq!((timer.elapsed, timer.run), (at, Run::Paused { hold: Hold::Locked }));
        timer.start();
        run(&mut timer, 10, Here);
        assert_eq!(timer.elapsed, at + 10 * S);
    }

    #[test]
    fn the_idle_dashboard_pauses_focus_too() {
        let mut timer = started();
        assert_eq!(run(&mut timer, 1, Idle), vec![Event::Held(Hold::Away)]);
        assert_eq!(timer.run, Run::Paused { hold: Hold::Away });
    }

    #[test]
    fn breaks_keep_running_while_away() {
        let mut timer = started();
        timer.skip(&plan());
        run(&mut timer, 60, Locked);
        run(&mut timer, 60, Idle);
        assert_eq!((timer.phase, timer.run, timer.elapsed), (Phase::ShortBreak, Run::Running, 120 * S));
    }

    #[test]
    fn a_break_ending_while_away_leaves_focus_ready_even_with_auto_start() {
        let auto = Plan { auto_start_focus: true, ..plan() };
        let mut timer = started();
        timer.skip(&auto);
        let mut events = Vec::new();
        for _ in 0..5 * 60 {
            events.extend(timer.advance(S, Duration::ZERO, Locked, &auto));
        }
        assert_eq!(events, vec![Event::BreakDone { long: false, started: false }]);
        assert_eq!((timer.phase, timer.run), (Phase::Focus, Run::Ready));
    }

    #[test]
    fn a_user_pause_stays_a_user_pause_through_a_lock() {
        let mut timer = started();
        timer.pause();
        assert!(run(&mut timer, 5, Locked).is_empty());
        assert_eq!(timer.run, Run::Paused { hold: Hold::User });
    }

    #[test]
    fn sleep_pauses_focus_after_crediting_the_awake_part() {
        let mut timer = started();
        let events = timer.advance(S, 3600 * S, Here, &plan());
        assert_eq!(events, vec![Event::Held(Hold::Asleep)]);
        assert_eq!((timer.elapsed, timer.run), (S, Run::Paused { hold: Hold::Asleep }));
    }

    #[test]
    fn sleep_counts_as_break_time() {
        let mut timer = started();
        timer.skip(&plan());
        timer.advance(S, 120 * S, Here, &plan());
        assert_eq!((timer.phase, timer.elapsed, timer.run), (Phase::ShortBreak, 121 * S, Run::Running));
        // Sleeping through the end of the break: focus waits.
        let events = timer.advance(S, 3600 * S, Here, &plan());
        assert_eq!(events, vec![Event::BreakDone { long: false, started: false }]);
        assert_eq!((timer.phase, timer.run), (Phase::Focus, Run::Ready));
    }

    #[test]
    fn focus_finishing_just_before_sleep_puts_the_sleep_into_the_break() {
        let mut timer = started();
        run(&mut timer, 25 * 60 - 1, Here);
        let events = timer.advance(2 * S, 60 * S, Here, &plan());
        assert_eq!(events[0], Event::FocusDone { length: 25 * 60 * S, next: Phase::ShortBreak, started: true });
        assert_eq!((timer.phase, timer.elapsed), (Phase::ShortBreak, 61 * S));
    }

    #[test]
    fn skipping_earns_nothing_and_runs_the_next_phase() {
        let mut timer = Timer::new(&plan());
        timer.skip(&plan());
        assert_eq!((timer.phase, timer.run, timer.done), (Phase::ShortBreak, Run::Running, 0));
        timer.skip(&plan());
        assert_eq!((timer.phase, timer.run), (Phase::Focus, Run::Running));
    }

    #[test]
    fn reset_forgets_the_cycle() {
        let mut timer = started();
        run(&mut timer, 25 * 60 + 10, Here);
        timer.reset(&plan());
        assert_eq!(timer, Timer::new(&plan()));
    }

    #[test]
    fn new_lengths_apply_to_phases_that_have_not_started() {
        let longer = Plan { focus: 50 * 60 * S, ..plan() };
        let mut idle = Timer::new(&plan());
        idle.replan(&longer);
        assert_eq!(idle.length, 50 * 60 * S);
        let mut running = started();
        running.replan(&longer);
        assert_eq!(running.length, 25 * 60 * S);
    }

    #[test]
    fn restart_pauses_focus_and_lets_breaks_catch_up() {
        let mut focus = started();
        run(&mut focus, 90, Here);
        let restored = focus.restored(3600 * S, &plan());
        assert_eq!((restored.run, restored.elapsed), (Run::Paused { hold: Hold::Restarted }, 90 * S));

        let mut rest = started();
        rest.skip(&plan());
        assert_eq!(rest.restored(60 * S, &plan()).elapsed, 60 * S);
        let over = rest.restored(3600 * S, &plan());
        assert_eq!((over.phase, over.run), (Phase::Focus, Run::Ready));
    }

    #[test]
    fn the_saved_form_round_trips() {
        let mut timer = started();
        run(&mut timer, 7, Here);
        timer.pause();
        let text = serde_json::to_string(&timer).unwrap();
        assert!(text.contains("\"state\":\"paused\"") && text.contains("\"elapsed\":7000"), "{text}");
        assert_eq!(serde_json::from_str::<Timer>(&text).unwrap(), timer);
    }
}
