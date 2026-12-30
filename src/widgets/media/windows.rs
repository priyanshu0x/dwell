//! Windows: the media sessions the volume flyout shows (System Media
//! Transport Controls, a WinRT API) and the default output device's volume
//! (Core Audio). Windows calls our handlers when a session, its track, its
//! state or its position changes; they only mark the state stale, and the
//! worker thread re-reads it.

use super::source::{cover_id, decode_cover, Command, Cover, Dirty, Nothing, Player, Snapshot, Source, Timeline, Volume};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::Result;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProperties, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

/// WinRT counts time in 100 ns steps.
const TICKS: f64 = 10_000_000.0;
/// From 1601 (Windows' epoch) to 1970, in those steps.
const EPOCH_GAP: i64 = 116_444_736_000_000_000;
/// Larger than any cover; `decode_cover` has the real limit.
const THUMBNAIL_BYTES: u64 = 8 * 1024 * 1024;

pub fn open(dirty: Dirty) -> Box<dyn Source> {
    // The blocking waits below need the multithreaded apartment. This is the
    // worker's own thread, so the choice touches nothing else.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    match Windows::new(dirty) {
        Ok(source) => Box::new(source),
        // Before Windows 10 1809 there is no such API.
        Err(_) => Box::new(Nothing("This Windows has no media controls to read".into())),
    }
}

#[derive(Debug, PartialEq)]
enum Transport {
    Toggle,
    Play,
    Pause,
}

fn transport(playing: bool, toggle: bool, play: bool, pause: bool) -> Option<Transport> {
    match (playing, toggle, play, pause) {
        (_, true, _, _) => Some(Transport::Toggle),
        (true, _, _, true) => Some(Transport::Pause),
        (false, _, true, _) => Some(Transport::Play),
        _ => None,
    }
}

fn available_transport(info: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackInfo) -> Option<Transport> {
    let controls = info.Controls().ok()?;
    transport(
        info.PlaybackStatus().ok()? == Status::Playing,
        controls.IsPlayPauseToggleEnabled().unwrap_or(false),
        controls.IsPlayEnabled().unwrap_or(false),
        controls.IsPauseEnabled().unwrap_or(false),
    )
}

struct Held {
    key: String,
    app: String,
    session: Session,
    tokens: (i64, i64, i64),
    /// Set by Windows when the track changed; cleared when it is re-read.
    track_stale: Arc<AtomicBool>,
    track: Track,
}

#[derive(Default)]
struct Track {
    title: String,
    artist: String,
    album: String,
    cover: Option<Cover>,
}

struct Windows {
    manager: Manager,
    tokens: (i64, i64),
    dirty: Dirty,
    sessions_stale: Arc<AtomicBool>,
    sessions: Vec<Held>,
    next_key: u64,
    devices: Option<IMMDeviceEnumerator>,
}

impl Windows {
    fn new(dirty: Dirty) -> Result<Windows> {
        let manager = Manager::RequestAsync()?.join()?;
        let sessions_stale = Arc::new(AtomicBool::new(true));
        let (stale, mark) = (sessions_stale.clone(), dirty.clone());
        let listed = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            stale.store(true, Ordering::Relaxed);
            mark.mark();
            Ok(())
        }))?;
        let mark = dirty.clone();
        let current = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            mark.mark();
            Ok(())
        }))?;
        let devices = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
        Ok(Windows { manager, tokens: (listed, current), dirty, sessions_stale, sessions: Vec::new(), next_key: 0, devices })
    }

    /// The session list changed: listen to the new ones, let go of the old.
    fn relist(&mut self) {
        let Ok(list) = self.manager.GetSessions() else {
            self.sessions_stale.store(true, Ordering::Relaxed);
            return;
        };
        let mut previous = std::mem::take(&mut self.sessions);
        for session in list {
            // Match the WinRT object, since browser profiles can share an app ID.
            if let Some(index) = previous.iter().position(|held| held.session == session) {
                self.sessions.push(previous.swap_remove(index));
                continue;
            }
            let id = session.SourceAppUserModelId().map(|id| id.to_string()).unwrap_or_default();
            self.next_key += 1;
            let key = self.next_key.to_string();
            let track_stale = Arc::new(AtomicBool::new(true));
            let (stale, mark) = (track_stale.clone(), self.dirty.clone());
            let track = session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                stale.store(true, Ordering::Relaxed);
                mark.mark();
                Ok(())
            }));
            let mark = self.dirty.clone();
            let state = session.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                mark.mark();
                Ok(())
            }));
            let mark = self.dirty.clone();
            let line = session.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                mark.mark();
                Ok(())
            }));
            let tokens = (track.unwrap_or(0), state.unwrap_or(0), line.unwrap_or(0));
            self.sessions.push(Held { key, app: app_name(&id), session, tokens, track_stale, track: Track::default() });
        }
        for held in previous {
            held.release();
        }
    }

    fn endpoint(&self) -> Option<IAudioEndpointVolume> {
        // Asked for every time: the default device changes when headphones
        // are plugged in, and nothing here is told.
        let device = unsafe { self.devices.as_ref()?.GetDefaultAudioEndpoint(eRender, eMultimedia) }.ok()?;
        unsafe { device.Activate(CLSCTX_ALL, None) }.ok()
    }

    fn held(&self, key: Option<&str>) -> std::result::Result<&Held, String> {
        key.and_then(|key| self.sessions.iter().find(|held| held.key == key)).ok_or_else(|| "That player is gone.".to_string())
    }
}

