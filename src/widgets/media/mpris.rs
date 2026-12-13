//! Linux: MPRIS, the D-Bus interface players and browsers offer on the
//! session bus. Players announce changes with signals; two small threads
//! sit on those and mark the state stale, and the worker re-reads it.
//!
//! The volume here is the player's own (MPRIS `Volume`): the desktop's
//! mixer (PipeWire, PulseAudio) has no D-Bus interface to move it with, and
//! Dwell does not link a sound library for one slider. Players that offer
//! no `Volume` (most browsers) get no volume row. MPRIS has no mute either:
//! the speaker sets the volume to zero and puts it back.

use super::source::{decode_cover, Command, Cover, Dirty, Nothing, Player, Snapshot, Source, Timeline, Volume};
use crate::win::dbus;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
/// MPRIS counts time in microseconds.
const MICROS: f64 = 1_000_000.0;
const COVER_BYTES: u64 = 4 * 1024 * 1024;

type Props = HashMap<String, OwnedValue>;
type Covers = Arc<Mutex<HashMap<String, Option<Cover>>>>;

pub fn open(dirty: Dirty) -> Box<dyn Source> {
    let Some(bus) = dbus::session() else {
        return Box::new(Nothing("There is no session bus to find players on".into()));
    };
    listen(bus, &dirty);
    Box::new(Mpris { bus, dirty, known: HashMap::new(), covers: Covers::default(), asked: HashSet::new(), reads: 0 })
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
    can_toggle: bool,
    can_next: bool,
    can_previous: bool,
    can_seek: bool,
    /// The volume before the speaker silenced it.
    before_mute: Option<f64>,
}

struct Mpris {
    bus: &'static Connection,
    dirty: Dirty,
    /// By bus name.
    known: HashMap<String, Known>,
    /// Decoded covers by `mpris:artUrl`, for the players that exist now.
    covers: Covers,
    /// Web covers being fetched, or fetched.
    asked: HashSet<String>,
    reads: u64,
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

/// The file a `file://` art URL names. Other hosts than this machine: none.
fn file_path(url: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = url.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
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
    Some(std::ffi::OsString::from_vec(bytes).into())
}

fn fetch(url: &str) -> Option<Vec<u8>> {
    let agent: ureq::Agent = crate::net::agent_config().timeout_global(Some(Duration::from_secs(8))).https_only(true).user_agent("Dwell").build().into();
    agent.get(url).call().ok()?.body_mut().with_config().limit(COVER_BYTES).read_to_vec().ok()
}

impl Mpris {
    fn names(&self) -> Vec<String> {
        let reply = self.bus.call_method(Some(BUS), "/org/freedesktop/DBus", Some(BUS), "ListNames", &());
        let mut names: Vec<String> = reply.ok().and_then(|reply| reply.body().deserialize().ok()).unwrap_or_default();
        names.retain(|name| name.starts_with(PREFIX));
        names.sort();
        names
    }

    fn all(&self, name: &str, interface: &str) -> Option<Props> {
        self.bus.call_method(Some(name), PATH, Some(PROPERTIES), "GetAll", &(interface,)).ok()?.body().deserialize().ok()
    }

    fn set_volume(&self, name: &str, level: f64) -> Result<(), String> {
        self.bus
            .call_method(Some(name), PATH, Some(PROPERTIES), "Set", &(PLAYER, "Volume", Value::from(level)))
            .map(|_| ())
            .map_err(|_| "This player does not let its volume be changed.".to_string())
    }

    /// A local file is decoded here, once. A web address (Spotify) is
    /// fetched on a thread of its own, so the track's words don't wait for
    /// the picture; it shows when it has arrived.
    fn cover(&mut self, url: &str) -> Option<Cover> {
        if url.is_empty() {
            return None;
        }
        if let Some(cover) = self.covers.lock().ok()?.get(url) {
            return cover.clone();
        }
        if let Some(path) = file_path(url) {
            let small = std::fs::metadata(&path).is_ok_and(|meta| meta.len() <= COVER_BYTES);
            let cover = small.then(|| std::fs::read(&path).ok()).flatten().and_then(|bytes| decode_cover(&bytes));
            self.covers.lock().ok()?.insert(url.to_string(), cover.clone());
            return cover;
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
        if status == "Stopped" && title.is_empty() {
            return None;
        }
        let artist = meta.get("xesam:artist").and_then(|value| value.try_clone().ok()).and_then(|value| Vec::<String>::try_from(value).ok());
        let track = meta.get("mpris:trackid").and_then(|value| {
            // An object path by the specification; a string from some players.
            let path = value.downcast_ref::<ObjectPath>().ok().or_else(|| value.downcast_ref::<&str>().ok().and_then(|text| ObjectPath::try_from(text).ok()));
            path.map(OwnedObjectPath::from)
        });
        let length = micros(meta, "mpris:length").unwrap_or(0);
        let position = micros(props, "Position");
        let can_control = flag(props, "CanControl");
        let app = match self.known.get(name) {
            Some(known) => known.app.clone(),
            None => {
                let identity = dbus::property::<String>(self.bus, name, PATH, ROOT, "Identity").filter(|identity| !identity.is_empty());
                identity.unwrap_or_else(|| fallback_name(name))
            }
        };
        let cover = self.cover(&text(meta, "mpris:artUrl"));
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
            can_toggle: known.can_toggle,
            can_next: known.can_next,
            can_previous: known.can_previous,
            can_seek: known.can_seek,
            timeline: position.filter(|_| length > 0).map(|position| Timeline {
                position: position as f64 / MICROS,
                length: length as f64 / MICROS,
                rate: number(props, "Rate").filter(|rate| rate.is_finite() && *rate > 0.0).unwrap_or(1.0),
                // Read a moment ago: MPRIS does not say when it was true.
                at: Instant::now(),
                stamp: self.reads,
            }),
            cover,
        })
    }
}

