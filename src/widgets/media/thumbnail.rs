//! Static artwork and live video previews for local MPRIS tracks.
//! Only one extraction runs at once. No filenames go to the decoder or
//! the network, and generated images live only for the current tracks.

use super::source::{decode_cover, Cover, Dirty, Timeline};
use md5::{Digest, Md5};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
type ResultCell = Arc<OnceLock<Option<Cover>>>;

const INTERVAL: Duration = Duration::from_secs(5);

// Keep the last good frame visible while the next one is decoding.
struct Live {
    uri: String,
    modified: SystemTime,
    sampled: Timeline,
    image: ResultCell,
    previous: Option<Cover>,
}

impl Live {
    fn cover(&self) -> Option<Cover> {
        self.image
            .get()
            .cloned()
            .flatten()
            .or_else(|| self.previous.clone())
    }

    fn due(&self, line: Timeline) -> bool {
        let elapsed = line.at.saturating_duration_since(self.sampled.at);
        let moved = line.position - self.sampled.position;
        let seek = (moved - elapsed.as_secs_f64() * self.sampled.rate).abs() > 0.75;
        moved.abs() > 0.01 && (elapsed >= INTERVAL || seek)
    }
}

struct Entry {
    modified: SystemTime,
    size: u64,
    image: ResultCell,
}

#[derive(Default)]
pub(super) struct Thumbnails {
    entries: HashMap<String, Entry>,
    // Remember expensive decodes only for the lifetime of this local track.
    keyframes: HashMap<String, Arc<OnceLock<()>>>,
    pending: Option<ResultCell>,
    live: Option<Live>,
    pub deadline: Option<Instant>,
}

impl Thumbnails {
    pub fn retain(&mut self, uris: &HashSet<String>) {
        self.deadline = None;
        self.live.take_if(|live| !uris.contains(&live.uri));
        self.keyframes.retain(|uri, _| uris.contains(uri));
        self.entries.retain(|uri, _| uris.contains(uri));
        self.pending.take_if(|job| job.get().is_some());
    }

    pub fn clear_live(&mut self) {
        self.deadline = None;
        self.live = None;
    }

    pub fn preview(
        &mut self,
        uri: &str,
        path: &Path,
        line: Timeline,
        playing: bool,
        dirty: &Dirty,
    ) -> Option<Cover> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        let modified = meta.modified().ok()?;
        let current = self
            .live
            .as_ref()
            .filter(|l| l.uri == uri && l.modified == modified);
        let previous = current.and_then(Live::cover);
        if !playing {
            return previous;
        }
        self.deadline = Some(line.at + INTERVAL);
        if let Some(live) = current {
            if !live.due(line) {
                let next = live.sampled.at + INTERVAL;
                if next > line.at {
                    self.deadline = Some(next);
                }
                return previous;
            }
        }
        if self.pending.as_ref().is_some_and(|job| job.get().is_none()) {
            // The existing job wakes the worker again on completion.
            return previous;
        }
        let keyframes = self.keyframes.entry(uri.to_owned()).or_default().clone();
        let image = ResultCell::default();
        let (file, result, dirty) = (path.to_owned(), image.clone(), dirty.clone());
        let seek = line.position.clamp(0.0, (line.length - 0.1).max(0.0));
        let spawned = std::thread::Builder::new()
            .name("video-preview".into())
            .spawn(move || {
                let cover = open_file(&file)
                    .filter(|source| {
                        source.metadata().and_then(|m| m.modified()).ok() == Some(modified)
                    })
                    .and_then(|source| video_frame(source, seek, line.length, &keyframes));
                let _ = result.set(cover);
                dirty.mark();
            });
        if spawned.is_ok() {
            self.pending = Some(image.clone());
            self.live = Some(Live {
                uri: uri.to_owned(),
                modified,
                sampled: line,
                image,
                previous: previous.clone(),
            });
        }
        previous
    }

    pub fn get(&mut self, uri: &str, file: &Path, length_us: i64, dirty: &Dirty) -> Option<Cover> {
        let seek = frame_time(file, length_us)?;
        let meta = fs::symlink_metadata(file).ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        let modified = meta.modified().ok()?;
        if let Some(entry) = self.entries.get(uri) {
            if entry.modified == modified && entry.size == meta.len() {
                return entry.image.get().cloned().flatten();
            }
        }
        if self.pending.as_ref().is_some_and(|job| job.get().is_none()) {
            return None;
        }

        let keyframes = self.keyframes.entry(uri.to_owned()).or_default().clone();
        let image = ResultCell::default();
        let (path, url, result, dirty) = (
            file.to_owned(),
            uri.to_owned(),
            image.clone(),
            dirty.clone(),
        );
        std::thread::Builder::new()
            .name("media-thumbnail".into())
            .spawn(move || {
                let cover = load(
                    &url,
                    &path,
                    modified,
                    seek,
                    length_us as f64 / 1_000_000.0,
                    &keyframes,
                );
                let _ = result.set(cover);
                dirty.mark();
            })
            .ok()?;
        self.pending = Some(image.clone());
        self.entries.insert(
            uri.to_owned(),
            Entry {
                modified,
                size: meta.len(),
                image,
            },
        );
        None
    }
}

