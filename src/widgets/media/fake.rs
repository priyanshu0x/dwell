//! A stand-in for the OS in tests (`test-hooks` builds, `DWELL_TEST_MEDIA`
//! names a JSON file): the tile can be driven and photographed without a
//! real player, and without touching the user's music or volume. Commands
//! change the state in memory and are appended to `<file>.log`. The file is
//! read again when it changes, which is how a test plays "another program
//! changed the volume" or "the next track began".

use super::source::{decode_cover, Command, Dirty, Player, Snapshot, Source, Timeline, Volume};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

#[derive(Deserialize, Default)]
#[serde(default)]
struct File {
    unavailable: Option<String>,
    players: Vec<FilePlayer>,
    current: Option<usize>,
    volume: Option<f32>,
    muted: bool,
    /// Every command fails with this message.
    refuse: Option<String>,
    /// Commands are logged but change nothing: a player that says yes and
    /// then does nothing.
    ignore: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FilePlayer {
    key: String,
    app: String,
    title: String,
    artist: String,
    album: String,
    playing: bool,
    stream_only: bool,
    position: f64,
    length: f64,
    can_seek: bool,
    no_next: bool,
    no_previous: bool,
    /// An image file, decoded like a real player's thumbnail.
    cover: Option<PathBuf>,
}

pub struct Fake {
    path: PathBuf,
    seen: Option<SystemTime>,
    dirty: Dirty,
    file: File,
    players: Vec<Player>,
    stamp: u64,
}

impl Fake {
    pub fn open(path: PathBuf, dirty: Dirty) -> Fake {
        let mut fake = Fake { path, seen: None, dirty, file: File::default(), players: Vec::new(), stamp: 0 };
        fake.reload();
        fake
    }

    fn modified(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.path).and_then(|meta| meta.modified()).ok()
    }

    fn reload(&mut self) {
        self.seen = self.modified();
        self.file = std::fs::read_to_string(&self.path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let now = Instant::now();
        self.stamp += 1;
        let stamp = self.stamp;
        self.players = self
            .file
            .players
            .iter()
            .map(|player| Player {
                key: player.key.clone(),
                app: player.app.clone(),
                title: player.title.clone(),
                artist: player.artist.clone(),
                album: player.album.clone(),
                playing: player.playing,
                stream_only: player.stream_only,
                local_video: false,
                can_toggle: !player.stream_only,
                can_next: !player.stream_only && !player.no_next,
                can_previous: !player.stream_only && !player.no_previous,
                can_seek: !player.stream_only && player.can_seek,
                timeline: (player.length > 0.0 && !player.stream_only).then_some(Timeline { position: player.position, length: player.length, rate: 1.0, at: now, stamp }),
                cover: player.cover.as_ref().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| decode_cover(&bytes)),
            })
            .collect();
    }

    fn log(&self, line: &str) {
        use std::io::Write;
        let mut path = self.path.clone().into_os_string();
        path.push(".log");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{line}");
        }
    }
}

impl Source for Fake {
    fn read(&mut self) -> Snapshot {
        Snapshot { unavailable: self.file.unavailable.clone(), players: self.players.clone(), current: self.file.current }
    }

    fn volume(&mut self) -> Option<Volume> {
        if self.modified() != self.seen {
            self.reload();
            self.dirty.mark();
        }
        self.file.volume.map(|level| Volume { level, muted: self.file.muted })
    }

    fn run(&mut self, player: Option<&str>, command: &Command) -> Result<(), String> {
        self.log(&format!("{} {command:?}", player.unwrap_or("-")));
        if let Some(message) = &self.file.refuse {
            return Err(message.clone());
        }
        if self.file.ignore {
            return Ok(());
        }
        match command {
            Command::Volume(level) => (self.file.volume, self.file.muted) = (Some(*level), false),
            Command::Mute(muted) => self.file.muted = *muted,
            _ => {
                let now = Instant::now();
                self.stamp += 1;
                let stamp = self.stamp;
                let player = self.players.iter_mut().find(|candidate| Some(candidate.key.as_str()) == player).ok_or("That player is gone.")?;
                let line = player.timeline.as_mut();
                match command {
                    Command::Toggle | Command::Play | Command::Pause => {
                        if let Some(line) = line {
                            let moved = if player.playing { now.saturating_duration_since(line.at).as_secs_f64() } else { 0.0 };
                            (line.position, line.at, line.stamp) = ((line.position + moved).min(line.length), now, stamp);
                        }
                        player.playing = *command == Command::Play || (*command == Command::Toggle && !player.playing);
                    }
                    Command::Seek(target) => {
                        if let Some(line) = line {
                            (line.position, line.at, line.stamp) = (*target, now, stamp);
                        }
                    }
                    Command::Next | Command::Previous => {
                        player.title = format!("{} ({})", player.title, if *command == Command::Next { "next" } else { "previous" });
                        if let Some(line) = line {
                            (line.position, line.at, line.stamp) = (0.0, now, stamp);
                        }
                    }
                    Command::Volume(_) | Command::Mute(_) => {}
                }
            }
        }
        // A real player reports its change by an event.
        self.dirty.mark();
        Ok(())
    }
}