impl Held {
    fn release(&self) {
        let _ = self.session.RemoveMediaPropertiesChanged(self.tokens.0);
        let _ = self.session.RemovePlaybackInfoChanged(self.tokens.1);
        let _ = self.session.RemoveTimelinePropertiesChanged(self.tokens.2);
    }

    fn read(&mut self) -> Result<Player> {
        if self.track_stale.swap(false, Ordering::Relaxed) {
            let asked = self.session.TryGetMediaPropertiesAsync().and_then(|wait| wait.join());
            if asked.is_err() {
                // A player that is starting or closing can fail here: keep
                // the old words and ask again at the next change.
                self.track_stale.store(true, Ordering::Relaxed);
            }
            if let Ok(properties) = asked {
                self.track = Track {
                    title: properties.Title().map(|text| text.to_string()).unwrap_or_default(),
                    artist: properties.Artist().map(|text| text.to_string()).unwrap_or_default(),
                    album: properties.AlbumTitle().map(|text| text.to_string()).unwrap_or_default(),
                    cover: thumbnail(&properties).and_then(|bytes| {
                        // The same picture again (the next track of an
                        // album): keep the decoded one.
                        let same = self.track.cover.take().filter(|cover| cover.id == cover_id(&bytes));
                        same.or_else(|| decode_cover(&bytes))
                    }),
                };
            }
        }
        let info = self.session.GetPlaybackInfo()?;
        let controls = info.Controls()?;
        let playing = info.PlaybackStatus()? == Status::Playing;
        let can = |answer: Result<bool>| answer.unwrap_or(false);
        Ok(Player {
            key: self.key.clone(),
            app: self.app.clone(),
            title: self.track.title.clone(),
            artist: self.track.artist.clone(),
            album: self.track.album.clone(),
            playing,
            stream_only: false,
            local_video: false,
            can_toggle: available_transport(&info).is_some(),
            can_next: can(controls.IsNextEnabled()),
            can_previous: can(controls.IsPreviousEnabled()),
            can_seek: can(controls.IsPlaybackPositionEnabled()),
            timeline: self.timeline(info.PlaybackRate().and_then(|rate| rate.Value()).unwrap_or(1.0)),
            cover: self.track.cover.clone(),
        })
    }

    fn timeline(&self, rate: f64) -> Option<Timeline> {
        let line = self.session.GetTimelineProperties().ok()?;
        let (start, end) = (line.StartTime().ok()?.Duration, line.EndTime().ok()?.Duration);
        let (position, updated) = (line.Position().ok()?.Duration, line.LastUpdatedTime().ok()?.UniversalTime);
        if end <= start {
            return None;
        }
        // The position was true at `updated`; a player that never says when
        // (0) is taken to mean now.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| (since.as_nanos() / 100) as i64) + EPOCH_GAP;
        let age = if updated > 0 { Duration::from_nanos((now - updated).max(0) as u64 * 100) } else { Duration::ZERO };
        Some(Timeline {
            position: (position - start) as f64 / TICKS,
            length: (end - start) as f64 / TICKS,
            rate: if rate.is_finite() && rate > 0.0 { rate } else { 1.0 },
            at: Instant::now().checked_sub(age).unwrap_or_else(Instant::now),
            stamp: (updated as u64).wrapping_mul(31).wrapping_add(position as u64),
        })
    }
}

