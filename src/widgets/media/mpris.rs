//! Linux: MPRIS, the D-Bus interface players and browsers offer on the
//! session bus. Players announce changes with signals; two small threads
//! sit on those and mark the state stale, and the worker re-reads it.
//!
//! The local audio server supplies output volume and a title for open
//! media streams (such as stock mpv) that don't have a player interface.

use super::source::{decode_cover, Command, Cover, Dirty, Player, Snapshot, Source, Timeline, Volume};
use super::system_audio::{Mixer, Playback};
use super::thumbnail::Thumbnails;
use crate::win::dbus;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
/// MPRIS counts time in microseconds.
const MICROS: f64 = 1_000_000.0;
const COVER_BYTES: u64 = 4 * 1024 * 1024;
// A browser can register before its player is ready or omit a change
// signal. Reconcile periodically on the worker while the tile is visible.
const RECHECK: Duration = Duration::from_secs(5);

type Props = HashMap<String, OwnedValue>;
type Covers = Arc<Mutex<HashMap<String, Option<Cover>>>>;

pub fn open(dirty: Dirty) -> Box<dyn Source> {
    let bus = dbus::session();
    if let Some(bus) = bus {
        listen(bus, &dirty);
    }
    Box::new(Mpris {
        bus, dirty, known: HashMap::new(), local: HashMap::new(), covers: Covers::default(),
        asked: HashSet::new(), reads: 0, checked: Instant::now(), mixer: Mixer::default(),
        streams: Vec::new(), checked_streams: Instant::now(), thumbnails: Thumbnails::default(), preview: None,
    })
}

/// Any signal from a player's object (a property changed, a seek) and any
/// player coming or going. The threads end with the process.
fn listen(bus: &'static Connection, dirty: &Dirty) {
    let signal = || zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal);
    let from_players = signal().path(PATH).map(|rule| rule.build());
    let names = signal()
        .sender(BUS)
        .and_then(|rule| rule.interface(BUS))
        .and_then(|rule| rule.member("NameOwnerChanged"))
        .and_then(|rule| rule.arg0ns(ROOT))
        .map(|rule| rule.build());
    for rule in [from_players, names].into_iter().flatten() {
        let Ok(signals) = MessageIterator::for_match_rule(rule, bus, None) else {
            continue;
        };
        let dirty = dirty.clone();
        let _ = std::thread::Builder::new().name("media-signals".into()).spawn(move || {
            for _ in signals {
                dirty.mark();
            }
        });
    }
}

/// What a command needs to know about a player, from its last read.
#[derive(Default)]
struct Known {
    app: String,
    track: Option<OwnedObjectPath>,
    playing: bool,
    started: u64,
    can_toggle: bool,
    can_next: bool,
    can_previous: bool,
    can_seek: bool,
}

/// MPRIS has no system-wide "current" player. Prefer the most recent
/// play transition, keep that player when everything pauses, and leave
/// the list in its stable order for the manual player switch.
fn follow(players: &[Player], known: &mut HashMap<String, Known>, read: u64) -> Option<usize> {
    let mut best = None;
    for (index, player) in players.iter().enumerate() {
        let state = known.entry(player.key.clone()).or_default();
        if player.playing && !state.playing {
            state.started = read;
        }
        state.playing = player.playing;
        let rank = (state.playing, state.started);
        if best.is_none_or(|(previous, _)| rank > previous) {
            best = Some((rank, index));
        }
    }
    best.map(|(_, index)| index)
}

struct Mpris {
    bus: Option<&'static Connection>,
    dirty: Dirty,
    /// By bus name.
    known: HashMap<String, Known>,
    /// Local players can reuse the same URL or finish writing it later.
    local: HashMap<String, LocalCover>,
    /// Downloaded covers by `mpris:artUrl`, for the players that exist now.
    covers: Covers,
    /// Web covers being fetched, or fetched.
    asked: HashSet<String>,
    reads: u64,
    checked: Instant,
    mixer: Mixer,
    streams: Vec<Playback>,
    checked_streams: Instant,
    thumbnails: Thumbnails,
    preview: Option<String>,
}

