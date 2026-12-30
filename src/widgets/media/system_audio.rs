//! Linux system audio. The default sink controls volume. The playback
//! streams can also report a title for players that don't publish MPRIS.
//! All requests run on the media worker, never on the UI thread.

use super::source::{Command, Player, Volume};
use pulseaudio::protocol as pa;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Mixer {
    connection: Option<Connection>,
    retry: Option<Instant>,
}

impl Mixer {
    pub fn output(&mut self, action: Option<&Command>) -> Option<Volume> {
        self.request(|client| client.output(action))
    }

    pub fn streams(&mut self) -> Vec<Playback> {
        let inputs: Option<pa::SinkInputInfoList> =
            self.request(|client| client.query(pa::Command::GetSinkInputInfoList));
        inputs
            .unwrap_or_default()
            .iter()
            .filter_map(playback)
            .collect()
    }

    /// Reuse one connection throughout the drag. When the server restarts
    /// discard the connection and wait briefly before trying to reconnect.
    fn request<T>(&mut self, read: impl FnOnce(&mut Connection) -> Option<T>) -> Option<T> {
        if self.retry.is_some_and(|deadline| deadline > Instant::now()) {
            return None;
        }
        if self.connection.is_none() {
            self.connection = Connection::open();
        }
        if let Some(result) = self.connection.as_mut().and_then(read) {
            self.retry = None;
            return Some(result);
        }
        self.connection = None;
        self.retry = Some(Instant::now() + Duration::from_secs(3));
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Playback {
    index: u32,
    pub app: String,
    // LibVLC appends its version to the stream name, unlike MPRIS.
    pub binary: Option<String>,
    title: String,
    artist: String,
    playing: bool,
}

impl Playback {
    pub fn player(&self) -> Player {
        Player {
            key: format!("pulse:{}", self.index),
            app: self.app.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: String::new(),
            playing: self.playing,
            stream_only: true,
            local_video: false,
            can_toggle: false,
            can_next: false,
            can_previous: false,
            can_seek: false,
            timeline: None,
            cover: None,
        }
    }
}

/// Read metadata only. An open stream by itself may be a call, an alert
/// or a game. mpv's native PipeWire output often has only media.name.
pub(super) fn playback(input: &pa::SinkInputInfo) -> Option<Playback> {
    use pa::Prop;
    let property = |key| {
        let bytes = input.props.get(key)?;
        let value = std::str::from_utf8(bytes)
            .ok()?
            .trim_end_matches('\0')
            .trim();
        (!value.is_empty() && !value.contains('\0')).then_some(value)
    };
    let app = property(Prop::ApplicationName)
        .or_else(|| property(Prop::ApplicationProcessBinary))
        .or_else(|| property(Prop::ApplicationId))?;
    let mpv = [
        Some(app),
        property(Prop::ApplicationId),
        property(Prop::ApplicationProcessBinary),
    ]
    .into_iter()
    .flatten()
    .any(|v| v.eq_ignore_ascii_case("mpv") || v.eq_ignore_ascii_case("org.mpv.mpv"));
    let title = property(Prop::MediaTitle);
    let artist = property(Prop::MediaArtist);
    match property(Prop::MediaRole)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("music" | "movie" | "video") => {}
        None if mpv || (title.is_some() && artist.is_some()) => {}
        _ => return None,
    }
    let name = title
        .or_else(|| property(Prop::MediaName))
        .or_else(|| input.name.to_str().ok())?
        .trim();
    let name = if mpv {
        name.strip_suffix(" - mpv").unwrap_or(name)
    } else {
        name
    };
    // A stream name may be a path or a URL with private query parameters.
    // Never open it, and keep directories and URLs off the dashboard.
    if name.is_empty() || name.contains("://") || name.eq_ignore_ascii_case(app) {
        return None;
    }
    let name = if name.starts_with('/') {
        std::path::Path::new(name).file_name()?.to_str()?
    } else {
        name
    };
    Some(Playback {
        index: input.index,
        app: if mpv { "mpv" } else { app }.to_owned(),
        binary: property(Prop::ApplicationProcessBinary).map(str::to_owned),
        title: name.to_owned(),
        artist: artist.unwrap_or_default().to_owned(),
        // Pausing mpv can leave a corked stream open with its title.
        // Muting sound leaves playback running.
        playing: !input.corked,
    })
}

struct Connection {
    socket: BufReader<UnixStream>,
    version: u16,
    tag: u32,
}

impl Connection {
    fn open() -> Option<Self> {
        // Only the local session socket. The server authenticates the Unix
        // peer credentials. Do not read or transmit a user's cookie.
        if std::env::var("PULSE_SERVER").is_ok_and(|s| !s.starts_with("unix:")) {
            return None;
        }
        let socket = UnixStream::connect(pulseaudio::socket_path_from_env()?).ok()?;
        let timeout = Some(Duration::from_millis(200));
        socket.set_read_timeout(timeout).ok()?;
        socket.set_write_timeout(timeout).ok()?;
        let mut client = Self {
            socket: BufReader::new(socket),
            version: pa::MAX_VERSION,
            tag: 0,
        };
        let auth = pa::AuthParams {
            version: pa::MAX_VERSION,
            cookie: vec![0; 256],
            ..Default::default()
        };
        let reply: pa::AuthReply = client.query(pa::Command::Auth(auth))?;
        client.version = reply.version.min(pa::MAX_VERSION);
        let mut props = pa::Props::new();
        props.set(pa::Prop::ApplicationName, c"Dwell");
        client.query::<pa::SetClientNameReply>(pa::Command::SetClientName(props))?;
        Some(client)
    }