/// The cover as the player handed it over: PNG or JPEG bytes in memory.
fn thumbnail(properties: &MediaProperties) -> Option<Vec<u8>> {
    let stream = properties.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok().filter(|size| (1..=THUMBNAIL_BYTES).contains(size))?;
    let reader = DataReader::CreateDataReader(&stream).ok()?;
    reader.LoadAsync(size as u32).ok()?.join().ok()?;
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

impl Source for Windows {
    fn read(&mut self) -> Snapshot {
        if self.sessions_stale.swap(false, Ordering::Relaxed) {
            self.relist();
        }
        let current_session = self.manager.GetCurrentSession().ok();
        let mut current = None;
        let mut players = Vec::new();
        for held in &mut self.sessions {
            // A session that fails to answer is on its way out; the list
            // change that follows removes it.
            if let Ok(player) = held.read() {
                if current_session.as_ref() == Some(&held.session) {
                    current = Some(players.len());
                }
                players.push(player);
            }
        }
        Snapshot { unavailable: None, players, current }
    }

    fn volume(&mut self) -> Option<Volume> {
        let endpoint = self.endpoint()?;
        let level = unsafe { endpoint.GetMasterVolumeLevelScalar() }.ok()?;
        let muted = unsafe { endpoint.GetMute() }.ok()?.as_bool();
        Some(Volume { level, muted })
    }

    fn run(&mut self, player: Option<&str>, command: &Command) -> std::result::Result<(), String> {
        let refused = || "Windows did not let the volume be changed.".to_string();
        match command {
            Command::Volume(level) => {
                let endpoint = self.endpoint().ok_or_else(refused)?;
                unsafe { endpoint.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null()) }.map_err(|_| refused())?;
                if unsafe { endpoint.GetMute() }.is_ok_and(|muted| muted.as_bool()) {
                    unsafe { endpoint.SetMute(false, std::ptr::null()) }.map_err(|_| refused())?;
                }
                return Ok(());
            }
            Command::Mute(muted) => {
                let endpoint = self.endpoint().ok_or_else(refused)?;
                return unsafe { endpoint.SetMute(*muted, std::ptr::null()) }.map_err(|_| refused());
            }
            _ => {}
        }
        let held = self.held(player)?;
        let (session, app) = (&held.session, if held.app.is_empty() { "The player" } else { held.app.as_str() });
        let (asked, refusal) = match command {
            Command::Toggle => {
                let refusal = format!("{app} did not play or pause.");
                let request = match session.GetPlaybackInfo().ok().as_ref().and_then(available_transport) {
                    Some(Transport::Play) => session.TryPlayAsync(),
                    Some(Transport::Pause) => session.TryPauseAsync(),
                    Some(Transport::Toggle) => session.TryTogglePlayPauseAsync(),
                    None => return Err(refusal),
                };
                (request, refusal)
            }
            Command::Play => (session.TryPlayAsync(), format!("{app} did not play.")),
            Command::Pause => (session.TryPauseAsync(), format!("{app} did not pause.")),
            Command::Next => (session.TrySkipNextAsync(), format!("{app} has no next track to skip to.")),
            Command::Previous => (session.TrySkipPreviousAsync(), format!("{app} has no previous track to go back to.")),
            Command::Seek(seconds) => {
                let start = session.GetTimelineProperties().and_then(|line| line.StartTime()).map_or(0, |start| start.Duration);
                (session.TryChangePlaybackPositionAsync(start + (seconds * TICKS) as i64), format!("{app} does not let its position be moved."))
            }
            Command::Volume(_) | Command::Mute(_) => return Ok(()),
        };
        match asked.and_then(|wait| wait.join()) {
            Ok(true) => Ok(()),
            Ok(false) => Err(refusal),
            Err(_) => Err(format!("Windows could not reach {}.", if held.app.is_empty() { "the player" } else { app })),
        }
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        for held in &self.sessions {
            held.release();
        }
        let _ = self.manager.RemoveSessionsChanged(self.tokens.0);
        let _ = self.manager.RemoveCurrentSessionChanged(self.tokens.1);
    }
}

