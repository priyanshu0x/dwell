//! What the widget needs from the operating system, and the thread that
//! asks for it. The OS calls can take a while (a player that hangs holds its
//! answer), so none of them runs on the UI thread: one worker owns the
//! `Source`, re-reads it when the OS says something changed, and runs the
//! user's commands in order.

use crate::widgets::Wake;
use super::timers::{Change, Schedule, Timers};
use std::hash::{Hash, Hasher};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Artwork prepared on the media worker. Compared by `id` only.
#[derive(Clone, Debug)]
pub struct Cover {
    /// A hash of the bytes the player handed over.
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// The largest card can be 320 logical pixels on a high-DPI display.
const COVER_EDGE: u32 = 768;
/// The software renderer samples images at integer pixel coordinates.
/// Interpolate small thumbnails once here, independently of hover and resize.
const THUMBNAIL_EDGE: u32 = 512;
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
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let rgba = prepare_art(image);
    let (width, height) = rgba.dimensions();
    (width > 0 && height > 0).then(|| Cover { id: cover_id(bytes), width, height, rgba: rgba.into_raw().into() })
}

fn prepare_art(image: image::DynamicImage) -> image::RgbaImage {
    // Keep the original frame, including its aspect ratio. The card fits its
    // corners to the actual image, even for a 150 × 83 browser thumbnail.
    let long = image.width().max(image.height());
    let edge = long.clamp(THUMBNAIL_EDGE, COVER_EDGE);
    if edge == long {
        image.into_rgba8()
    } else {
        image.resize(edge, edge, image::imageops::FilterType::Lanczos3).into_rgba8()
    }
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
    /// A playback stream has a title but no player transport interface.
    pub stream_only: bool,
    pub local_video: bool,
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
    /// Why the source or an individual player could not be read. Other
    /// readable players remain usable.
    pub unavailable: Option<String>,
    pub players: Vec<Player>,
    /// The player the OS treats as the current one.
    pub current: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Toggle,
    Play,
    Pause,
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
    /// Only the selected, visible player may request new video frames.
    fn preview(&mut self, _key: Option<String>) {}
    fn preview_deadline(&self) -> Option<Instant> { None }

    fn read(&mut self) -> Snapshot;
    /// Check sources that do not signal changes on the worker's existing
    /// wakeups. Only called when a tile is visible and no read is pending.
    fn poll(&mut self) -> Option<Snapshot> {
        None
    }
    /// The current system output. Read once a second while a tile is on
    /// screen to pick up device switches and external changes.
    fn volume(&mut self) -> Option<Volume>;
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

    fn volume(&mut self) -> Option<Volume> {
        None
    }

    fn run(&mut self, _: Option<&str>, _: &Command) -> Result<(), String> {
        Err(self.0.clone())
    }
}

pub enum Msg {
    Dirty,
    /// Hidden tiles only read players for an active repeat or timer expiry.
    Active(bool),
    Preview(Option<String>),
    Command(Option<String>, Command),
    Schedule(Change),
    Listen(Option<(super::timers::Segment, bool)>),
    Stop,
}

/// What the worker has for the widget.
#[derive(Default)]
pub struct Shared {
    pub schedule: Schedule,
    pub snapshot: Arc<Snapshot>,
    pub volume: Option<Volume>,
    /// Goes up whenever `snapshot` or `volume` changed.
    pub generation: u64,
    /// Commands that failed since the widget last looked.
    pub failures: Vec<String>,
}