pub(super) fn is_video(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "webm"
            | "mp4"
            | "mkv"
            | "mov"
            | "avi"
            | "m4v"
            | "mpg"
            | "mpeg"
            | "ogv"
            | "wmv"
            | "flv"
            | "ts"
    )
}

// Skip video intros. For music files the first video stream can be
// embedded album art, so leave the input at the beginning.
pub(super) fn frame_time(path: &Path, length_us: i64) -> Option<f64> {
    if is_video(path) {
        return Some((length_us as f64 / 10_000_000.0).clamp(0.0, 30.0));
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp3" | "m4a" | "flac" | "opus" | "ogg" | "aac" | "wma" => Some(0.0),
        _ => None,
    }
}

fn open_file(path: &Path) -> Option<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

fn load(
    uri: &str,
    path: &Path,
    modified: SystemTime,
    seek: f64,
    length: f64,
    keyframes: &OnceLock<()>,
) -> Option<Cover> {
    let source = open_file(path)?;
    if source.metadata().ok()?.modified().ok()? != modified {
        return None;
    }
    let cache = cache_folder();
    let name = format!("{:x}.png", Md5::digest(uri.as_bytes()));
    let video = is_video(path);
    let saved = |size: &str| {
        cached(&cache.as_ref()?.join(size).join(&name), uri, modified)
            .filter(|image| !video || !is_blank(image))
    };
    saved("xx-large")
        .or_else(|| saved("x-large"))
        .or_else(|| {
            if video {
                video_frame(source, seek, length, keyframes)
            } else {
                extract(source, seek, false, Instant::now() + INTERVAL)
            }
        })
        .or_else(|| saved("large"))
        .or_else(|| saved("normal"))
}

fn cache_folder() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .map(|dir| dir.join("thumbnails"))
}

