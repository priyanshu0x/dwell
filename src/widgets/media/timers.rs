//! User-requested playback schedules. The media worker owns the clock even
//! when the dashboard is hidden. Never use Toggle for a timed pause.
use super::model::{clock, position};
use super::source::{Command, Player, Snapshot, Source};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Debug)]
pub struct Segment {
    pub(super) key: String,
    title: String,
    artist: String,
    length: i32,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Sleep {
    pub until: Instant,
    pub player: Option<String>,
    pub label: String,
}

pub enum Change {
    Repeat(Option<Segment>),
    Timer(Option<Sleep>),
}

pub(super) fn seconds(input: &str, minutes: bool) -> Option<u32> {
    let input = input.trim();
    let mut total = 0u32;
    for (i, part) in input.split(':').enumerate() {
        if i > 2 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value = part.parse::<u32>().ok()?;
        if i > 0 && value >= 60 {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(value)?;
    }
    if minutes && !input.contains(':') {
        total.checked_mul(60)
    } else {
        Some(total)
    }
}

pub(super) fn repeat_range(first: &str, last: &str, length: i32) -> Result<(u32, u32), &'static str> {
    let (Some(start), Some(end)) = (seconds(first, false), seconds(last, false)) else {
        return Err("Enter seconds, m:ss or h:mm:ss.");
    };
    if end <= start {
        return Err("End time must be later than start time.");
    }
    if end > length.max(0) as u32 {
        return Err("End time exceeds the track length.");
    }
    Ok((start, end))
}

pub fn change(
    player: Option<&Player>,
    repeat: bool,
    clear: bool,
    first: &str,
    last: &str,
    all: bool,
    now: Instant,
) -> Result<Change, &'static str> {
    if clear {
        return Ok(if repeat { Change::Repeat(None) } else { Change::Timer(None) });
    }
    if repeat {
        let player = player
            .filter(|p| p.can_seek)
            .ok_or("Choose a player that supports seeking.")?;
        let length = player.timeline.map_or(0, |line| line.length as i32);
        let (start, end) = repeat_range(first, last, length)?;
        Ok(Change::Repeat(Some(Segment {
            key: player.key.clone(),
            title: player.title.clone(),
            artist: player.artist.clone(),
            length,
            start,
            end,
        })))
    } else {
        let duration = seconds(first, true)
            .filter(|s| (1..=86400).contains(s))
            .ok_or("Enter a duration from 0:01 to 24:00:00.")?;
        let (player, label) = if all {
            (None, "All players".to_string())
        } else {
            let p = player
                .filter(|p| !p.stream_only && p.can_toggle)
                .ok_or("Choose a player that supports pause.")?;
            (Some(p.key.clone()), p.app.clone())
        };
        Ok(Change::Timer(Some(Sleep {
            until: now + Duration::from_secs(duration.into()),
            player,
            label,
        })))
    }
}

impl Segment {
    fn track<'a>(&self, snapshot: &'a Snapshot) -> Option<(&'a Player, super::source::Timeline)> {
        let p = snapshot
            .players
            .iter()
            .find(|p| p.key == self.key && p.title == self.title && p.artist == self.artist && p.can_seek)?;
        let line = p.timeline?;
        (line.length as i32 == self.length).then_some((p, line))
    }
}

#[derive(Clone, PartialEq)]
struct Clip {
    range: Segment,
    end: bool,
    until: Instant,
    saved_position: f64,
    was_playing: bool,
}

#[derive(Clone, Default, PartialEq)]
pub struct Schedule {
    clip: Option<Clip>,
    pub repeat: Option<Segment>,
    pub sleep: Option<Sleep>,
}

impl Schedule {
    pub fn listening(&self) -> i32 {
        self.clip.as_ref().map_or(0, |clip| if clip.end { 2 } else { 1 })
    }

    pub fn countdown(&self, now: Instant) -> String {
        self.sleep.as_ref().map_or_else(String::new, |s| {
            clock(s.until.saturating_duration_since(now).as_secs_f64().ceil())
        })
    }
}

#[derive(Default)]
pub struct Timers {
    pub schedule: Schedule,
    check: Option<Instant>,
    start: bool,
    last_seek: Option<Instant>,
}