pub struct Driver {
    pub(super) tx: Sender<Msg>,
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

// During a drag, the mixer only needs the newest queued level. Never
// skip across another command (especially mute).
fn superseded(msg: &Msg, next: Option<&Msg>) -> bool {
    matches!((msg, next),
        (Msg::Command(None, Command::Volume(_)), Some(Msg::Command(None, Command::Volume(_)))))
}

fn work(mut source: Box<dyn Source>, rx: &Receiver<Msg>, shared: &Mutex<Shared>, wake: &Wake) {
    let (mut active, mut stale) = (false, true);
    let mut volume = None;
    let mut timers = Timers::default();
    loop {
        // Asleep until something happens; only a visible tile gets the
        // once-a-second look at the volume.
        let now = Instant::now();
        let preview = source.preview_deadline().filter(|_| active).map(|t| t.saturating_duration_since(now));
        let wait = timers.wait(now).into_iter().chain(preview).chain(active.then_some(Duration::from_secs(1))).min();
        let mut next = if let Some(wait) = wait {
            match rx.recv_timeout(wait) {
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
        let before = timers.schedule.clone();
        let mut failures = Vec::new();
        // A burst of events (a track change fires several) is one read.
        while let Some(msg) = next {
            next = rx.try_recv().ok();
            if superseded(&msg, next.as_ref()) {
                continue;
            }
            match msg {
                Msg::Dirty => stale = true,
                Msg::Active(now) => {
                    stale |= now && !active;
                    active = now;
                    if !active {
                        source.preview(None);
                        timers.finish_clip(source.as_mut(), &mut failures);
                    }
                }
                Msg::Preview(key) => {
                    if active {
                        source.preview(key);
                        stale = true;
                    }
                }
                Msg::Command(player, command) => {
                    if let Err(error) = source.run(player.as_deref(), &command) {
                        failures.push(error);
                    }
                }
                Msg::Listen(request) => {
                    if let Some((range, end)) = request.filter(|_| active) {
                        if let Err(error) = timers.listen(source.as_mut(), range, end) {
                            failures.push(error);
                        }
                    } else {
                        timers.finish_clip(source.as_mut(), &mut failures);
                    }
                    stale = true;
                }
                Msg::Schedule(change) => {
                    timers.finish_clip(source.as_mut(), &mut failures);
                    timers.apply(change, Instant::now());
                }
                Msg::Stop => {
                    timers.finish_clip(source.as_mut(), &mut failures);
                    return;
                }
            }
        }
        let mut snapshot = None;
        if timers.wait(Instant::now()) == Some(Duration::ZERO) || (stale && timers.schedule.repeat.is_some()) {
            let current = source.read();
            stale = timers.tick(source.as_mut(), &current, Instant::now(), &mut failures);
            snapshot = Some(current);
        }
        let mut changed = before != timers.schedule || !failures.is_empty();
        if active {
            stale |= source.preview_deadline().is_some_and(|t| t <= Instant::now());
            snapshot = if std::mem::take(&mut stale) { Some(source.read()) } else { snapshot.or_else(|| source.poll()) };
            let now = source.volume();
            changed |= now != volume || snapshot.is_some();
            volume = now;
        }
        if changed {
            let mut shared = shared.lock().unwrap_or_else(|poison| poison.into_inner());
            if let Some(snapshot) = snapshot {
                shared.snapshot = Arc::new(snapshot);
            }
            shared.schedule = timers.schedule.clone();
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
    fn live_volume_only_supersedes_adjacent_output_levels() {
        let level = |value| Msg::Command(None, Command::Volume(value));
        let first = level(0.2);
        assert!(superseded(&first, Some(&level(0.6))));
        assert!(!superseded(&first, Some(&Msg::Command(Some("a".into()), Command::Next))));
        assert!(!superseded(&first, Some(&Msg::Command(None, Command::Mute(true)))));
        assert!(!superseded(&first, None));
    }

    #[test]
    fn a_cover_is_shrunk_and_junk_is_refused() {
        let mut png = Vec::new();
        let big = image::RgbaImage::from_pixel(1000, 1000, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(big).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let cover = decode_cover(&png).unwrap();
        assert_eq!((cover.width, cover.height), (COVER_EDGE, COVER_EDGE));
        assert_eq!(cover.rgba.len(), (COVER_EDGE * COVER_EDGE * 4) as usize);
        assert_eq!(cover.id, cover_id(&png));
        assert!(decode_cover(b"not an image at all").is_none());
        assert!(decode_cover(&[]).is_none());
    }

    #[test]
    fn a_small_browser_thumbnail_keeps_both_edges_and_interpolates() {
        let source = image::RgbaImage::from_fn(150, 83, |x, _| {
            image::Rgba(match x {
                0..=9 => [255, 0, 0, 255],
                10..=74 => [0, 0, 0, 255],
                75..=139 => [255, 255, 255, 255],
                _ => [0, 0, 255, 255],
            })
        });
        let cover = prepare_art(source.into());
        assert_eq!(cover.dimensions(), (512, 283));
        assert_eq!(cover.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(cover.get_pixel(511, 282).0, [0, 0, 255, 255]);
        let blend = cover.get_pixel(256, 141).0;
        assert!(blend[0] > 0 && blend[0] < 255);
    }
}
