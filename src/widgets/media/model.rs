//! What the tile shows, worked out from the last thing the OS reported, the
//! clock, and what the user just pressed. No OS calls and no Slint here.
//!
//! A press shows at once (the button flips, the bar jumps) and the command
//! goes to the player; the player's next report replaces the guess. A guess
//! the player never confirms is dropped after `HOPE`, so the tile cannot
//! stay wrong.

use super::source::{Command, Cover, Player, Snapshot, Timeline, Volume};
use std::time::{Duration, Instant};

/// How long a press is believed without the player confirming it. Players
/// answer within a few hundred milliseconds; browsers can take over a second.
pub const HOPE: Duration = Duration::from_millis(2500);
/// How long a failure stays in the tile.
pub const STATUS_FOR: Duration = Duration::from_secs(6);

pub const STATE_UNAVAILABLE: i32 = 0;
pub const STATE_NOTHING: i32 = 1;
pub const STATE_PLAYER: i32 = 2;

/// "3:07", "1:02:45".
pub fn clock(seconds: f64) -> String {
    let total = if seconds.is_finite() { seconds.max(0.0) as u64 } else { 0 };
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// Where the track is at `now`: a playing one has moved on since its last
/// report. Never outside the track.
pub fn position(timeline: &Timeline, playing: bool, now: Instant) -> f64 {
    let moved = if playing { now.saturating_duration_since(timeline.at).as_secs_f64() * timeline.rate } else { 0.0 };
    let at = (timeline.position + moved).max(0.0);
    if timeline.length > 0.0 { at.min(timeline.length) } else { at }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Toggle,
    Next,
    Previous,
    Mute,
    /// Show and control the next player in the list.
    Switch,
    /// 0..1 of the track.
    Seek(f32),
    /// 0..1.
    Volume(f32),
}

#[derive(Clone, Copy, Debug)]
struct Hope<T> {
    value: T,
    until: Instant,
}

impl<T: Copy> Hope<T> {
    fn new(value: T, now: Instant) -> Option<Hope<T>> {
        Some(Hope { value, until: now + HOPE })
    }
}

#[derive(Debug, Default)]
pub struct Model {
    /// The player the user switched to; `None` follows the OS.
    chosen: Option<String>,
    /// The player the guesses below are about.
    hoped: Option<String>,
    playing: Option<Hope<bool>>,
    /// The guessed timeline and the stamp of the report it replaces.
    timeline: Option<Hope<(Timeline, u64)>>,
    volume: Option<Hope<f32>>,
    muted: Option<Hope<bool>>,
    status: Option<(String, Instant)>,
    /// The shown player as it was at the last look.
    seen: Option<Seen>,
    /// Where a track stopped, for a player that paused without saying
    /// where: its last position report is from while it played.
    stopped: Option<(Timeline, u64)>,
}

#[derive(Debug)]
struct Seen {
    key: String,
    playing: bool,
    stamp: Option<u64>,
    at: Instant,
}

/// Looks further apart than this mean the tile was not on screen, and a
/// pause seen after it could have happened at any time in between.
const LOOK_GAP: Duration = Duration::from_millis(2500);

#[derive(Clone, Debug, Default)]
pub struct View {
    pub state: i32,
    pub subtitle: String,
    /// The empty state's two lines.
    pub empty_title: String,
    pub empty_body: String,
    pub track: String,
    /// The artist, or the app when the player names none.
    pub who: String,
    pub album: String,
    pub cover: Option<Cover>,
    pub playing: bool,
    pub stream_only: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub timed: bool,
    pub progress: f32,
    pub position: String,
    pub length: String,
    pub length_seconds: i32,
    pub has_volume: bool,
    pub volume: f32,
    pub muted: bool,
    pub players: i32,
    pub player_index: i32,
    pub status: String,
}

impl Model {
    /// The player to show: the user's choice while it exists, else the one
    /// the OS calls current, else one that plays, else the first.
    fn pick(&self, snapshot: &Snapshot) -> Option<usize> {
        let players = &snapshot.players;
        self.chosen
            .as_ref()
            .and_then(|key| players.iter().position(|player| &player.key == key))
            .or(snapshot.current.filter(|index| *index < players.len()))
            .or_else(|| players.iter().position(|player| player.playing))
            .or(if players.is_empty() { None } else { Some(0) })
    }

    fn hopes_for(&self, player: &Player) -> bool {
        self.hoped.as_deref() == Some(player.key.as_str())
    }

    fn shown_playing(&self, player: &Player) -> bool {
        self.playing.filter(|_| self.hopes_for(player)).map_or(player.playing, |hope| hope.value)
    }

    fn shown_timeline(&self, player: &Player) -> Option<Timeline> {
        let stamp = player.timeline.map(|timeline| timeline.stamp);
        let stopped = self.stopped.filter(|(_, at)| !player.playing && Some(*at) == stamp && self.seen.as_ref().is_some_and(|seen| seen.key == player.key));
        self.timeline.filter(|_| self.hopes_for(player)).map(|hope| hope.value.0).or(stopped.map(|(timeline, _)| timeline)).or(player.timeline)
    }

    fn shown_volume(&self, volume: Option<Volume>) -> Option<Volume> {
        volume.map(|real| Volume {
            level: self.volume.map_or(real.level, |hope| hope.value),
            muted: self.muted.map_or(real.muted, |hope| hope.value),
        })
    }

    fn forget_player_hopes(&mut self) {
        (self.hoped, self.playing, self.timeline) = (None, None, None);
    }

    /// Drops guesses the player confirmed, guesses about a player that is no
    /// longer shown, and guesses nobody confirmed in time.
    pub fn settle(&mut self, snapshot: &Snapshot, volume: Option<Volume>, now: Instant) {
        let shown = self.pick(snapshot).map(|index| &snapshot.players[index]);
        if self.chosen.is_some() && !snapshot.players.iter().any(|player| Some(&player.key) == self.chosen.as_ref()) {
            self.chosen = None;
        }
        self.look(shown, now);
        match shown {
            Some(player) if self.hopes_for(player) => {
                if self.playing.is_some_and(|hope| hope.value == player.playing || now >= hope.until) {
                    self.playing = None;
                }
                let stamp = player.timeline.map(|timeline| timeline.stamp);
                if self.timeline.is_some_and(|hope| Some(hope.value.1) != stamp || now >= hope.until) {
                    self.timeline = None;
                }
            }
            _ => self.forget_player_hopes(),
        }
        if self.volume.is_some_and(|hope| now >= hope.until || volume.is_none_or(|real| (real.level - hope.value).abs() < 0.011)) {
            self.volume = None;
        }
        if self.muted.is_some_and(|hope| now >= hope.until || volume.is_none_or(|real| real.muted == hope.value)) {
            self.muted = None;
        }
        if self.status.as_ref().is_some_and(|(_, since)| now.saturating_duration_since(*since) >= STATUS_FOR) {
            self.status = None;
        }
    }

    /// Notices a pause between two looks. The player's position report is
    /// then usually still the one from while it played, so the track is
    /// where it had got to by now, not where that report says.
    fn look(&mut self, shown: Option<&Player>, now: Instant) {
        let Some(player) = shown else {
            (self.seen, self.stopped) = (None, None);
            return;
        };
        let stamp = player.timeline.map(|timeline| timeline.stamp);
        let same = self.seen.as_ref().is_some_and(|seen| seen.key == player.key && seen.stamp == stamp);
        if player.playing || !same {
            self.stopped = None;
        }
        let just_paused = same && !player.playing && self.seen.as_ref().is_some_and(|seen| seen.playing && now.saturating_duration_since(seen.at) < LOOK_GAP);
        if let (true, Some(timeline)) = (just_paused, player.timeline) {
            self.stopped = Some((Timeline { position: position(&timeline, true, now), at: now, ..timeline }, timeline.stamp));
        }
        self.seen = Some(Seen { key: player.key.clone(), playing: player.playing, stamp, at: now });
    }

    /// A command failed: what was guessed is not true.
    pub fn fail(&mut self, message: String, now: Instant) {
        self.forget_player_hopes();
        (self.volume, self.muted) = (None, None);
        self.status = Some((message, now));
    }

    /// Takes a press: shows its effect now and returns what to send.
    pub fn act(&mut self, action: Action, snapshot: &Snapshot, volume: Option<Volume>, now: Instant) -> Option<(Option<String>, Command)> {
        // Output commands always target the desktop's current device,
        // even when a different player is pinned.
        match action {
            Action::Volume(level) => {
                volume?;
                let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { return None };
                self.volume = Hope::new(level, now);
                // Moving the slider is asking for sound, as in Windows' own.
                self.muted = Hope::new(false, now);
                return Some((None, Command::Volume(level)));
            }
            Action::Mute => {
                let muted = !self.shown_volume(volume)?.muted;
                self.muted = Hope::new(muted, now);
                return Some((None, Command::Mute(muted)));
            }
            _ => {}
        }
        let index = self.pick(snapshot)?;
        let player = &snapshot.players[index];
        if player.stream_only && action != Action::Switch {
            return None;
        }
        if !self.hopes_for(player) {
            self.forget_player_hopes();
            self.hoped = Some(player.key.clone());
        }
        let command = match action {
            Action::Toggle => {
                let playing = self.shown_playing(player);
                // Keep the bar where it is: without this a pause would
                // snap back to the last reported position, and a play
                // would count the paused time as played.
                if let Some(timeline) = self.shown_timeline(player) {
                    let here = Timeline { position: position(&timeline, playing, now), at: now, ..timeline };
                    self.timeline = Hope::new((here, player.timeline.map_or(0, |real| real.stamp)), now);
                }
                self.playing = Hope::new(!playing, now);
                Command::Toggle
            }
            Action::Next => Command::Next,
            Action::Previous => Command::Previous,
            Action::Seek(place) => {
                let timeline = self.shown_timeline(player).filter(|timeline| timeline.length > 0.0)?;
                let place = if place.is_finite() { f64::from(place.clamp(0.0, 1.0)) } else { return None };
                let target = place * timeline.length;
                let there = Timeline { position: target, at: now, ..timeline };
                self.timeline = Hope::new((there, player.timeline.map_or(0, |real| real.stamp)), now);
                Command::Seek(target)
            }
            Action::Switch => {
                let next = &snapshot.players[(index + 1) % snapshot.players.len()];
                self.chosen = Some(next.key.clone());
                self.forget_player_hopes();
                return None;
            }
            Action::Volume(_) | Action::Mute => return None,
        };
        Some((Some(player.key.clone()), command))
    }

    pub fn view(&self, snapshot: &Snapshot, volume: Option<Volume>, now: Instant) -> View {
        let mut status = self.status.as_ref().map(|(message, _)| message.clone()).unwrap_or_default();
        if let Some(reason) = snapshot.unavailable.as_ref().filter(|_| snapshot.players.is_empty()) {
            return View {
                state: STATE_UNAVAILABLE,
                subtitle: "NOT AVAILABLE".into(),
                empty_title: reason.clone(),
                empty_body: "This tile shows and controls what plays on Windows 10 or 11, and on Linux desktops whose players speak MPRIS.".into(),
                ..View::default()
            };
        }
        let Some(index) = self.pick(snapshot) else {
            return View {
                state: STATE_NOTHING,
                subtitle: "NOTHING PLAYING".into(),
                empty_title: "Nothing is playing".into(),
                empty_body: "Start music or a video in any app or browser tab. It shows up here, with its controls.".into(),
                status,
                ..View::default()
            };
        };
        let player = &snapshot.players[index];
        let playing = self.shown_playing(player);
        // A paused browser can otherwise hide a second browser that the
        // desktop blocked. Keep working controls and explicit choices intact.
        if !playing && self.chosen.is_none() && status.is_empty() {
            status = snapshot.unavailable.clone().unwrap_or_default();
        }
        let timeline = self.shown_timeline(player).filter(|timeline| timeline.length >= 1.0);
        let at = timeline.map_or(0.0, |timeline| position(&timeline, playing, now));
        let length = timeline.map_or(0.0, |timeline| timeline.length);
        let volume = self.shown_volume(volume);
        let state = if playing { "PLAYING" } else { "PAUSED" };
        View {
            state: STATE_PLAYER,
            subtitle: if player.app.is_empty() { state.to_string() } else { format!("{state} · {}", player.app.to_uppercase()) },
            empty_title: String::new(),
            empty_body: String::new(),
            track: if player.title.is_empty() { "Unknown title".into() } else { player.title.clone() },
            who: if !player.artist.is_empty() {
                player.artist.clone()
            } else if player.stream_only {
                format!("Playback controls in {}", player.app)
            } else {
                player.app.clone()
            },
            album: player.album.clone(),
            cover: player.cover.clone(),
            playing,
            stream_only: player.stream_only,
            can_toggle: player.can_toggle,
            can_next: player.can_next,
            can_previous: player.can_previous,
            can_seek: player.can_seek && timeline.is_some(),
            timed: timeline.is_some(),
            progress: if length > 0.0 { (at / length) as f32 } else { 0.0 },
            position: if timeline.is_some() { clock(at) } else { String::new() },
            length: if timeline.is_some() { clock(length) } else { String::new() },
            length_seconds: length as i32,
            has_volume: volume.is_some(),
            volume: volume.map_or(0.0, |volume| volume.level.clamp(0.0, 1.0)),
            muted: volume.is_some_and(|volume| volume.muted),
            players: snapshot.players.len() as i32,
            player_index: index as i32,
            status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    fn player(key: &str, playing: bool, at: Instant) -> Player {
        Player {
            key: key.into(),
            app: key.into(),
            title: "Track".into(),
            artist: "Artist".into(),
            album: String::new(),
            playing,
            stream_only: false,
            local_video: false,
            can_toggle: true,
            can_next: true,
            can_previous: true,
            can_seek: true,
            timeline: Some(Timeline { position: 100.0, length: 200.0, rate: 1.0, at, stamp: 1 }),
            cover: None,
        }
    }

    fn one(playing: bool, at: Instant) -> Snapshot {
        Snapshot { unavailable: None, players: vec![player("Spotify", playing, at)], current: Some(0) }
    }

    const LOUD: Option<Volume> = Some(Volume { level: 0.5, muted: false });

    #[test]
    fn clock_reads_like_a_player() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(59.9), "0:59");
        assert_eq!(clock(60.0), "1:00");
        assert_eq!(clock(187.0), "3:07");
        assert_eq!(clock(3599.0), "59:59");
        assert_eq!(clock(3765.0), "1:02:45");
        assert_eq!(clock(-5.0), "0:00");
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(clock(f64::INFINITY), "0:00");
    }

    #[test]
    fn a_playing_track_moves_on_and_a_paused_one_stays() {
        let start = Instant::now();
        let line = Timeline { position: 100.0, length: 200.0, rate: 1.0, at: start, stamp: 0 };
        assert_eq!(position(&line, true, start + secs(30.0)), 130.0);
        assert_eq!(position(&line, false, start + secs(30.0)), 100.0);
        assert_eq!(position(&Timeline { rate: 2.0, ..line }, true, start + secs(30.0)), 160.0);
        // Never past the end, never before the start, and a report "from
        // the future" (clocks disagree) is not a negative move.
        assert_eq!(position(&line, true, start + secs(500.0)), 200.0);
        assert_eq!(position(&Timeline { position: -3.0, ..line }, false, start), 0.0);
        assert_eq!(position(&Timeline { at: start + secs(10.0), ..line }, true, start), 100.0);
        // No length (a stream): nothing to clamp to.
        assert_eq!(position(&Timeline { length: 0.0, ..line }, true, start + secs(500.0)), 600.0);
    }

    #[test]
    fn the_view_names_the_player_and_its_place() {
        let start = Instant::now();
        let view = Model::default().view(&one(true, start), LOUD, start + secs(25.0));
        assert_eq!(view.state, STATE_PLAYER);
        assert_eq!(view.subtitle, "PLAYING · SPOTIFY");
        assert_eq!((view.position.as_str(), view.length.as_str(), view.length_seconds), ("2:05", "3:20", 200));
        assert_eq!(view.progress, 0.625);
        assert!(view.timed && view.can_seek && view.has_volume);
        assert_eq!((view.volume, view.muted), (0.5, false));

        let mut bare = one(false, start);
        (bare.players[0].title, bare.players[0].artist, bare.players[0].timeline) = (String::new(), String::new(), None);
        let view = Model::default().view(&bare, None, start);
        assert_eq!((view.track.as_str(), view.who.as_str()), ("Unknown title", "Spotify"));
        assert!(!view.timed && !view.can_seek && !view.has_volume);
        assert_eq!(view.position, "");
    }

    #[test]
    fn nothing_and_unavailable_say_so() {
        let now = Instant::now();
        let view = Model::default().view(&Snapshot::default(), LOUD, now);
        assert_eq!((view.state, view.subtitle.as_str()), (STATE_NOTHING, "NOTHING PLAYING"));
        let off = Snapshot { unavailable: Some("Not available on this system".into()), ..Snapshot::default() };
        let view = Model::default().view(&off, None, now);
        assert_eq!((view.state, view.empty_title.as_str()), (STATE_UNAVAILABLE, "Not available on this system"));
    }

    #[test]
    fn a_system_stream_keeps_volume_and_player_switching_without_transport_commands() {
        let now = Instant::now();
        let mut stream = player("mpv", true, now);
        stream.stream_only = true;
        stream.timeline = None;
        let sources = Snapshot { players: vec![stream, player("Browser", false, now)], current: Some(0), ..Default::default() };
        let mut model = Model::default();
        for action in [Action::Toggle, Action::Previous, Action::Next, Action::Seek(0.5)] {
            assert_eq!(model.act(action, &sources, LOUD, now), None);
        }
        let view = model.view(&sources, LOUD, now);
        assert!(view.stream_only && view.playing && view.has_volume && !view.timed);
        assert_eq!(model.act(Action::Volume(0.3), &sources, LOUD, now), Some((None, Command::Volume(0.3))));
        assert_eq!(model.act(Action::Mute, &sources, LOUD, now), Some((None, Command::Mute(true))));
        model.act(Action::Switch, &sources, LOUD, now);
        assert_eq!(model.act(Action::Toggle, &sources, LOUD, now), Some((Some("Browser".into()), Command::Toggle)));
    }

    #[test]
    fn a_paused_session_does_not_hide_a_blocked_browser() {
        let now = Instant::now();
        let mut snapshot = one(false, now);
        snapshot.unavailable = Some("Access to Vivaldi was blocked.".into());
        let model = Model::default();
        let view = model.view(&snapshot, None, now);
        assert_eq!(view.state, STATE_PLAYER);
        assert_eq!(view.status, "Access to Vivaldi was blocked.");
        assert!(view.can_toggle);
        snapshot.players[0].playing = true;
        assert!(model.view(&snapshot, None, now).status.is_empty());
    }

    #[test]
    fn a_toggle_shows_at_once_and_the_bar_stays_put() {
        let start = Instant::now();
        let snapshot = one(true, start);
        let mut model = Model::default();
        let pressed = start + secs(20.0);
        assert_eq!(model.act(Action::Toggle, &snapshot, LOUD, pressed), Some((Some("Spotify".into()), Command::Toggle)));
        // Paused at once, at 2:00, and it stays there while unconfirmed.
        let view = model.view(&snapshot, LOUD, pressed + secs(1.0));
        assert!(!view.playing);
        assert_eq!(view.position, "2:00");
        // The player confirms with a new report: that is the truth now.
        let mut confirmed = one(false, pressed);
        confirmed.players[0].timeline = Some(Timeline { position: 120.4, length: 200.0, rate: 1.0, at: pressed, stamp: 2 });
        model.settle(&confirmed, LOUD, pressed + secs(1.0));
        assert!(model.playing.is_none() && model.timeline.is_none());
        assert!(!model.view(&confirmed, LOUD, pressed + secs(5.0)).playing);
    }

    #[test]
    fn a_pause_without_a_new_report_stays_where_the_track_had_got_to() {
        let start = Instant::now();
        let mut model = Model::default();
        // Seen playing, one second apart, as the tick does.
        model.settle(&one(true, start), LOUD, start + secs(29.0));
        // Paused elsewhere; the report is still "1:40 at the start".
        let paused = one(false, start);
        model.settle(&paused, LOUD, start + secs(30.0));
        assert_eq!(model.view(&paused, LOUD, start + secs(30.0)).position, "2:10");
        model.settle(&paused, LOUD, start + secs(31.0));
        assert_eq!(model.view(&paused, LOUD, start + secs(90.0)).position, "2:10");
        // A real report wins.
        let mut told = one(false, start);
        told.players[0].timeline = Some(Timeline { position: 131.0, length: 200.0, rate: 1.0, at: start, stamp: 2 });
        model.settle(&told, LOUD, start + secs(91.0));
        assert_eq!(model.view(&told, LOUD, start + secs(91.0)).position, "2:11");
        // Playing again: nothing is held.
        model.settle(&one(true, start), LOUD, start + secs(92.0));
        assert_eq!(model.view(&one(true, start), LOUD, start + secs(100.0)).position, "3:20");
    }

    #[test]
    fn a_pause_while_nobody_looked_is_not_guessed() {
        let start = Instant::now();
        let mut model = Model::default();
        model.settle(&one(true, start), LOUD, start + secs(5.0));
        // The dashboard was hidden for a minute; it paused some time then.
        let paused = one(false, start);
        model.settle(&paused, LOUD, start + secs(65.0));
        assert_eq!(model.view(&paused, LOUD, start + secs(65.0)).position, "1:40");
    }

    #[test]
    fn a_toggle_nobody_confirms_is_taken_back() {
        let start = Instant::now();
        let snapshot = one(true, start);
        let mut model = Model::default();
        model.act(Action::Toggle, &snapshot, LOUD, start);
        model.settle(&snapshot, LOUD, start + secs(1.0));
        assert!(!model.view(&snapshot, LOUD, start + secs(1.0)).playing);
        model.settle(&snapshot, LOUD, start + HOPE);
        assert!(model.view(&snapshot, LOUD, start + HOPE).playing);
    }

    #[test]
    fn two_quick_toggles_end_where_they_began() {
        let start = Instant::now();
        let snapshot = one(true, start);
        let mut model = Model::default();
        model.act(Action::Toggle, &snapshot, LOUD, start + secs(10.0));
        model.act(Action::Toggle, &snapshot, LOUD, start + secs(14.0));
        let view = model.view(&snapshot, LOUD, start + secs(15.0));
        // The four paused seconds were not played.
        assert!(view.playing);
        assert_eq!(view.position, "1:51");
    }

    #[test]
    fn a_seek_jumps_and_is_clamped_to_the_track() {
        let start = Instant::now();
        let snapshot = one(true, start);
        let mut model = Model::default();
        assert_eq!(model.act(Action::Seek(0.25), &snapshot, LOUD, start), Some((Some("Spotify".into()), Command::Seek(50.0))));
        assert_eq!(model.view(&snapshot, LOUD, start + secs(2.0)).position, "0:52");
        assert_eq!(model.act(Action::Seek(7.0), &snapshot, LOUD, start).unwrap().1, Command::Seek(200.0));
        assert_eq!(model.act(Action::Seek(-1.0), &snapshot, LOUD, start).unwrap().1, Command::Seek(0.0));
        assert_eq!(model.act(Action::Seek(f32::NAN), &snapshot, LOUD, start), None);
        // The old report read again keeps the guess; a new one replaces it.
        model.act(Action::Seek(0.5), &snapshot, LOUD, start);
        model.settle(&snapshot, LOUD, start + secs(1.0));
        assert!(model.timeline.is_some());
        let mut moved = one(true, start);
        moved.players[0].timeline = Some(Timeline { position: 101.0, length: 200.0, rate: 1.0, at: start + secs(1.0), stamp: 9 });
        model.settle(&moved, LOUD, start + secs(1.0));
        assert!(model.timeline.is_none());

        // A stream has nothing to seek in.
        let mut stream = one(true, start);
        stream.players[0].timeline = None;
        assert_eq!(model.act(Action::Seek(0.5), &stream, LOUD, start), None);
    }

    #[test]
    fn the_volume_is_clamped_and_moving_it_unmutes() {
        let now = Instant::now();
        let snapshot = one(true, now);
        let muted = Some(Volume { level: 0.5, muted: true });
        let mut model = Model::default();
        assert_eq!(model.act(Action::Volume(1.7), &snapshot, muted, now).unwrap().1, Command::Volume(1.0));
        assert_eq!(model.act(Action::Volume(-0.2), &snapshot, muted, now).unwrap().1, Command::Volume(0.0));
        assert_eq!(model.act(Action::Volume(f32::NAN), &snapshot, muted, now), None);
        model.act(Action::Volume(0.8), &snapshot, muted, now);
        let view = model.view(&snapshot, muted, now);
        assert_eq!((view.volume, view.muted), (0.8, false));
        // Confirmed: the real value shows again, also when it then changes
        // somewhere else.
        model.settle(&snapshot, Some(Volume { level: 0.8, muted: false }), now);
        assert!(model.volume.is_none() && model.muted.is_none());
        assert_eq!(model.view(&snapshot, Some(Volume { level: 0.3, muted: false }), now).volume, 0.3);
        // No volume to move: nothing is sent. It also works with no player.
        assert_eq!(model.act(Action::Volume(0.5), &snapshot, None, now), None);
        assert_eq!(model.act(Action::Volume(0.5), &Snapshot::default(), LOUD, now), Some((None, Command::Volume(0.5))));
    }

    #[test]
    fn mute_flips_what_is_shown() {
        let now = Instant::now();
        let snapshot = one(true, now);
        let mut model = Model::default();
        assert_eq!(model.act(Action::Mute, &snapshot, LOUD, now).unwrap().1, Command::Mute(true));
        assert!(model.view(&snapshot, LOUD, now).muted);
        // Pressed again before the first is confirmed: back to sound.
        assert_eq!(model.act(Action::Mute, &snapshot, LOUD, now).unwrap().1, Command::Mute(false));
        assert_eq!(model.act(Action::Mute, &snapshot, None, now), None);
    }

    #[test]
    fn switching_cycles_and_a_gone_player_hands_back_to_the_os() {
        let now = Instant::now();
        let two = Snapshot { unavailable: None, players: vec![player("Spotify", true, now), player("Chrome", false, now)], current: Some(0) };
        let mut model = Model::default();
        assert_eq!(model.view(&two, LOUD, now).subtitle, "PLAYING · SPOTIFY");
        assert_eq!(model.act(Action::Switch, &two, LOUD, now), None);
        let view = model.view(&two, LOUD, now);
        assert_eq!((view.subtitle.as_str(), view.player_index, view.players), ("PAUSED · CHROME", 1, 2));
        // Only transport commands go to the chosen player.
        assert_eq!(model.act(Action::Next, &two, LOUD, now), Some((Some("Chrome".into()), Command::Next)));
        assert_eq!(model.act(Action::Volume(0.3), &two, LOUD, now), Some((None, Command::Volume(0.3))));
        assert_eq!(model.act(Action::Mute, &two, LOUD, now), Some((None, Command::Mute(true))));
        model.act(Action::Switch, &two, LOUD, now);
        assert_eq!(model.view(&two, LOUD, now).subtitle, "PLAYING · SPOTIFY");
        model.act(Action::Switch, &two, LOUD, now);
        // Chrome closes.
        let left = one(true, now);
        model.settle(&left, LOUD, now);
        assert_eq!(model.view(&left, LOUD, now).subtitle, "PLAYING · SPOTIFY");
        assert!(model.chosen.is_none());
    }

    #[test]
    fn a_guess_about_one_player_is_not_shown_on_another() {
        let now = Instant::now();
        let two = Snapshot { unavailable: None, players: vec![player("Spotify", true, now), player("Chrome", true, now)], current: Some(0) };
        let mut model = Model::default();
        model.act(Action::Toggle, &two, LOUD, now);
        model.act(Action::Switch, &two, LOUD, now);
        assert!(model.view(&two, LOUD, now).playing);
    }

    #[test]
    fn a_failure_takes_the_guess_back_and_fades() {
        let now = Instant::now();
        let snapshot = one(true, now);
        let mut model = Model::default();
        model.act(Action::Toggle, &snapshot, LOUD, now);
        model.act(Action::Volume(0.9), &snapshot, LOUD, now);
        model.fail("Spotify did not take that.".into(), now);
        let view = model.view(&snapshot, LOUD, now);
        assert!(view.playing);
        assert_eq!((view.volume, view.status.as_str()), (0.5, "Spotify did not take that."));
        model.settle(&snapshot, LOUD, now + STATUS_FOR);
        assert_eq!(model.view(&snapshot, LOUD, now + STATUS_FOR).status, "");
    }

    #[test]
    fn nothing_playing_takes_no_player_command() {
        let now = Instant::now();
        let mut model = Model::default();
        for action in [Action::Toggle, Action::Next, Action::Previous, Action::Seek(0.5), Action::Switch] {
            assert_eq!(model.act(action, &Snapshot::default(), LOUD, now), None);
        }
    }
}
