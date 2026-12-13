//! What the widget needs from the operating system, and the thread that
//! asks for it. The OS calls can take a while (a player that hangs holds its
//! answer), so none of them runs on the UI thread: one worker owns the
//! `Source`, re-reads it when the OS says something changed, and runs the
//! user's commands in order.

use crate::widgets::Wake;
use std::hash::{Hash, Hasher};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A cover, decoded and shrunk. Compared by `id` only.
#[derive(Clone, Debug)]
pub struct Cover {
    /// A hash of the bytes the player handed over.
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// Covers are drawn at 64 to 320 design pixels; more is memory for nothing.
const COVER_EDGE: u32 = 384;
/// A player can hand over anything; refuse to decode what no cover needs.
const COVER_BYTES: usize = 8 * 1024 * 1024;

pub fn cover_id(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

pub fn decode_cover(bytes: &[u8]) -> Option<Cover> {
    if bytes.len() < 8 || bytes.len() > COVER_BYTES {
        return None;
    }
    let image = image::load_from_memory(bytes).ok()?;
    let image = if image.width() > COVER_EDGE || image.height() > COVER_EDGE { image.thumbnail(COVER_EDGE, COVER_EDGE) } else { image };
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    (width > 0 && height > 0).then(|| Cover { id: cover_id(bytes), width, height, rgba: rgba.into_raw().into() })
}

/// Where a track is. `position` was true at `at`; a playing track has moved
/// on since by `rate` seconds a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub position: f64,
    /// 0 when the player gives no length (a live stream).
    pub length: f64,
    pub rate: f64,
    pub at: Instant,
    /// Changes when the player reports a new position, so the widget can
    /// tell a fresh report from the old one read again.
    pub stamp: u64,
}

#[derive(Clone, Debug)]
pub struct Player {
    /// Names this player to `Source::run`; stable while the player lives.
    pub key: String,
    pub app: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub timeline: Option<Timeline>,
    pub cover: Option<Cover>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    pub level: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Why there is nothing to show at all, in plain words ("Not available
    /// on this system"). `None` when the source works.
    pub unavailable: Option<String>,
    pub players: Vec<Player>,
    /// The player the OS treats as the current one.
    pub current: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Toggle,
    Next,
    Previous,
    /// Seconds from the start of the track.
    Seek(f64),
    /// 0..1.
    Volume(f32),
    Mute(bool),
}

/// The OS side. Lives on the worker thread only, so it may hold COM objects.
pub trait Source {
    fn read(&mut self) -> Snapshot;
    /// The volume the tile's slider moves; `player` matters only where the
    /// volume is the player's own. Called once a second while a tile is on
    /// screen: nothing tells us when another program changes it.
    fn volume(&mut self, player: Option<&str>) -> Option<Volume>;
    /// An error is shown in the tile as it is: plain words, no codes.
    fn run(&mut self, player: Option<&str>, command: &Command) -> Result<(), String>;
}

/// Tells the worker the OS reported a change. Cheap, callable from any thread.
#[derive(Clone)]
pub struct Dirty(Sender<Msg>);

impl Dirty {
    pub fn mark(&self) {
        let _ = self.0.send(Msg::Dirty);
    }
}

fn open(dirty: Dirty) -> Box<dyn Source> {
    #[cfg(feature = "test-hooks")]
    if let Some(path) = std::env::var_os("DWELL_TEST_MEDIA") {
        return Box::new(super::fake::Fake::open(path.into(), dirty));
    }
    #[cfg(windows)]
    return super::windows::open(dirty);
    #[cfg(all(unix, not(target_os = "macos")))]
    return super::mpris::open(dirty);
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    {
        let _ = dirty;
        Box::new(Nothing::unsupported())
    }
}

/// For systems with no backend, and for a backend that could not start.
pub struct Nothing(pub String);

impl Nothing {
    #[cfg_attr(any(windows, all(unix, not(target_os = "macos"))), allow(dead_code, reason = "for systems with no backend"))]
    pub fn unsupported() -> Nothing {
        Nothing("Not available on this system".to_string())
    }
}

impl Source for Nothing {
    fn read(&mut self) -> Snapshot {
        Snapshot { unavailable: Some(self.0.clone()), ..Snapshot::default() }
    }

    fn volume(&mut self, _: Option<&str>) -> Option<Volume> {
        None
    }