/// A name to show for an app id such as `Spotify.exe`, `Chrome` or
/// `SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify`.
fn app_name(id: &str) -> String {
    const KNOWN: [(&str, &str); 14] = [
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        // Firefox registers under a hash of its install path.
        ("308046b0af4a39cb", "Firefox"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("vivaldi", "Vivaldi"),
        ("spotify", "Spotify"),
        ("vlc", "VLC"),
        ("zunemusic", "Media Player"),
        ("zunevideo", "Films & TV"),
        ("applemusic", "Apple Music"),
        ("itunes", "iTunes"),
        ("tidal", "TIDAL"),
    ];
    let package = id.split('!').next().unwrap_or_default();
    let lower = package.to_lowercase();
    if let Some((_, name)) = KNOWN.iter().find(|(part, _)| lower.contains(part)) {
        return (*name).to_string();
    }
    // `Publisher.App_hash` or `app.exe`: the app's own word.
    let stem = package.split('_').next().unwrap_or_default();
    let stem = if lower.ends_with(".exe") { &stem[..stem.len().saturating_sub(4)] } else { stem.rsplit('.').next().unwrap_or_default() };
    let mut letters = stem.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_uses_only_an_available_command_for_the_current_state() {
        assert_eq!(transport(true, true, true, true), Some(Transport::Toggle));
        assert_eq!(transport(true, false, false, true), Some(Transport::Pause));
        assert_eq!(transport(false, false, true, false), Some(Transport::Play));
        assert_eq!(transport(false, false, false, true), None);
        assert_eq!(transport(true, false, true, false), None);
    }

    #[test]
    fn app_ids_become_names() {
        assert_eq!(app_name("Spotify.exe"), "Spotify");
        assert_eq!(app_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), "Spotify");
        assert_eq!(app_name("Chrome"), "Chrome");
        assert_eq!(app_name("MSEdge"), "Edge");
        assert_eq!(app_name("308046B0AF4A39CB"), "Firefox");
        assert_eq!(app_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "Media Player");
        assert_eq!(app_name("foobar2000.exe"), "Foobar2000");
        assert_eq!(app_name("Some.Publisher.Player_abc123!App"), "Player");
        assert_eq!(app_name(""), "");
    }

    /// Reads the real sessions and volume and prints what the tile would
    /// get; changes nothing. `cargo test real_sessions -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads this PC's players"]
    fn real_sessions() {
        let (tx, rx) = std::sync::mpsc::channel();
        let started = Instant::now();
        let mut source = open(super::super::source::test_dirty(tx));
        let opened = started.elapsed();
        let started = Instant::now();
        let snapshot = source.read();
        let read = started.elapsed();
        let started = Instant::now();
        let again = source.read();
        println!("open {opened:?}, first read {read:?}, second read {:?}", started.elapsed());
        println!("unavailable: {:?}, players: {}, current: {:?}", snapshot.unavailable, snapshot.players.len(), snapshot.current);
        for player in &again.players {
            // Lengths only: what plays is the owner's business.
            println!(
                "  app {:?} playing {} title {} chars, artist {} chars, cover {:?}, timeline {:?}, seek {} next {} previous {}",
                player.app,
                player.playing,
                player.title.chars().count(),
                player.artist.chars().count(),
                player.cover.as_ref().map(|cover| (cover.width, cover.height)),
                player.timeline.map(|line| (line.position.round(), line.length.round(), line.rate, line.at.elapsed())),
                player.can_seek,
                player.can_next,
                player.can_previous
            );
        }
        let started = Instant::now();
        let volume = source.volume();
        println!("volume read in {:?}: {}", started.elapsed(), if volume.is_some() { "ok" } else { "none" });
        drop(source);
        println!("events while reading: {}", rx.try_iter().count());
    }
}