struct LocalCover {
    modified: SystemTime,
    len: u64,
    image: Option<Cover>,
}

fn local_cover(cache: &mut HashMap<String, LocalCover>, url: &str, path: &Path) -> Option<Cover> {
    let meta = std::fs::metadata(path).ok()?;
    let len = meta.len();
    if !meta.is_file() || !(8..=COVER_BYTES).contains(&len) {
        return None;
    }
    let modified = meta.modified().ok()?;
    if let Some(cached) = cache.get(url) {
        if cached.modified == modified && cached.len == len {
            return cached.image.clone();
        }
    }
    let mut bytes = Vec::with_capacity(len as usize);
    std::fs::File::open(path).ok()?.take(COVER_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != len {
        return None;
    }
    let image = decode_cover(&bytes);
    cache.insert(url.to_string(), LocalCover { modified, len, image: image.clone() });
    image
}

fn text(props: &Props, key: &str) -> String {
    props.get(key).and_then(|value| value.downcast_ref::<&str>().ok()).unwrap_or_default().to_string()
}

fn flag(props: &Props, key: &str) -> bool {
    props.get(key).and_then(|value| value.downcast_ref::<bool>().ok()).unwrap_or(false)
}

/// Players disagree on whether a time is signed.
fn micros(props: &Props, key: &str) -> Option<i64> {
    time_value(props.get(key)?)
}

fn time_value(value: &OwnedValue) -> Option<i64> {
    value.downcast_ref::<i64>().ok().or_else(|| value.downcast_ref::<u64>().ok()?.try_into().ok())
}

fn seek_offset(target: i64, position: Option<OwnedValue>) -> Option<i64> {
    Some(target.saturating_sub(time_value(&position?)?))
}

fn number(props: &Props, key: &str) -> Option<f64> {
    props.get(key)?.downcast_ref::<f64>().ok()
}

/// `org.mpris.MediaPlayer2.vlc` or `...chromium.instance1234`: "Vlc",
/// "Chromium", for a player that gives no `Identity`.
fn fallback_name(bus_name: &str) -> String {
    let word = bus_name.strip_prefix(PREFIX).unwrap_or(bus_name).split('.').next().unwrap_or_default();
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// A local file URI from MPRIS. Reject remote hosts and trim URI fragments
/// before decoding so that percent-escaped ? and # remain filename characters.
fn file_path(url: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = url.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let path = path.split(['?', '#']).next()?;
    if !path.starts_with('/') || path.starts_with("//") {
        return None;
    }
    let (mut bytes, mut input) = (Vec::with_capacity(path.len()), path.bytes());
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let hex = [input.next()?, input.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    if bytes.contains(&0) || bytes.starts_with(b"//") {
        return None;
    }
    Some(std::ffi::OsString::from_vec(bytes).into())
}

// Title and artwork are independent. Videos can supply a title and artist
// but no URI for extracting a frame. Ask the bus for the owner PID.
fn fill_local_uri(bus: &Connection, name: &str, props: &Props, meta: &mut Props) {
    use zbus::zvariant::Str;
    if !matches!(text(props, "PlaybackStatus").as_str(), "Playing" | "Paused")
        || !flag(props, "CanSeek") || micros(meta, "mpris:length").unwrap_or(0) <= 0
        || ["xesam:url", "mpris:artUrl"].iter().any(|key| !text(meta, key).trim().is_empty())
    {
        return;
    }
    let Ok(reply) = bus.call_method(Some(BUS), "/org/freedesktop/DBus", Some(BUS), "GetConnectionUnixProcessID", &(name,)) else { return };
    let Ok(pid) = reply.body().deserialize::<u32>() else { return };
    if let Some(uri) = open_media_uri(Path::new(&format!("/proc/{pid}/fd"))) {
        meta.insert("xesam:url".into(), OwnedValue::from(Str::from(uri.as_str())));
    }
}

fn open_media_uri(folder: &Path) -> Option<String> {
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let mut found = None;
    for (index, entry) in std::fs::read_dir(folder).ok()?.enumerate() {
        if index >= 512 { return None; }
        let fd = entry.ok()?.path();
        let Ok(path) = std::fs::read_link(&fd) else { continue };
        if !path.is_absolute() || super::thumbnail::frame_time(&path, 0).is_none() {
            continue;
        }
        let file = std::fs::symlink_metadata(&path).ok()?;
        let open = std::fs::metadata(fd).ok()?;
        if !file.is_file() || (file.dev(), file.ino()) != (open.dev(), open.ino()) {
            return None;
        }
        if found.as_ref().is_some_and(|other| other != &path) {
            return None; // Playlist preloading or several active tracks.
        }
        found = Some(path);
    }
    let mut uri = String::from("file://");
    for &byte in found?.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            write!(uri, "%{byte:02X}").ok()?;
        }
    }
    Some(uri)
}

/// Keep real titles intact when a local filename is also available.
fn track_title(title: &str, file: Option<&Path>) -> String {
    if !title.trim().is_empty() {
        return title.to_owned();
    }
    let Some(stem) = file.and_then(Path::file_stem) else { return String::new() };
    let stem = stem.to_string_lossy();
    // A downloaded video's final [11-character ID] is a filename suffix.
    let label = stem.strip_suffix(']').and_then(|s| s.rsplit_once(" ["))
        .filter(|(name, id)| !name.trim().is_empty() && id.len() == 11
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
        .map_or(stem.as_ref(), |(name, _)| name);
    label.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fetch(url: &str) -> Option<Vec<u8>> {
    let agent: ureq::Agent = crate::net::agent_config().timeout_global(Some(Duration::from_secs(8))).https_only(true).user_agent("Dwell").build().into();
    agent.get(url).call().ok()?.body_mut().with_config().limit(COVER_BYTES).read_to_vec().ok()
}

impl Mpris {
    fn names(bus: &Connection) -> Vec<String> {
        let reply = bus.call_method(Some(BUS), "/org/freedesktop/DBus", Some(BUS), "ListNames", &());
        let mut names: Vec<String> = reply.ok().and_then(|reply| reply.body().deserialize().ok()).unwrap_or_default();
        names.retain(|name| name.starts_with(PREFIX));
        names.sort();
        names
    }

    fn all(bus: &Connection, name: &str) -> zbus::Result<Props> {
        bus.call_method(Some(name), PATH, Some(PROPERTIES), "GetAll", &(PLAYER,))?.body().deserialize()
    }

    /// A local file is decoded here, once. A web address (Spotify) is
    /// fetched on a thread of its own, so the track's words don't wait for
    /// the picture; it shows when it has arrived.
    fn cover(&mut self, url: &str) -> Option<Cover> {
        if url.is_empty() {
            return None;
        }
        if let Some(path) = file_path(url) {
            return local_cover(&mut self.local, url, &path);
        }
        if let Some(cover) = self.covers.lock().ok()?.get(url) {
            return cover.clone();
        }
        if url.starts_with("https://") && self.asked.insert(url.to_string()) {
            let (covers, dirty, url) = (self.covers.clone(), self.dirty.clone(), url.to_string());
            let _ = std::thread::Builder::new().name("media-cover".into()).spawn(move || {
                let cover = fetch(&url).and_then(|bytes| decode_cover(&bytes));
                if let Ok(mut covers) = covers.lock() {
                    covers.insert(url, cover);
                }
                dirty.mark();
            });
        }
        None
    }

    fn player(&mut self, name: &str, props: &Props, meta: &Props) -> Option<Player> {
        let status = text(props, "PlaybackStatus");
        let title = text(meta, "xesam:title");
        // A player that is open with nothing loaded is not "playing".
        if status == "Stopped" && title.trim().is_empty() {
            return None;
        }
        let uri = text(meta, "xesam:url");
        let file = file_path(&uri);
        let title = track_title(&title, file.as_deref());
        let artist = meta.get("xesam:artist").and_then(|value| value.try_clone().ok()).and_then(|value| Vec::<String>::try_from(value).ok());
        let track = meta.get("mpris:trackid").and_then(|value| {
            // An object path by the specification; a string from some players.
            let path = value.downcast_ref::<ObjectPath>().ok().or_else(|| value.downcast_ref::<&str>().ok().and_then(|text| ObjectPath::try_from(text).ok()));
            // Some players publish the sentinel even for a seekable file.
            path.filter(|id| id.as_str() != "/org/mpris/MediaPlayer2/TrackList/NoTrack").map(OwnedObjectPath::from)
        });
        let length = micros(meta, "mpris:length").unwrap_or(0);
        let position = micros(props, "Position");
        let can_control = flag(props, "CanControl");
        let app = match self.known.get(name) {
            Some(known) => known.app.clone(),
            None => {
                let identity = dbus::property::<String>(self.bus?, name, PATH, ROOT, "Identity").filter(|identity| !identity.is_empty());
                identity.unwrap_or_else(|| fallback_name(name))
            }
        };
        let timeline = position.filter(|_| length > 0).map(|position| Timeline {
            position: position as f64 / MICROS,
            length: length as f64 / MICROS,
            rate: number(props, "Rate").filter(|rate| rate.is_finite() && *rate > 0.0).unwrap_or(1.0),
            // Read a moment ago: MPRIS does not say when it was true.
            at: Instant::now(),
            stamp: self.reads,
        });
        let video = file.as_deref().filter(|path| super::thumbnail::is_video(path)).zip(timeline);
        let preview = video.filter(|_| self.preview.as_deref() == Some(name)).and_then(|(path, line)| {
            self.thumbnails.preview(&uri, path, line, status == "Playing", &self.dirty)
        });
        let cover = preview.or_else(|| self.cover(&text(meta, "mpris:artUrl"))
            .filter(|cover| video.is_none() || !super::thumbnail::is_blank(cover))).or_else(|| {
            self.thumbnails.get(&uri, file.as_deref()?, length, &self.dirty)
        });
        let known = self.known.entry(name.to_string()).or_default();
        known.app = app;
        known.track = track;
        known.can_toggle = can_control && (flag(props, "CanPlay") || flag(props, "CanPause"));
        known.can_next = can_control && flag(props, "CanGoNext");
        known.can_previous = can_control && flag(props, "CanGoPrevious");
        known.can_seek = can_control && flag(props, "CanSeek");
        Some(Player {
            key: name.to_string(),
            app: known.app.clone(),
            title,
            artist: artist.unwrap_or_default().join(", "),
            album: text(meta, "xesam:album"),
            playing: status == "Playing",
            stream_only: false,
            local_video: video.is_some(),
            can_toggle: known.can_toggle,
            can_next: known.can_next,
            can_previous: known.can_previous,
            can_seek: known.can_seek,
            timeline,
            cover,
        })
    }

    fn read_players(&mut self, streams: Vec<Playback>) -> Snapshot {
        self.reads += 1;
        let mut read = Vec::new();
        let mut denied = None;
        if let Some(bus) = self.bus {
            for name in Self::names(bus) {
                // A player that left between the two calls has nothing to say.
                match Self::all(bus, &name) {
                    Ok(mut props) => {
                        let mut meta: Props = props.remove("Metadata").and_then(|value| value.try_into().ok()).unwrap_or_default();
                        fill_local_uri(bus, &name, &props, &mut meta);
                        read.push((name, props, meta));
                    }
                    Err(zbus::Error::MethodError(error, _, _)) if error.as_str() == "org.freedesktop.DBus.Error.AccessDenied" => {
                        denied = Some(format!("Access to {} was blocked. Run ‘dwell restart’ in a desktop terminal.", fallback_name(&name)));
                    }
                    Err(_) => {}
                }
            }
        }
        // Covers of tracks that are over are let go before new ones come.
        let urls: HashSet<String> = read.iter().map(|(_, _, meta)| text(meta, "mpris:artUrl")).collect();
        self.local.retain(|url, _| urls.contains(url));
        if let Ok(mut covers) = self.covers.lock() {
            covers.retain(|url, _| urls.contains(url));
        }
        self.asked.retain(|url| urls.contains(url));
        let files: HashSet<_> = read.iter().map(|(_, _, meta)| text(meta, "xesam:url")).collect();
        self.thumbnails.retain(&files);
        let mut players: Vec<_> = read.iter().filter_map(|(name, props, meta)| self.player(name, props, meta)).collect();
        add_streams(&mut players, &streams);
        if self.bus.is_none() && players.is_empty() {
            denied = Some("No player or system audio stream is available.".to_string());
        }
        self.streams = streams;
        self.known.retain(|name, _| players.iter().any(|player| &player.key == name));
        let current = follow(&players, &mut self.known, self.reads);
        self.checked = Instant::now();
        self.checked_streams = self.checked;
        Snapshot { unavailable: denied, players, current }
    }
}

// Keep the full player interface when both sources report the same app.
fn add_streams(players: &mut Vec<Player>, streams: &[Playback]) {
    let native = players.len();
    for stream in streams {
        let present = players[..native].iter().any(|player| {
            let name = fallback_name(&player.key);
            player.app.eq_ignore_ascii_case(&stream.app) || name.eq_ignore_ascii_case(&stream.app)
                || stream.binary.as_deref().is_some_and(|binary| name.eq_ignore_ascii_case(binary))
        });
        if !present {
            players.push(stream.player());
        }
    }
}

impl Source for Mpris {
    fn preview(&mut self, key: Option<String>) {
        self.preview = key;
        self.thumbnails.clear_live();
    }

    fn preview_deadline(&self) -> Option<Instant> {
        self.thumbnails.deadline
    }

    fn read(&mut self) -> Snapshot {
        let streams = self.mixer.streams();
        self.read_players(streams)
    }

    fn poll(&mut self) -> Option<Snapshot> {
        // The audio server can change titles without a D-Bus signal.
        // Use the volume tick, and avoid enumerating streams on each drag.
        if self.checked.elapsed() >= RECHECK {
            return Some(self.read());
        }
        if self.checked_streams.elapsed() < Duration::from_secs(1) {
            return None;
        }
        self.checked_streams = Instant::now();
        let streams = self.mixer.streams();
        (self.streams != streams).then(|| self.read_players(streams))
    }

    fn volume(&mut self) -> Option<Volume> {
        self.mixer.output(None)
    }

    fn run(&mut self, player: Option<&str>, command: &Command) -> Result<(), String> {
        if matches!(command, Command::Volume(_) | Command::Mute(_)) {
            return self.mixer.output(Some(command)).map(|_| ()).ok_or_else(|| "Couldn't change the system volume.".to_string());
        }
        let name = player.ok_or("Nothing is playing.")?;
        if !name.starts_with(PREFIX) {
            return Err("Use the player for playback controls.".into());
        }
        let bus = self.bus.ok_or("No player connection.")?;
        let known = self.known.get(name).ok_or("That player is gone.")?;
        let app = if known.app.is_empty() { "The player".to_string() } else { known.app.clone() };
        let call = |method: &str| bus.call_method(Some(name), PATH, Some(PLAYER), method, &()).map(|_| ()).map_err(|_| format!("{app} did not answer."));
        // MPRIS methods return nothing, and a player that can't do a thing
        // ignores it in silence; what it said it can do is all there is.
        match command {
            Command::Toggle if !known.can_toggle => Err(format!("{app} did not play or pause.")),
            Command::Toggle => call("PlayPause"),
            Command::Play => call("Play"),
            Command::Pause => call("Pause"),
            Command::Next if !known.can_next => Err(format!("{app} has no next track to skip to.")),
            Command::Next => call("Next"),
            Command::Previous if !known.can_previous => Err(format!("{app} has no previous track to go back to.")),
            Command::Previous => call("Previous"),
            Command::Seek(_) if !known.can_seek => Err(format!("{app} does not let its position be moved.")),
            Command::Seek(seconds) => {
                let target = (seconds * MICROS) as i64;
                let sent = match &known.track {
                    Some(track) => bus.call_method(Some(name), PATH, Some(PLAYER), "SetPosition", &(track, target)),
                    // No track id to name: move by the difference instead.
                    None => {
                        // Playback advances between signals. Sample just before the relative seek.
                        let position = dbus::property::<OwnedValue>(bus, name, PATH, PLAYER, "Position");
                        let offset = seek_offset(target, position).ok_or_else(|| format!("{app} did not report its position."))?;
                        bus.call_method(Some(name), PATH, Some(PLAYER), "Seek", &(offset,))
                    }
                };
                if sent.is_ok() { self.dirty.mark(); }
                sent.map(|_| ()).map_err(|_| format!("{app} did not answer."))
            }
            Command::Volume(_) | Command::Mute(_) => unreachable!("handled before resolving a player"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_session_takes_precedence_over_a_duplicate_audio_stream() {
        use pulseaudio::protocol as pa;
        let mut input = pa::SinkInputInfo::default();
        input.props.set(pa::Prop::ApplicationName, c"mpv");
        input.props.set(pa::Prop::MediaName, c"Track - mpv");
        let stream = super::super::system_audio::playback(&input).unwrap();
        let mut native = stream.player();
        native.key = "org.mpris.MediaPlayer2.mpv.instance1".into();
        native.app = "Media Player".into();
        native.stream_only = false;
        native.can_toggle = true;
        let mut players = vec![native];
        add_streams(&mut players, &[stream]);
        assert_eq!(players.len(), 1);
        assert!(players[0].can_toggle && !players[0].stream_only);
    }

    #[test]
    fn libvlc_version_suffix_does_not_create_a_second_player() {
        use pulseaudio::protocol as pa;
        let mut input = pa::SinkInputInfo::default();
        input.props.set(pa::Prop::ApplicationName, c"VLC media player (LibVLC 3.0.23)");
        input.props.set(pa::Prop::ApplicationProcessBinary, c"vlc");
        input.props.set(pa::Prop::MediaRole, c"video");
        input.props.set(pa::Prop::MediaName, c"Audio Stream");
        let stream = super::super::system_audio::playback(&input).unwrap();
        let mut native = stream.player();
        native.key = "org.mpris.MediaPlayer2.vlc".into();
        native.app = "VLC media player".into();
        native.stream_only = false;
        native.can_seek = true;
        let mut players = vec![native];
        add_streams(&mut players, &[stream]);
        assert_eq!(players.len(), 1);
        assert!(players[0].can_seek);
    }

    #[test]
    fn local_titles_keep_metadata_and_hide_paths_extensions_and_download_ids() {
        let path = file_path("file:///private/folder/Après%20%23%201%20%5Babc-D_12345%5D.webm#t=60").unwrap();
        assert_eq!(track_title("Tagged name", Some(&path)), "Tagged name");
        assert_eq!(track_title("  ", Some(&path)), "Après # 1");
        assert_eq!(track_title("", Some(Path::new("/videos/V1.2 [Live].mkv"))), "V1.2 [Live]");
        assert_eq!(track_title("", None), "");
        for url in ["file://server/video.mp4", "file:////host/video.webm", "file:///a%00b", "https://host/video.mp4?private"] {
            assert!(file_path(url).is_none());
        }
    }

    #[test]
    fn new_playback_wins_over_alphabetical_order_and_survives_pause() {
        let browser = |name: &str, playing| Player {
            key: name.into(),
            app: name.into(),
            title: "Test".into(),
            artist: String::new(),
            album: String::new(),
            playing,
            stream_only: false,
            local_video: false,
            can_toggle: true,
            can_next: false,
            can_previous: false,
            can_seek: false,
            timeline: None,
            cover: None,
        };
        let mut known = HashMap::new();
        let mut players = [browser("Brave", true), browser("Vivaldi", false)];
        assert_eq!(follow(&players, &mut known, 1), Some(0));
        players[1].playing = true;
        assert_eq!(follow(&players, &mut known, 2), Some(1));
        assert_eq!(follow(&players, &mut known, 3), Some(1));
        players[0].playing = false;
        players[1].playing = false;
        assert_eq!(follow(&players, &mut known, 4), Some(1));
        players[0].playing = true;
        assert_eq!(follow(&players, &mut known, 5), Some(0));
        assert_eq!(follow(&players[1..], &mut known, 6), Some(0));
        assert_eq!(follow(&[], &mut known, 7), None);
    }

    #[test]
    fn local_art_can_arrive_late_and_be_replaced_at_the_same_url() {
        let dir = std::env::temp_dir().join(format!("dwell-art-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("cover.png");
        let mut cache = HashMap::new();
        let mut read = || local_cover(&mut cache, "file:///cover.png", &path);
        assert!(read().is_none());
        std::fs::write(&path, b"partial").unwrap();
        assert!(read().is_none());
        image::RgbaImage::from_pixel(64, 64, image::Rgba([70, 20, 10, 255])).save(&path).unwrap();
        let first = read().unwrap();
        assert!(Arc::ptr_eq(&first.rgba, &read().unwrap().rgba));
        image::RgbaImage::from_pixel(128, 64, image::Rgba([20, 40, 90, 255])).save(&path).unwrap();
        assert_ne!(first.id, read().unwrap().id);
        std::fs::remove_file(&path).unwrap();
        assert!(read().is_none());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn relative_seek_uses_the_current_position_or_fails_without_one() {
        assert_eq!(seek_offset(60_000_000, Some(OwnedValue::from(40_000_000i64))), Some(20_000_000));
        assert_eq!(seek_offset(60_000_000, Some(OwnedValue::from(70_000_000u64))), Some(-10_000_000));
        assert_eq!(seek_offset(60_000_000, None), None);
    }

    #[test]
    fn art_urls_become_local_paths() {
        assert_eq!(file_path("file:///tmp/cover.png"), Some(PathBuf::from("/tmp/cover.png")));
        assert_eq!(file_path("file:///home/a%20b/c%C3%A9.jpg"), Some(PathBuf::from("/home/a b/cé.jpg")));
        assert_eq!(file_path("file://localhost/tmp/x"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(file_path("file://elsewhere/tmp/x"), None);
        assert_eq!(file_path("file:///tmp/bad%2"), None);
        assert_eq!(file_path("https://i.scdn.co/image/abc"), None);
    }

    #[test]
    fn a_player_without_an_identity_is_named_by_its_bus_name() {
        assert_eq!(fallback_name("org.mpris.MediaPlayer2.vlc"), "Vlc");
        assert_eq!(fallback_name("org.mpris.MediaPlayer2.chromium.instance4242"), "Chromium");
        assert_eq!(fallback_name("org.mpris.MediaPlayer2."), "");
    }

    /// Reads the players on this session bus and prints what the tile
    /// would get; changes nothing. `cargo test real_players -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads this desktop's players"]
    fn real_players() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut source = open(super::super::source::test_dirty(tx));
        let snapshot = source.read();
        println!("unavailable: {:?}, players: {}, system volume: {:?}", snapshot.unavailable, snapshot.players.len(), source.volume());
        for player in &snapshot.players {
            println!(
                "  {} ({}) playing {} title {:?} artist {:?} cover {:?} timeline {:?}",
                player.app,
                player.key,
                player.playing,
                player.title,
                player.artist,
                player.cover.as_ref().map(|cover| (cover.width, cover.height)),
                player.timeline.map(|line| (line.position.round(), line.length.round())),
            );
        }
        std::thread::sleep(Duration::from_millis(300));
        println!("signals meanwhile: {}", rx.try_iter().count());
    }
}