impl Source for Mpris {
    fn read(&mut self) -> Snapshot {
        self.reads += 1;
        let names = self.names();
        self.known.retain(|name, _| names.contains(name));
        let mut read = Vec::new();
        for name in names {
            // A player that left between the two calls has nothing to say.
            if let Some(mut props) = self.all(&name, PLAYER) {
                let meta: Props = props.remove("Metadata").and_then(|value| value.try_into().ok()).unwrap_or_default();
                read.push((name, props, meta));
            }
        }
        // Covers of tracks that are over are let go before new ones come.
        let urls: HashSet<String> = read.iter().map(|(_, _, meta)| text(meta, "mpris:artUrl")).collect();
        if let Ok(mut covers) = self.covers.lock() {
            covers.retain(|url, _| urls.contains(url));
        }
        self.asked.retain(|url| urls.contains(url));
        let players = read.iter().filter_map(|(name, props, meta)| self.player(name, props, meta)).collect();
        // MPRIS has no "current" player: the widget takes one that plays.
        Snapshot { unavailable: None, players, current: None }
    }

    fn volume(&mut self, player: Option<&str>) -> Option<Volume> {
        let name = player?;
        // Only a player the last read found: asking a name that has left
        // the bus waits for the whole method timeout.
        let silenced = self.known.get(name)?.before_mute.is_some();
        let level = dbus::property::<f64>(self.bus, name, PATH, PLAYER, "Volume")?;
        Some(Volume { level: level.clamp(0.0, 1.0) as f32, muted: level <= 0.0 && silenced })
    }

    fn run(&mut self, player: Option<&str>, command: &Command) -> Result<(), String> {
        let name = player.ok_or("Nothing is playing.")?;
        let bus = self.bus;
        let known = self.known.get_mut(name).ok_or("That player is gone.")?;
        let app = if known.app.is_empty() { "The player".to_string() } else { known.app.clone() };
        let call = |method: &str| bus.call_method(Some(name), PATH, Some(PLAYER), method, &()).map(|_| ()).map_err(|_| format!("{app} did not answer."));
        // MPRIS methods return nothing, and a player that can't do a thing
        // ignores it in silence; what it said it can do is all there is.
        match command {
            Command::Toggle if !known.can_toggle => Err(format!("{app} did not play or pause.")),
            Command::Toggle => call("PlayPause"),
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
                sent.map(|_| ()).map_err(|_| format!("{app} did not answer."))
            }
            Command::Volume(level) => {
                known.before_mute = None;
                self.set_volume(name, f64::from(*level))
            }
            Command::Mute(true) => {
                let level = dbus::property::<f64>(bus, name, PATH, PLAYER, "Volume").ok_or("This player has no volume to mute.")?;
                known.before_mute = Some(if level > 0.0 { level } else { 0.5 });
                self.set_volume(name, 0.0)
            }
            Command::Mute(false) => {
                let level = known.before_mute.take().unwrap_or(0.5);
                self.set_volume(name, level)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        println!("unavailable: {:?}, players: {}", snapshot.unavailable, snapshot.players.len());
        for player in &snapshot.players {
            println!(
                "  {} ({}) playing {} title {:?} artist {:?} cover {:?} timeline {:?} volume {:?}",
                player.app,
                player.key,
                player.playing,
                player.title,
                player.artist,
                player.cover.as_ref().map(|cover| (cover.width, cover.height)),
                player.timeline.map(|line| (line.position.round(), line.length.round())),
                source.volume(Some(&player.key))
            );
        }
        std::thread::sleep(Duration::from_millis(300));
        println!("signals meanwhile: {}", rx.try_iter().count());
    }
}