    fn run(&mut self, _: Option<&str>, _: &Command) -> Result<(), String> {
        Err(self.0.clone())
    }
}

pub enum Msg {
    Dirty,
    /// Whether a tile is on screen. While none is, nothing is read.
    Active(bool),
    /// Which player's volume to watch (see `Source::volume`).
    Watch(Option<String>),
    Command(Option<String>, Command),
    Stop,
}

/// What the worker has for the widget.
#[derive(Default)]
pub struct Shared {
    pub snapshot: Arc<Snapshot>,
    pub volume: Option<Volume>,
    /// Goes up whenever `snapshot` or `volume` changed.
    pub generation: u64,
    /// Commands that failed since the widget last looked.
    pub failures: Vec<String>,
}

pub struct Driver {
    tx: Sender<Msg>,
    pub shared: Arc<Mutex<Shared>>,
}

impl Driver {
    pub fn start(wake: Wake) -> Driver {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (dirty, out) = (Dirty(tx.clone()), shared.clone());
        let spawned = std::thread::Builder::new().name("media".into()).spawn(move || work(open(dirty), &rx, &out, &wake));
        if spawned.is_err() {
            let mut shared = shared.lock().unwrap_or_else(|poison| poison.into_inner());
            shared.snapshot = Arc::new(Nothing("The system refused to start a thread for it".into()).read());
            shared.generation = 1;
        }
        Driver { tx, shared }
    }

    pub fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.send(Msg::Stop);
    }
}

// During a drag, a slow player only needs the newest queued level. Never
// skip across another command (especially mute) or a change of player.
fn superseded(msg: &Msg, next: Option<&Msg>) -> bool {
    matches!((msg, next),
        (Msg::Command(a, Command::Volume(_)), Some(Msg::Command(b, Command::Volume(_)))) if a == b)
}

fn work(mut source: Box<dyn Source>, rx: &Receiver<Msg>, shared: &Mutex<Shared>, wake: &Wake) {
    let (mut active, mut stale, mut watch) = (false, true, None::<String>);
    let mut volume = None;
    loop {
        // Asleep until something happens; only a visible tile gets the
        // once-a-second look at the volume.
        let mut next = if active {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            }
        };
        let mut failures = Vec::new();
        // A burst of events (a track change fires several) is one read.
        while let Some(msg) = next {
            next = rx.try_recv().ok();
            if superseded(&msg, next.as_ref()) {
                continue;
            }
            match msg {
                Msg::Dirty => stale = true,
                Msg::Active(now) => active = now,
                Msg::Watch(player) => watch = player,
                Msg::Command(player, command) => {
                    if let Err(error) = source.run(player.as_deref(), &command) {
                        failures.push(error);
                    }
                }
                Msg::Stop => return,
            }
        }
        let mut changed = !failures.is_empty();
        let snapshot = (active && stale).then(|| {
            stale = false;
            Arc::new(source.read())
        });
        if active {
            let now = source.volume(watch.as_deref());
            changed |= now != volume;
            volume = now;
        }
        changed |= snapshot.is_some();
        if changed {
            let mut shared = shared.lock().unwrap_or_else(|poison| poison.into_inner());
            if let Some(snapshot) = snapshot {
                shared.snapshot = snapshot;
            }
            shared.volume = volume;
            shared.generation += 1;
            shared.failures.append(&mut failures);
            drop(shared);
            wake.wake();
        }
    }
}

#[cfg(test)]
pub fn test_dirty(tx: Sender<Msg>) -> Dirty {
    Dirty(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_volume_only_supersedes_adjacent_levels_for_the_same_player() {
        let level = |key: &str, value| Msg::Command(Some(key.to_string()), Command::Volume(value));
        let first = level("a", 0.2);
        assert!(superseded(&first, Some(&level("a", 0.6))));
        assert!(!superseded(&first, Some(&level("b", 0.6))));
        assert!(!superseded(&first, Some(&Msg::Command(Some("a".into()), Command::Mute(true)))));
        assert!(!superseded(&first, None));
    }

    #[test]
    fn a_cover_is_shrunk_and_junk_is_refused() {
        let mut png = Vec::new();
        let big = image::RgbaImage::from_pixel(1000, 500, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(big).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let cover = decode_cover(&png).unwrap();
        assert_eq!((cover.width, cover.height), (384, 192));
        assert_eq!(cover.rgba.len(), 384 * 192 * 4);
        assert_eq!(cover.id, cover_id(&png));
        assert!(decode_cover(b"not an image at all").is_none());
        assert!(decode_cover(&[]).is_none());
    }
}