// The freedesktop thumbnail standard identifies the original with two
// PNG text chunks. A cached picture from an older file at this URL is stale.
fn cached(path: &Path, uri: &str, modified: SystemTime) -> Option<Cover> {
    let mut bytes = Vec::new();
    open_file(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let reader = png::Decoder::new(Cursor::new(&bytes)).read_info().ok()?;
    let text = |key: &str| {
        reader
            .info()
            .uncompressed_latin1_text
            .iter()
            .find(|t| t.keyword == key)
            .map(|t| t.text.as_str())
    };
    if text("Thumb::URI")? != uri
        || text("Thumb::MTime")?.parse::<u64>().ok()?
            != modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?
                .as_secs()
    {
        return None;
    }
    decode_cover(&bytes)
}

// Look for detail, not brightness. Sample the center to avoid letterbox
// bars, and ignore a few outliers from compression or a tiny watermark.
pub(super) fn is_blank(image: &Cover) -> bool {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 {
        return true;
    }
    let mut hist = [[0u16; 256]; 3];
    for y in 0..40 {
        for x in 0..64 {
            let row = (2 * y + 11) * h / 100;
            let col = (2 * x + 17) * w / 160;
            let i = 4 * (row * w + col);
            for (channel, bins) in hist.iter_mut().enumerate() {
                let value = image.rgba[i + channel] as usize * image.rgba[i + 3] as usize / 255;
                bins[value] += 1;
            }
        }
    }
    hist.iter().all(|bins| {
        let mut sum = 0;
        let low = bins
            .iter()
            .position(|n| {
                sum += n;
                sum > 6
            })
            .unwrap();
        sum = 0;
        let high = bins
            .iter()
            .rposition(|n| {
                sum += n;
                sum > 6
            })
            .unwrap();
        high - low <= 6
    })
}

// All attempts share one decoder budget. A blank is different from an I/O
// failure: only a decoded blank warrants trying another time in the file.
fn video_frame(
    mut source: File,
    seek: f64,
    length: f64,
    keyframes: &OnceLock<()>,
) -> Option<Cover> {
    let end = Instant::now() + INTERVAL;
    let step = (length / 4.0).clamp(0.1, 1.5);
    for time in [seek, seek + step, seek - step, seek + 2.0 * step]
        .into_iter()
        .filter(|t| *t >= 0.0 && (*t == seek || *t < length))
        .take(3)
    {
        if Instant::now() >= end {
            break;
        }
        source.rewind().ok()?;
        let image = frame(source.try_clone().ok()?, time, keyframes, end)?;
        if !is_blank(&image) {
            return Some(image);
        }
    }
    None
}

fn frame(mut source: File, seek: f64, keyframes: &OnceLock<()>, end: Instant) -> Option<Cover> {
    // Reserve part of the refresh interval for a nearby keyframe on slow files.
    if keyframes.get().is_none() {
        let limit = end.min(Instant::now() + Duration::from_secs(1));
        let exact = extract(source.try_clone().ok()?, seek, false, limit);
        if exact.is_some() || Instant::now() < limit || Instant::now() >= end {
            return exact;
        }
        source.rewind().ok()?;
        let _ = keyframes.set(());
    }
    extract(source, seek, true, end)
}

fn extract(source: File, seek: f64, keyframe: bool, end: Instant) -> Option<Cover> {
    // Give FFmpeg only the already-open local file. Restrict input
    // protocols so a playlist or embedded link cannot open other URLs.
    let mut command = Command::new("ffmpeg");
    command.args([
        "-nostdin",
        "-loglevel",
        "error",
        "-max_alloc",
        "134217728",
        "-protocol_whitelist",
        "fd",
        "-threads",
        "1",
    ]);
    if keyframe {
        command.args(["-skip_frame", "nokey", "-noaccurate_seek"]);
    }
    if seek > 0.0 {
        command.arg("-ss").arg(format!("{seek:.3}"));
    }
    let mut child = command
        .args([
            "-i",
            "fd:",
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-filter_threads",
            "1",
            "-vf",
            "scale=768:768:force_original_aspect_ratio=decrease:flags=lanczos",
            "-threads",
            "1",
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(source)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = child.stdout.take()?;
    let bytes = std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            output.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
            (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
        });

        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return reader.join().ok().flatten(),
                Ok(Some(_)) => return None,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    })?;
    decode_cover(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_detection_ignores_bars_and_noise_but_keeps_detail() {
        let sample = |pixel: fn(usize) -> [u8; 4]| Cover {
            id: 1,
            width: 160,
            height: 100,
            rgba: (0..16000).flat_map(pixel).collect::<Vec<_>>().into(),
        };
        assert!(is_blank(&sample(|_| [0, 0, 0, 255])));
        assert!(is_blank(&sample(|_| [255; 4])));
        assert!(is_blank(&sample(|i| [i as u8, 80, 170, 0])));
        assert!(is_blank(&sample(|i| if i / 160 < 10 || i / 160 >= 90 {
            [0, 0, 0, 255]
        } else {
            [15 + (i % 5) as u8, 80, 170, 255]
        })));
        assert!(!is_blank(&sample(|i| [0, (i % 19) as u8, 1, 255])));
        assert!(!is_blank(&sample(|i| [
            255,
            255,
            240 + (i % 15) as u8,
            255
        ])));
    }

    #[test]
    fn unusable_live_frame_holds_last_good_image() {
        let image = ResultCell::default();
        image.set(None).unwrap();
        let live = Live {
            uri: String::new(),
            modified: SystemTime::UNIX_EPOCH,
            sampled: Timeline {
                at: Instant::now(),
                position: 1.0,
                length: 5.0,
                rate: 1.0,
                stamp: 1,
            },
            image,
            previous: Some(Cover {
                id: 42,
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255].into(),
            }),
        };
        assert_eq!(live.cover().unwrap().id, 42);
    }

    #[test]
    fn preview_follows_elapsed_time_and_seeks_but_skips_a_stalled_player() {
        let at = Instant::now();
        let sampled = Timeline {
            position: 10.0,
            length: 90.0,
            rate: 1.5,
            at,
            stamp: 1,
        };
        let live = Live {
            uri: String::new(),
            modified: SystemTime::UNIX_EPOCH,
            sampled,
            image: ResultCell::default(),
            previous: None,
        };
        let sample = |s, position| Timeline {
            at: at + Duration::from_secs(s),
            position,
            ..sampled
        };
        assert!(!live.due(sample(4, 16.0)));
        assert!(live.due(sample(5, 17.5)));
        assert!(live.due(sample(1, 60.0)));
        assert!(live.due(sample(1, 2.0)));
        assert!(!live.due(sample(10, 10.0)));
        assert!(is_video(Path::new("clip.MKV")));
        assert!(!is_video(Path::new("song.mp3")));
    }

    #[test]
    fn paused_video_never_queues_a_preview() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut cache = Thumbnails::default();
        let line = Timeline {
            position: 4.0,
            length: 10.0,
            rate: 1.0,
            at: Instant::now(),
            stamp: 1,
        };
        let dirty = super::super::source::test_dirty(tx);
        assert!(cache
            .preview("video", Path::new("Cargo.toml"), line, false, &dirty)
            .is_none());
        assert!(cache.deadline.is_none() && cache.pending.is_none() && rx.try_recv().is_err());
    }

    #[test]
    fn a_cached_thumbnail_must_match_both_the_file_and_its_modification_time() {
        let directory =
            std::env::temp_dir().join(format!("dwell-thumbnail-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("test.png");
        let uri = "file:///dir/clip.webm";
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(123);
        {
            let mut encoder = png::Encoder::new(File::create(&path).unwrap(), 16, 9);
            encoder.set_color(png::ColorType::Rgb);
            encoder
                .add_text_chunk("Thumb::URI".into(), uri.into())
                .unwrap();
            encoder
                .add_text_chunk("Thumb::MTime".into(), "123".into())
                .unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[70; 16 * 9 * 3]).unwrap();
        }
        assert!(cached(&path, "file:///dir/other.webm", time).is_none());
        assert!(cached(&path, uri, time + Duration::from_secs(1)).is_none());
        let image = cached(&path, uri, time).unwrap();
        assert_eq!((image.width, image.height), (512, 288));
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn extract_only_local_media_and_seek_within_the_video() {
        assert_eq!(frame_time(Path::new("a.WEBM"), 210_000_000), Some(21.0));
        assert_eq!(frame_time(Path::new("film.mkv"), 4_000_000_000), Some(30.0));
        assert_eq!(frame_time(Path::new("music.flac"), 120_000_000), Some(0.0));
        assert_eq!(frame_time(Path::new("playlist.m3u8"), 1), None);
        assert_eq!(frame_time(Path::new("document"), 1), None);
    }
}