    fn send(&mut self, request: pa::Command) -> Option<()> {
        self.tag = self.tag.wrapping_add(1);
        pa::write_command_message(self.socket.get_mut(), self.tag, &request, self.version).ok()
    }

    fn query<T: pa::CommandReply>(&mut self, request: pa::Command) -> Option<T> {
        self.send(request)?;
        let (tag, reply) = pa::read_reply_message(&mut self.socket, self.version).ok()?;
        (tag == self.tag).then_some(reply)
    }

    fn change(&mut self, request: pa::Command) -> Option<()> {
        self.send(request)?;
        (pa::read_ack_message(&mut self.socket).ok()? == self.tag).then_some(())
    }

    /// Resolve the default for every read and write. Use that same device
    /// for the level and any accompanying unmute, even on a route change.
    fn output(&mut self, action: Option<&Command>) -> Option<Volume> {
        let sink: pa::SinkInfo = self.query(pa::Command::GetSinkInfo(pa::GetSinkInfo {
            index: None,
            name: Some(pa::DEFAULT_SINK.to_owned()),
        }))?;
        if sink.cvolume.channels().is_empty() {
            return None;
        }
        let mut muted = sink.muted;
        let mut level = peak(&sink.cvolume) as f32 / pa::Volume::NORM.as_u32() as f32;
        match action {
            Some(Command::Volume(value)) => {
                level = value.clamp(0.0, 1.0);
                self.change(pa::Command::SetSinkVolume(pa::SetDeviceVolumeParams {
                    device_index: Some(sink.index),
                    device_name: None,
                    volume: scaled(&sink.cvolume, level),
                }))?;
                muted = false;
            }
            Some(Command::Mute(mute)) => muted = *mute,
            _ => {}
        }
        if muted != sink.muted {
            self.change(pa::Command::SetSinkMute(pa::SetDeviceMuteParams {
                device_index: Some(sink.index),
                device_name: None,
                mute: muted,
            }))?;
        }
        Some(Volume {
            level: level.min(1.0),
            muted,
        })
    }
}

fn peak(volume: &pa::ChannelVolume) -> u32 {
    volume
        .channels()
        .iter()
        .map(pa::Volume::as_u32)
        .max()
        .unwrap_or(0)
}

/// The desktop's 100% is PA_VOLUME_NORM. Preserve the channel balance.
fn scaled(volume: &pa::ChannelVolume, level: f32) -> pa::ChannelVolume {
    let top = peak(volume);
    let target = (level * pa::Volume::NORM.as_u32() as f32).round() as u32;
    let mut result = pa::ChannelVolume::empty();
    for channel in volume.channels() {
        let value = if top == 0 {
            target
        } else {
            (u64::from(channel.as_u32()) * u64::from(target) / u64::from(top)) as u32
        };
        result.push(pa::Volume::from_u32_clamped(value));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpv_reports_a_track_and_pause_without_a_media_role_or_player_plugin() {
        let mut input = pa::SinkInputInfo {
            index: 42,
            ..Default::default()
        };
        input.props.set(pa::Prop::ApplicationName, c"mpv");
        input
            .props
            .set(pa::Prop::MediaName, c"Playlist - Track 1 - mpv");
        let track = playback(&input).unwrap().player();
        assert_eq!(track.key, "pulse:42");
        assert_eq!(track.title, "Playlist - Track 1");
        assert!(track.playing && track.stream_only);
        assert!(!track.can_toggle && !track.can_seek && !track.can_previous && !track.can_next);
        assert!(track.timeline.is_none() && track.cover.is_none());
        input.corked = true;
        assert!(!playback(&input).unwrap().player().playing);
        input.corked = false;
        input.muted = true;
        input.props.set(pa::Prop::MediaName, c"Next song - mpv");
        let next = playback(&input).unwrap().player();
        assert_eq!(next.key, track.key);
        assert_eq!(next.title, "Next song");
        assert!(next.playing);
    }

    #[test]
    fn prefer_track_tags_and_exclude_calls_alerts_and_unidentified_audio() {
        let mut input = pa::SinkInputInfo::default();
        input.props.set(pa::Prop::ApplicationName, c"Example");
        input.props.set(pa::Prop::MediaName, c"Playback");
        assert!(playback(&input).is_none());
        input.props.set(pa::Prop::MediaRole, c"Music");
        input.props.set(pa::Prop::MediaTitle, c"Après-midi");
        input.props.set(pa::Prop::MediaArtist, c"Test artist");
        let track = playback(&input).unwrap().player();
        assert_eq!(track.title, "Après-midi");
        assert_eq!(track.artist, "Test artist");
        for role in [
            c"phone",
            c"event",
            c"notification",
            c"game",
            c"a11y",
            c"communication",
        ] {
            input.props.set(pa::Prop::MediaRole, role);
            assert!(playback(&input).is_none());
        }
    }

    #[test]
    fn playback_names_do_not_expose_urls_or_local_directories() {
        let mut input = pa::SinkInputInfo::default();
        input.props.set(pa::Prop::ApplicationId, c"org.mpv.mpv");
        input
            .props
            .set(pa::Prop::MediaName, c"/home/example/album/Track.ogg - mpv");
        assert_eq!(playback(&input).unwrap().title, "Track.ogg");
        input.props.set(
            pa::Prop::MediaName,
            c"https://example.invalid/stream?id=1 - mpv",
        );
        assert!(playback(&input).is_none());
    }

    #[test]
    fn dragging_preserves_stereo_balance_and_can_raise_silence() {
        let mut mix = pa::ChannelVolume::empty();
        mix.push(pa::Volume::NORM);
        mix.push(pa::Volume::from_u32_clamped(32768));
        let halves = scaled(&mix, 0.5);
        assert_eq!(halves.channels()[0].as_u32(), 32768);
        assert_eq!(halves.channels()[1].as_u32(), 16384);
        assert_eq!(scaled(&mix, 0.0).channels(), &[pa::Volume::MUTED; 2]);
        assert_eq!(
            scaled(&pa::ChannelVolume::muted(2), 1.0).channels(),
            &[pa::Volume::NORM; 2]
        );
    }
}