impl Timers {
    pub fn apply(&mut self, change: Change, now: Instant) {
        match change {
            Change::Timer(timer) => self.schedule.sleep = timer,
            Change::Repeat(segment) => {
                self.check = segment.as_ref().map(|_| now);
                self.start = segment.is_some();
                self.last_seek = None;
                self.schedule.repeat = segment;
            }
        }
    }

    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.schedule
            .clip
            .as_ref()
            .map(|clip| clip.until)
            .or(self.check)
            .into_iter()
            .chain(self.schedule.sleep.as_ref().map(|s| s.until))
            .min()
            .map(|t| t.saturating_duration_since(now))
    }

    // Preview through the existing player. Leave the actual repeat unchanged.
    pub fn listen(&mut self, source: &mut dyn Source, range: Segment, end: bool) -> Result<(), String> {
        let snapshot = source.read();
        let (p, line) = range.track(&snapshot).ok_or("The track changed. Reopen Repeat.")?;
        if !p.playing && !p.can_toggle {
            return Err("This player cannot start a preview.".into());
        }
        let rate = if line.rate.is_finite() && line.rate > 0.0 {
            line.rate
        } else {
            1.0
        };
        let span = (range.end - range.start).min(2) as f64;
        let from = if end { range.end as f64 - span } else { range.start as f64 };
        // Return just before EOF to keep the player from advancing its queue.
        let margin = if from + span >= line.length { 0.15 } else { 0.0 };
        // Switching from A to B mid-preview must not replace the return point.
        let (saved_position, was_playing) = match &self.schedule.clip {
            Some(old) if old.range.key == p.key && old.range.track(&snapshot).is_some() => (old.saved_position, old.was_playing),
            Some(_) => return Err("Finish the current preview first.".into()),
            None => (position(&line, p.playing, Instant::now()), p.playing),
        };
        source.run(Some(&p.key), &Command::Seek(from))?;
        if !p.playing {
            if let Err(error) = source.run(Some(&p.key), &Command::Play) {
                let _ = source.run(Some(&p.key), &Command::Seek(saved_position));
                return Err(error);
            }
        }
        self.schedule.clip = Some(Clip {
            range,
            end,
            saved_position,
            was_playing,
            until: Instant::now() + Duration::from_secs_f64((span / rate - margin).clamp(0.05, 10.0)),
        });
        Ok(())
    }

    pub fn finish_clip(&mut self, source: &mut dyn Source, failures: &mut Vec<String>) {
        if self.schedule.clip.is_some() {
            let current = source.read();
            self.restore(source, &current, failures);
        }
    }

    fn restore(&mut self, source: &mut dyn Source, snapshot: &Snapshot, failures: &mut Vec<String>) {
        let Some(clip) = self.schedule.clip.take() else { return };
        // Never seek the next song or resume a player the listener paused.
        let Some((player, _)) = clip.range.track(snapshot) else {
            return;
        };
        if !clip.was_playing {
            if let Err(error) = source.run(Some(&player.key), &Command::Pause) {
                failures.push(error);
            }
        }
        if let Err(error) = source.run(Some(&player.key), &Command::Seek(clip.saved_position)) {
            failures.push(error);
        }
        if self.schedule.repeat.is_some() {
            self.check = Some(Instant::now() + Duration::from_millis(150));
        }
    }

    // Always act on a fresh snapshot, including at expiry while hidden.
    pub fn tick(&mut self, source: &mut dyn Source, snapshot: &Snapshot, now: Instant, failures: &mut Vec<String>) -> bool {
        let mut sent = false;
        if let Some(clip) = &self.schedule.clip {
            let sleeping = self
                .schedule
                .sleep
                .as_ref()
                .is_some_and(|s| now >= s.until && s.player.as_ref().is_none_or(|k| k == &clip.range.key));
            if now >= clip.until || sleeping {
                self.restore(source, snapshot, failures);
                sent = true;
            }
        }
        if let Some(sleep) = self.schedule.sleep.take_if(|s| now >= s.until) {
            let matches = |key: &str| sleep.player.as_deref().is_none_or(|target| target == key);
            if self.schedule.repeat.as_ref().is_some_and(|r| matches(&r.key)) {
                self.apply(Change::Repeat(None), now);
            }
            for player in &snapshot.players {
                if player.playing && !player.stream_only && player.can_toggle && matches(&player.key) {
                    if let Err(error) = source.run(Some(&player.key), &Command::Pause) {
                        failures.push(error);
                    }
                    sent = true;
                }
            }
        }
        if self.schedule.clip.is_some() || sent {
            return sent;
        }
        let Some(segment) = &self.schedule.repeat else { return sent };
        let Some((p, line)) = segment.track(snapshot) else {
            self.apply(Change::Repeat(None), now);
            return sent;
        };
        let at = position(&line, p.playing, now);
        let rate = if line.rate.is_finite() && line.rate > 0.0 {
            line.rate
        } else {
            1.0
        };
        // Allow a small transport margin at EOF, before a player advances.
        let end = segment.end as f64 - if segment.end == segment.length as u32 { 0.12 } else { 0.0 };
        let mut remaining = (end - at) / rate;
        if std::mem::take(&mut self.start) || (p.playing && (remaining <= 0.01 || at + 0.1 < segment.start as f64)) {
            if self
                .last_seek
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(350))
            {
                self.check = Some(now + Duration::from_millis(100));
                return sent;
            }
            if let Err(error) = source.run(Some(&p.key), &Command::Seek(segment.start as f64)) {
                failures.push(error);
                self.apply(Change::Repeat(None), now);
                return sent;
            }
            sent = true;
            self.last_seek = Some(now);
            remaining = (end - segment.start as f64) / rate;
        }
        let delay = if p.playing { remaining.clamp(0.02, 5.0) } else { 5.0 };
        self.check = Some(now + Duration::from_secs_f64(delay));
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::super::source::{Timeline, Volume};
    use super::*;

    #[derive(Default)]
    struct PlayerLog(Vec<(String, Command)>);
    impl Source for PlayerLog {
        fn read(&mut self) -> Snapshot {
            unreachable!()
        }
        fn volume(&mut self) -> Option<Volume> {
            None
        }
        fn run(&mut self, key: Option<&str>, cmd: &Command) -> Result<(), String> {
            self.0.push((key.unwrap().into(), cmd.clone()));
            Ok(())
        }
    }

    fn track(key: &str, at: Instant) -> Player {
        Player {
            key: key.into(),
            app: key.into(),
            title: "First".into(),
            artist: String::new(),
            album: String::new(),
            playing: true,
            stream_only: false,
            local_video: false,
            can_toggle: true,
            can_next: false,
            can_previous: false,
            can_seek: true,
            timeline: Some(Timeline {
                position: 5.0,
                length: 4000.0,
                rate: 1.0,
                at,
                stamp: 1,
            }),
            cover: None,
        }
    }

    #[test]
    fn repeat_requires_a_positive_range_even_with_mixed_time_formats() {
        for (start, end) in [("1:20", "79"), ("80", "1:20"), ("1:00:00", "59:59"), ("0", "0")] {
            assert_eq!(repeat_range(start, end, 4000), Err("End time must be later than start time."));
        }
        assert_eq!(repeat_range("1:20", "81", 81), Ok((80, 81)));
        assert_eq!(repeat_range("1:20", "82", 81), Err("End time exceeds the track length."));
    }

    #[test]
    fn times_and_bounds() {
        assert_eq!(seconds("1:02:03", false), Some(3723));
        assert_eq!(seconds("90", false), Some(90));
        assert_eq!(seconds("90", true), Some(5400));
        for invalid in ["", "-3", "2:60", ":01", "0:1:2:3", "9999999999999"] {
            assert_eq!(seconds(invalid, false), None);
        }
        let now = Instant::now();
        let p = track("a", now);
        for (a, b) in [("1", "1"), ("10", "5"), ("1:00:00", "2:00:00")] {
            assert!(change(Some(&p), true, false, a, b, false, now).is_err());
        }
        assert!(change(Some(&p), false, false, "0", "", false, now).is_err());
    }

    #[test]
    fn repeat_tracks_rate_and_stops_on_new_song() {
        let now = Instant::now();
        let mut timers = Timers::default();
        let mut log = PlayerLog::default();
        let mut snapshot = Snapshot {
            players: vec![track("a", now)],
            ..Default::default()
        };
        snapshot.players[0].timeline.as_mut().unwrap().rate = 2.0;
        timers.apply(
            change(snapshot.players.first(), true, false, "5", "9", false, now).unwrap(),
            now,
        );
        timers.tick(&mut log, &snapshot, now, &mut vec![]);
        assert_eq!(timers.wait(now), Some(Duration::from_secs(2)));
        timers.tick(&mut log, &snapshot, now + Duration::from_secs(2), &mut vec![]);
        assert_eq!(log.0, vec![("a".into(), Command::Seek(5.0)); 2]);
        snapshot.players[0].title = "Second".into();
        timers.tick(&mut log, &snapshot, now + Duration::from_secs(4), &mut vec![]);
        assert!(timers.wait(now).is_none());
        assert_eq!(log.0.len(), 2);
    }

    #[test]
    fn sleep_pauses_only_requested_playing_sessions_once() {
        let now = Instant::now();
        let mut snapshot = Snapshot {
            players: vec![track("a", now), track("b", now), track("paused", now), track("stream", now)],
            ..Default::default()
        };
        snapshot.players[2].playing = false;
        snapshot.players[3].stream_only = true;
        for all in [true, false] {
            let mut timers = Timers::default();
            let mut log = PlayerLog::default();
            timers.apply(
                change(snapshot.players.first(), false, false, "0:04", "", all, now).unwrap(),
                now,
            );
            timers.tick(&mut log, &snapshot, now, &mut vec![]);
            assert!(log.0.is_empty());
            timers.apply(
                change(snapshot.players.first(), true, false, "5", "9", false, now).unwrap(),
                now,
            );
            timers.tick(&mut log, &snapshot, now + Duration::from_secs(4), &mut vec![]);
            timers.tick(&mut log, &snapshot, now + Duration::from_secs(5), &mut vec![]);
            assert_eq!(log.0.len(), if all { 2 } else { 1 });
            assert_eq!(log.0[0], ("a".into(), Command::Pause));
            assert!(log.0.iter().all(|(_, cmd)| cmd == &Command::Pause));
            assert!(timers.wait(now).is_none());
        }
    }
}
