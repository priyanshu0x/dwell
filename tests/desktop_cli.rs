//! Exercise the real Linux supervisor, launcher and login path. A private
//! session and the off-screen backend keep this away from the user's Dwell.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Session(PathBuf);

impl Session {
    fn new() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "dwell-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        for dir in ["a home", "run", "profile"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        Self(root)
    }

    fn cmd(&self, words: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dwell"));
        cmd.current_dir(&self.0)
            .args(words)
            .env("HOME", self.0.join("a home"))
            .env("XDG_DATA_HOME", self.0.join("share"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("DWELL_DATA_DIR", self.0.join("profile"))
            .env("DWELL_TEST_INSTANCE", "cli")
            .env("DWELL_TEST_MEDIA", self.0.join("media.json"))
            .env("DWELL_TEST_HEADLESS", "1280x720")
            .env("DWELL_TEST_INCHES", "20")
            .env(
                "DWELL_SECRET_NAMESPACE",
                format!("cli-{}", std::process::id()),
            )
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .env_remove("PULSE_SERVER")
            .env_remove("PULSE_RUNTIME_PATH")
            .env_remove("DWELL_BIN_DIR")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET");
        cmd
    }

    fn run(&self, words: &[&str]) -> String {
        let out = self.cmd(words).output().unwrap();
        assert!(
            out.status.success(),
            "{words:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn state(&self) -> String {
        self.inspect("state", "layout ")
    }

    fn inspect(&self, action: &str, marker: &str) -> String {
        let path = self.0.join(action);
        let _ = fs::remove_file(&path);
        let control = self.0.join("profile/crash-test.txt");
        fs::write(&control, format!("invoke {action} {}\n", path.display())).unwrap();
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            if let Ok(text) = fs::read_to_string(&path) {
                if !text.is_empty() && text.contains(marker) {
                    return text;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the test daemon did not respond to {action}");
    }
}

// Simulate a session long past the idle timeout, without waiting for real
// input or touching the user's browser. Test with a clock-only layout.
mod playback {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::sync::{atomic::AtomicBool, Arc};
    use zbus::zvariant::OwnedObjectPath;

    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Idle;
    #[zbus::interface(name = "org.gnome.Mutter.IdleMonitor")]
    impl Idle {
        fn get_idletime(&self) -> u64 {
            600_000
        }
    }

    struct Manager;
    #[zbus::interface(name = "org.gnome.SessionManager")]
    impl Manager {
        fn get_inhibitors(&self) -> Vec<OwnedObjectPath> {
            vec![LOCK.try_into().unwrap()]
        }
    }

    const LOCK: &str = "/org/gnome/SessionManager/Inhibitor1";
    struct Inhibitor {
        video: Arc<AtomicBool>,
        polls: Arc<AtomicUsize>,
    }
    #[zbus::interface(name = "org.gnome.SessionManager.Inhibitor")]
    impl Inhibitor {
        fn get_flags(&self) -> u32 {
            if self.video.load(Ordering::SeqCst) {
                8
            } else {
                4
            }
        }
        fn get_reason(&self) -> &str {
            self.polls.fetch_add(1, Ordering::SeqCst);
            "Video Wake Lock"
        }
    }

    fn private_bus() -> (Child, String) {
        let mut bus = Child(
            Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        (bus, address.trim().to_string())
    }

    mod shortcuts {
        use super::*;
        use std::collections::HashMap;
        use zbus::zvariant::{OwnedValue, Value};
        type Props = HashMap<String, OwnedValue>;
        const ROOT: &str = "/org/freedesktop/portal/desktop";
        const SESSION: &str = "/org/freedesktop/portal/desktop/session/dwell";
        const API: &str = "org.freedesktop.portal.GlobalShortcuts";

        struct Portal(std::sync::mpsc::Sender<(String, String)>);

        // Reply before returning the handle to exercise cached consent.
        async fn reply(bus: &zbus::Connection, key: &str, value: Value<'_>) -> OwnedObjectPath {
            let request = OwnedObjectPath::try_from(format!("{ROOT}/request/{key}")).unwrap();
            bus.emit_signal(None::<&str>, &request, "org.freedesktop.portal.Request", "Response",
                &(0u32, HashMap::from([(key, value)]))).await.unwrap();
            request
        }

        #[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts")]
        impl Portal {
            async fn create_session(&self, _options: Props, #[zbus(connection)] bus: &zbus::Connection) -> OwnedObjectPath {
                reply(bus, "session_handle", Value::from(SESSION)).await
            }

            async fn bind_shortcuts(&self, _session: OwnedObjectPath, shortcuts: Vec<(String, Props)>,
                _parent: String, _options: Props, #[zbus(connection)] bus: &zbus::Connection) -> OwnedObjectPath {
                let (id, mut props) = shortcuts.into_iter().next().unwrap();
                let preferred = String::try_from(props.remove("preferred_trigger").unwrap()).unwrap();
                self.0.send((id.clone(), preferred)).unwrap();
                let allowed = vec![(id, HashMap::from([("trigger_description", Value::from("Press <Control><Alt>space"))]))];
                reply(bus, "shortcuts", Value::from(allowed)).await
            }
        }

        #[test]
        fn wayland_activates_and_replaces_the_shortcut() {
            let (_bus, address) = private_bus();
            let (tx, rx) = std::sync::mpsc::channel();
            let portal = zbus::blocking::connection::Builder::address(address.as_str()).unwrap()
                .name("org.freedesktop.portal.Desktop").unwrap()
                .serve_at(ROOT, Portal(tx)).unwrap().build().unwrap();
            let session = Session::new();
            let settings = session.0.join("profile/settings.json");
            fs::write(&settings, r#"{"activeLayout":"clock"}"#).unwrap();
            let result = session.cmd(&["start"]).env("DBUS_SESSION_BUS_ADDRESS", address)
                .env("WAYLAND_DISPLAY","test").env("DWELL_TEST_SHORTCUTS","1").output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            let activate = |id: &str| portal.emit_signal(None::<&str>, ROOT, API, "Activated",
                &(OwnedObjectPath::try_from(SESSION).unwrap(), id, 1u64, Props::new())).unwrap();
            let wait = |visible: bool| {
                let until = Instant::now() + Duration::from_secs(10);
                while !session.state().contains(&format!("visible {visible}")) { assert!(Instant::now() < until); }
            };
            let (first, key) = rx.recv_timeout(Duration::from_secs(12)).unwrap();
            assert_eq!(key, "CTRL+ALT+space");
            wait(false);
            activate(&first);
            wait(true);
            gestures(&session, "key esc");
            wait(false);
            fs::write(&settings, r#"{"activeLayout":"clock","showShortcut":"Ctrl+Shift+D"}"#).unwrap();
            let (second, key) = rx.recv_timeout(Duration::from_secs(12)).unwrap();
            assert_eq!(key, "CTRL+SHIFT+d");
            activate(&first);
            std::thread::sleep(Duration::from_millis(350));
            assert!(session.state().contains("visible false"));
            activate(&second);
            wait(true);
        }
    }

    const PLAYER: &str = "/org/mpris/MediaPlayer2";
    struct Browser(Arc<AtomicBool>);

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Browser {
        #[zbus(property)]
        fn playback_status(&self) -> &str {
            if self.0.load(Ordering::SeqCst) {
                "Playing"
            } else {
                "Paused"
            }
        }
    }

    // VLC can report a local WebM URI and a duration with neither a title
    // nor an art URL. The test media has no audio and never opens a window.
    struct LocalVideo(String, Arc<AtomicUsize>, bool);

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl LocalVideo {
        #[zbus(property)]
        fn position(&self) -> i64 {
            self.1.load(Ordering::SeqCst) as i64
        }

        #[zbus(property)]
        fn can_seek(&self) -> bool {
            true
        }

        #[zbus(property)]
        fn playback_status(&self) -> &str {
            "Playing"
        }

        #[zbus(property)]
        fn metadata(&self) -> std::collections::HashMap<String, zbus::zvariant::OwnedValue> {
            use zbus::zvariant::{OwnedValue, Str};
            let mut meta = std::collections::HashMap::from([
                ("mpris:length".into(), OwnedValue::from(1_000_000i64)),
            ]);
            if self.2 {
                meta.insert("xesam:title".into(), OwnedValue::from(Str::from("Title from player")));
            }
            if !self.0.is_empty() {
                meta.insert("xesam:url".into(), OwnedValue::from(Str::from(self.0.as_str())));
            }
            meta
        }
    }

    #[test]
    #[ignore = "requires FFmpeg with fd input and libvpx"]
    fn vlc_local_video_without_tags_shows_its_filename_and_a_wide_frame() {
        local_video("vlc", true, false);
    }

    #[test]
    #[ignore = "requires FFmpeg with fd input and libvpx"]
    fn duration_only_player_uses_its_single_open_video() {
        local_video("anonymous", false, false);
    }

    #[test]
    #[ignore = "requires FFmpeg with fd input and libvpx"]
    fn titled_video_without_uri_or_art_keeps_its_title_and_gets_a_frame() {
        local_video("totem", false, true);
    }

    fn local_video(name: &str, shares_uri: bool, titled: bool) {
        // Each mock exposes the test process's descriptors to Dwell.
        static LOCAL_FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOCAL_FILES.lock().unwrap_or_else(|e| e.into_inner());
        let session = Session::new();
        let file = session.0.join("Test clip [abc-D_12345].webm");
        let make = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                if shares_uri {
                    // Both the static sample and first live position are in the black intro.
                    "testsrc2=size=960x540:rate=5:duration=1,drawbox=color=black:t=fill:enable='lt(t,0.35)'"
                } else {
                    "testsrc2=size=960x540:rate=5:duration=1"
                },
                "-an",
                "-threads",
                "1",
                "-c:v",
                "libvpx",
                "-deadline",
                "realtime",
            ])
            .arg(&file)
            .status()
            .unwrap();
        assert!(make.success());
        let (_bus, address) = private_bus();
        // With two files open there is no reliable way to tell which is playing.
        let extra = (!shares_uri).then(|| {
            let other = session.0.join("Other.webm");
            fs::copy(&file, &other).unwrap();
            fs::File::open(other).unwrap()
        });
        let _open = (!shares_uri).then(|| fs::File::open(&file).unwrap());
        let uri = if shares_uri {
            format!("file://{}", file.display()).replace(' ', "%20")
        } else {
            String::new()
        };
        let position = Arc::new(AtomicUsize::new(200_000));
        let _player = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name(format!("org.mpris.MediaPlayer2.{name}"))
            .unwrap()
            .serve_at(PLAYER, LocalVideo(uri, position.clone(), titled))
            .unwrap()
            .build()
            .unwrap();
        fs::write(session.0.join("profile/settings.json"),
            r#"{"trayIcon":false,"activeLayout":"music","layouts":[{"id":"music","name":"Music","tiles":[{"widget":"media","col":0,"row":0,"cols":22,"rows":12}]}]}"#).unwrap();
        // Record only the decoder seek times. Forward the descriptor and arguments
        // to the real decoder so the tile is still rendering real frames.
        use std::os::unix::fs::PermissionsExt;
        let shim = session.0.join("ffmpeg");
        fs::write(&shim, r#"#!/bin/sh
echo "$*" >> "$PREVIEW_LOG"
PATH="$ORIGINAL_PATH"
exec ffmpeg "$@"
"#).unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
        let log = session.0.join("frames.log");
        let original = std::env::var("PATH").unwrap();
        let start = session
            .cmd(&["show"])
            .env("PREVIEW_LOG", &log)
            .env("ORIGINAL_PATH", &original)
            .env("PATH", format!("{}:{original}", session.0.display()))
            .env_remove("DWELL_TEST_MEDIA")
            .env("XDG_CACHE_HOME", session.0.join("cache"))
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .output()
            .unwrap();
        assert!(
            start.status.success(),
            "{}",
            String::from_utf8_lossy(&start.stderr)
        );
        expect_media(&session, "media-state", &format!("PLAYING · {}", name.to_uppercase()));
        if let Some(other) = extra {
            expect_media(&session, "media-track", if titled { "Title from player" } else { "Unknown title" });
            expect_media(&session, "media-art", "0x0");
            drop(other);
        }
        expect_media(&session, "media-track", if titled { "Title from player" } else { "Test clip" });
        expect_media(&session, "media-art", "768x432");
        if shares_uri {
            let frames = || fs::read_to_string(&log).unwrap_or_default();
            let wait = |needle: &str| {
                let until = Instant::now() + Duration::from_secs(8);
                while !frames().contains(needle) {
                    assert!(Instant::now() < until, "missing {needle} in {}", frames());
                    std::thread::sleep(Duration::from_millis(50));
                }
            };
            wait("-ss 0.200");
            wait("-ss 0.450");
            std::thread::sleep(Duration::from_millis(500));
            position.store(700_000, Ordering::SeqCst);
            wait("-ss 0.700");
            let preference = session.0.join("profile/media-preview.json");
            let toggle = |value: &str| {
                fs::write(session.0.join("profile/crash-test.txt"), "invoke mouse click 370 460\n").unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while fs::read_to_string(&preference).unwrap_or_default() != value {
                    assert!(Instant::now() < until, "thumbnail toggle did not save {value}");
                    std::thread::sleep(Duration::from_millis(100));
                }
            };
            gestures(&session, "mouse click 250 370");
            assert!(!preference.exists(), "clicking the image outside Live changed the preference");
            toggle("false");
            position.store(400_000, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(6));
            assert!(!frames().contains("-ss 0.400"));
            toggle("true");
            wait("-ss 0.400");
            fs::write(session.0.join("profile/crash-test.txt"), "invoke hide\n").unwrap();
            std::thread::sleep(Duration::from_secs(2));
            position.store(600_000, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(5));
            assert!(!frames().contains("-ss 0.600"));
        }
    }

    #[test]
    fn media_follows_the_latest_browser_even_if_a_signal_is_lost() {
        let (_bus, address) = private_bus();
        let browser = |name: &str, playing| {
            let flag = Arc::new(AtomicBool::new(playing));
            let server = zbus::blocking::connection::Builder::address(address.as_str())
                .unwrap()
                .name(format!("org.mpris.MediaPlayer2.{name}"))
                .unwrap()
                .serve_at(PLAYER, Browser(flag.clone()))
                .unwrap()
                .build()
                .unwrap();
            (server, flag)
        };
        let (_brave, brave_playing) = browser("brave", true);
        let (vivaldi, vivaldi_playing) = browser("vivaldi", false);
        let session = Session::new();
        fs::write(session.0.join("profile/settings.json"),
            r#"{"trayIcon":false,"activeLayout":"music","layouts":[{"id":"music","name":"Music","tiles":[{"widget":"media","col":0,"row":0,"cols":22,"rows":12}]}]}"#).unwrap();
        let start = session
            .cmd(&["show"])
            .env_remove("DWELL_TEST_MEDIA")
            .env("DBUS_SESSION_BUS_ADDRESS", address.as_str())
            .output()
            .unwrap();
        assert!(
            start.status.success(),
            "{}",
            String::from_utf8_lossy(&start.stderr)
        );
        let expect = |wanted: &str| expect_media(&session, "media-state", wanted);
        expect("PLAYING · BRAVE");
        // Both play. No signal this time, so only the visible worker's
        // reconciliation will notice the new player.
        vivaldi_playing.store(true, Ordering::SeqCst);
        expect("PLAYING · VIVALDI");
        brave_playing.store(false, Ordering::SeqCst);
        vivaldi_playing.store(false, Ordering::SeqCst);
        vivaldi
            .emit_signal(
                None::<&str>,
                PLAYER,
                "org.mpris.MediaPlayer2.Player",
                "Seeked",
                &0_i64,
            )
            .unwrap();
        expect("PAUSED · VIVALDI");
        drop(vivaldi);
        expect("PAUSED · BRAVE");
    }

    fn expect_media(session: &Session, action: &str, wanted: &str) {
        let until = Instant::now() + Duration::from_secs(12);
        loop {
            let actual = session.inspect(action, "");
            if actual == wanted {
                return;
            }
            assert!(Instant::now() < until, "expected {wanted}, found {actual}");
            std::thread::sleep(Duration::from_millis(90));
        }
    }

    // A policy-only session manager, no hardware monitors or desktop bus.
    struct PrivateAudio {
        root: PathBuf,
        server: String,
        children: Vec<Child>,
    }

    impl PrivateAudio {
        fn new(session: &Session) -> Self {
            let root = session.0.clone();
            let runtime = root.join("run");
            fs::create_dir(runtime.join("pulse")).unwrap();
            let socket = runtime.join("pulse/native");
            let mut audio = Self {
                root,
                server: format!("unix:{}", socket.display()),
                children: Vec::new(),
            };
            let wait = |path: &std::path::Path| {
                let end = Instant::now() + Duration::from_secs(5);
                while !path.exists() {
                    assert!(Instant::now() < end, "missing test socket {path:?}");
                    std::thread::sleep(Duration::from_millis(20));
                }
            };
            audio
                .children
                .push(Child(audio.command("pipewire").spawn().unwrap()));
            wait(&runtime.join("pipewire-0"));
            audio
                .children
                .push(Child(audio.command("pipewire-pulse").spawn().unwrap()));
            wait(&socket);
            audio.children.push(Child(
                audio
                    .command("wireplumber")
                    .arg("--profile=policy")
                    .spawn()
                    .unwrap(),
            ));
            audio.wait_for_default("auto_null");
            audio
        }

        fn command(&self, name: &str) -> Command {
            let runtime = self.root.join("run");
            let mut cmd = Command::new(name);
            cmd.env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", self.root.join("a home"))
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("PIPEWIRE_RUNTIME_DIR", &runtime)
                .env("PULSE_RUNTIME_PATH", runtime.join("pulse"))
                .env("PULSE_SERVER", &self.server)
                .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
                .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null")
                .stderr(std::process::Stdio::null());
            cmd
        }

        fn control(&self, args: &[&str]) -> String {
            let out = self
                .command("pactl")
                .arg(format!("--server={}", self.server))
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "pactl {args:?} failed");
            String::from_utf8(out.stdout).unwrap()
        }

        fn wait_for_default(&self, name: &str) {
            let end = Instant::now() + Duration::from_secs(6);
            while self.control(&["get-default-sink"]).trim() != name {
                assert!(Instant::now() < end, "no default output {name}");
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    }

    #[test]
    #[ignore = "requires PipeWire, WirePlumber 0.5, mpv and pactl"]
    fn mpv_without_mpris_takes_over_from_a_paused_browser_and_releases_it() {
        use std::io::Write;
        use std::os::unix::net::UnixStream;

        let session = Session::new();
        let (_bus, address) = private_bus();
        let playing = Arc::new(AtomicBool::new(false));
        let browser = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name("org.mpris.MediaPlayer2.vivaldi.instance1")
            .unwrap()
            .serve_at(PLAYER, Browser(playing.clone()))
            .unwrap()
            .build()
            .unwrap();
        let audio = PrivateAudio::new(&session);
        fs::write(session.0.join("profile/settings.json"),
            r#"{"trayIcon":false,"activeLayout":"music","layouts":[{"id":"music","name":"Music","tiles":[{"widget":"media","col":0,"row":0,"cols":22,"rows":12}]}]}"#).unwrap();
        let start = session
            .cmd(&["show"])
            .env_remove("DWELL_TEST_MEDIA")
            .env("PULSE_SERVER", &audio.server)
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .output()
            .unwrap();
        assert!(
            start.status.success(),
            "{}",
            String::from_utf8_lossy(&start.stderr)
        );
        let expect = |wanted: &str| expect_media(&session, "media-state", wanted);
        expect("PAUSED · VIVALDI");

        // Native mpv playing zero PCM on the isolated server, no MPRIS plugin.
        let ipc = session.0.join("test-mpv.sock");
        let mpv = Child(
            audio
                .command("mpv")
                .arg(format!("--input-ipc-server={}", ipc.display()))
                .args([
                    "--no-config",
                    "--no-video",
                    "--no-terminal",
                    "--ao=pipewire",
                    "--demuxer=rawaudio",
                    "--force-media-title=Testing a silent stream",
                    "-",
                ])
                .stdin(fs::File::open("/dev/zero").unwrap())
                .spawn()
                .unwrap(),
        );
        expect("PLAYING · MPV");
        expect_media(&session, "media-track", "Testing a silent stream");
        let mut test_player = UnixStream::connect(ipc).unwrap();
        let mut set_pause = |pause: bool| {
            let command = serde_json::json!({ "command": ["set_property", "pause", pause] });
            writeln!(test_player, "{command}").unwrap();
        };
        set_pause(true);
        expect("PAUSED · MPV");
        expect_media(&session, "media-track", "Testing a silent stream");
        set_pause(false);
        expect("PLAYING · MPV");
        let switch_browser = |active| {
            playing.store(active, Ordering::SeqCst);
            browser
                .emit_signal(
                    None::<&str>,
                    PLAYER,
                    "org.mpris.MediaPlayer2.Player",
                    "Seeked",
                    &0_i64,
                )
                .unwrap();
        };
        switch_browser(true);
        expect("PLAYING · VIVALDI");
        switch_browser(false);
        expect("PLAYING · MPV");
        drop(mpv);
        expect("PAUSED · VIVALDI");
    }

    #[test]
    #[ignore = "requires PipeWire, WirePlumber 0.5, pacat and pactl"]
    fn system_volume_is_live_and_follows_the_default_output() {
        let session = Session::new();
        let (_bus, address) = private_bus();
        let _browser = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name("org.mpris.MediaPlayer2.vivaldi.instance1")
            .unwrap()
            .serve_at(PLAYER, Browser(Arc::new(AtomicBool::new(true))))
            .unwrap()
            .build()
            .unwrap();
        let audio = PrivateAudio::new(&session);
        for output in ["speakers", "headphones"] {
            audio.control(&[
                "load-module",
                "module-null-sink",
                &format!("sink_name={output}"),
            ]);
        }
        audio.control(&["set-default-sink", "speakers"]);
        audio.wait_for_default("speakers");
        audio.control(&["set-sink-volume", "speakers", "70%"]);
        audio.control(&["set-sink-volume", "headphones", "35%"]);
        let _silent = Child(
            audio
                .command("pacat")
                .args(["--playback", "--client-name=Dwell-Test", "--volume=65536"])
                .stdin(fs::File::open("/dev/zero").unwrap())
                .spawn()
                .unwrap(),
        );
        let mut settings: serde_json::Value =
            serde_json::from_str(include_str!("../examples/desktop/settings.json")).unwrap();
        settings["desktopStyle"] = "classic".into();
        settings["trayIcon"] = false.into();
        fs::write(
            session.0.join("profile/settings.json"),
            settings.to_string(),
        )
        .unwrap();
        let start = session
            .cmd(&["show"])
            .env_remove("DWELL_TEST_MEDIA")
            .env("DWELL_TEST_HEADLESS", "2560x1440")
            .env("PULSE_SERVER", &audio.server)
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .output()
            .unwrap();
        assert!(
            start.status.success(),
            "{}",
            String::from_utf8_lossy(&start.stderr)
        );
        assert_eq!(
            session.inspect("media-state", "VIVALDI"),
            "PLAYING · VIVALDI"
        );
        let read = |kind: &str, name: &str| {
            let data = audio.control(&["-f", "json", "list", kind]);
            let entries: Vec<serde_json::Value> = serde_json::from_str(&data).unwrap();
            let device = entries
                .iter()
                .find(|d| d["name"] == name || d["properties"]["application.name"] == name)
                .expect("missing test audio target");
            let level = device["volume"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap()["value"]
                .as_f64()
                .unwrap()
                / 65536.0;
            (level, device["mute"].as_bool().unwrap())
        };
        let player_before = read("sink-inputs", "Dwell-Test");
        let drag = |event: &str, x: u32, output: &str, expected: f64, muted: bool| {
            let file = session.0.join("profile/crash-test.txt");
            fs::write(&file, format!("invoke mouse {event} {x} 1298\n")).unwrap();
            let end = Instant::now() + Duration::from_secs(8);
            loop {
                let (actual, is_muted) = read("sinks", output);
                if fs::read(&file).unwrap().is_empty()
                    && is_muted == muted
                    && (actual - expected).abs() < 0.025
                {
                    eprintln!("{event}: {output} {:.0}% muted={is_muted}", actual * 100.);
                    break;
                }
                assert!(
                    Instant::now() < end,
                    "{event} {output}: actual {actual} muted={is_muted}, wanted {expected} muted={muted}"
                );
                std::thread::sleep(Duration::from_millis(75));
            }
        };
        drag("down", 1325, "speakers", 0.2, false);
        drag("move", 1422, "speakers", 0.8, false);
        drag("move", 1374, "speakers", 0.5, false);
        drag("up", 1374, "speakers", 0.5, false);
        assert!((read("sinks", "headphones").0 - 0.35).abs() < 0.01);
        audio.control(&["set-default-sink", "headphones"]);
        audio.wait_for_default("headphones");
        drag("click", 1255, "headphones", 0.35, true);
        drag("down", 1422, "headphones", 0.8, false);
        drag("up", 1422, "headphones", 0.8, false);
        assert!((read("sinks", "speakers").0 - 0.5).abs() < 0.01);

        // Also sample a continuous drag, without any pauses between
        // movements. Observe the server well before the synthetic release.
        let control = session.0.join("profile/crash-test.txt");
        fs::write(&control, "invoke sweep 1325 1298 1422 1298 1200 4\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !fs::read(&control).unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(25));
        }
        let mut levels = std::collections::BTreeSet::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            levels.insert((read("sinks", "headphones").0 * 100.).round() as i32);
            std::thread::sleep(Duration::from_millis(45));
        }
        assert_eq!(read("sink-inputs", "Dwell-Test"), player_before);
        assert!((read("sinks", "speakers").0 - 0.5).abs() < 0.01);
        eprintln!("{} distinct output levels during the drag", levels.len());
        assert!(
            levels.len() >= 8,
            "volume stalled during the drag: {levels:?}"
        );
    }

    #[test]
    fn quick_dismissal_extends_idle_but_manual_show_and_snooze_preserve_settings() {
        let (_bus, address) = private_bus();
        let _idle = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name("org.gnome.Mutter.IdleMonitor")
            .unwrap()
            .serve_at("/org/gnome/Mutter/IdleMonitor/Core", Idle)
            .unwrap()
            .build()
            .unwrap();
        let session = Session::new();
        let path = session.0.join("profile/settings.json");
        let original = r#"{"activeLayout":"clock","trayIcon":false,"idle":{"timeoutSeconds":60,"suppressWhenFullscreen":false}}"#;
        fs::write(&path, original).unwrap();
        let start = session.cmd(&["start"])
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .env("DWELL_TEST_INCHES", "18")
            .output().unwrap();
        assert!(start.status.success(), "{}", String::from_utf8_lossy(&start.stderr));
        let wait_for = |visible: bool| {
            let until = Instant::now() + Duration::from_secs(18);
            while !session.state().contains(&format!("visible {visible}")) {
                assert!(Instant::now() < until, "dashboard visibility did not become {visible}");
            }
        };
        let delay = || session.inspect("idle-delay", "");
        wait_for(true);
        gestures(&session, "key esc");
        wait_for(false);
        assert_eq!(delay(), "Some(120)");
        session.run(&["show"]);
        gestures(&session, "key esc");
        wait_for(false);
        assert_eq!(delay(), "Some(120)");
        session.run(&["show"]);
        gestures(&session, "mouse click 1130 8");
        gestures(&session, "mouse click 1040 220");
        wait_for(false);
        assert_eq!(delay(), "None");
        // The idle monitor still reports ten minutes. Allow a fresh idle
        // check to make sure it is the snooze keeping the window hidden.
        gestures(&session, "forget-idle");
        std::thread::sleep(Duration::from_secs(3));
        assert!(session.state().contains("visible false"));
        session.run(&["show"]);
        wait_for(true);
        gestures(&session, "mouse click 1120 8");
        gestures(&session, "mouse click 1030 275");
        assert_eq!(delay(), "Some(60)");
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn video_blocks_idle_only_and_releasing_it_allows_automatic_show() {
        let (_bus, address) = private_bus();
        let video = Arc::new(AtomicBool::new(true));
        let polls = Arc::new(AtomicUsize::new(0));
        let _server = zbus::blocking::connection::Builder::address(address.as_str())
            .unwrap()
            .name("org.gnome.Mutter.IdleMonitor")
            .unwrap()
            .name("org.gnome.SessionManager")
            .unwrap()
            .serve_at("/org/gnome/Mutter/IdleMonitor/Core", Idle)
            .unwrap()
            .serve_at("/org/gnome/SessionManager", Manager)
            .unwrap()
            .serve_at(
                LOCK,
                Inhibitor {
                    video: video.clone(),
                    polls: polls.clone(),
                },
            )
            .unwrap()
            .build()
            .unwrap();
        let session = Session::new();
        fs::write(session.0.join("profile/settings.json"),
            r#"{"activeLayout":"clock","trayIcon":false,"idle":{"timeoutSeconds":30,"suppressWhenFullscreen":false}}"#).unwrap();
        let start = session
            .cmd(&["start"])
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .output()
            .unwrap();
        assert!(
            start.status.success(),
            "{}",
            String::from_utf8_lossy(&start.stderr)
        );
        let until = Instant::now() + Duration::from_secs(15);
        while polls.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < until, "Dwell never queried the video lock");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(session.state().contains("visible false"));
        session.run(&["show"]);
        assert!(session.state().contains("visible true"));
        fs::write(session.0.join("profile/crash-test.txt"), "invoke hide\n").unwrap();
        let until = Instant::now() + Duration::from_secs(15);
        while !fs::read_to_string(session.0.join("profile/crash-test.txt"))
            .unwrap()
            .is_empty()
        {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(session.state().contains("visible false"));
        video.store(false, Ordering::SeqCst);
        while !session.state().contains("visible true") {
            assert!(
                Instant::now() < until,
                "audio alone continued to block automatic show"
            );
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.cmd(&["stop"]).output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn local_install_and_session_commands_preserve_settings() {
    let session = Session::new();
    let settings = session.0.join("profile/settings.json");
    let data = include_str!("../examples/desktop/settings.json");
    fs::write(&settings, data).unwrap();
    let exe = session.0.join("a home/.local/bin/dwell");
    let login = session.0.join("config/autostart/dwell.desktop");
    let menu = session.0.join("share/applications/dwell.desktop");
    let theme = session.0.join("share/icons/hicolor");
    let icon = theme.join("512x512/apps/dwell.png");
    // An existing cache must notice installs and removals inside 512x512/apps.
    fs::create_dir_all(icon.parent().unwrap()).unwrap();
    let age_theme = || {
        fs::File::open(&theme)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
    };
    let theme_refreshed =
        || fs::metadata(&theme).unwrap().modified().unwrap() > std::time::UNIX_EPOCH;
    age_theme();
    assert!(session.run(&["register", "--help"]).contains("cargo setup"));
    assert_eq!(
        session.cmd(&["regster"]).output().unwrap().status.code(),
        Some(2)
    );
    assert!(!exe.exists());
    session.run(&["install"]);
    assert!(exe.is_file() && !login.exists());
    let launcher = fs::read_to_string(&menu).unwrap();
    assert!(launcher.contains(&format!("Exec=\"{}\" --show", exe.display())));
    assert!(launcher.lines().any(|line| line == "Icon=dwell"));
    assert!(theme_refreshed());
    assert_eq!(
        fs::read(&icon).unwrap(),
        include_bytes!("../ui/icons/app.png")
    );
    session.run(&["autostart", "on"]);
    assert!(login.exists());
    assert!(session.run(&["status"]).contains("stopped"));
    session.run(&["autostart", "off"]);
    assert!(!login.exists());
    session.run(&["setup"]);
    assert!(fs::read_to_string(&login)
        .unwrap()
        .contains(&format!("Exec=\"{}\" --daemon", exe.display())));
    assert!(session.state().contains("visible false"));
    let running = session.run(&["status"]);
    assert!(running.contains("running (PID") && running.contains("enabled"));
    session.run(&["autostart", "off"]);
    assert!(session.run(&["status"]).contains("running (PID"));
    assert!(!login.exists());
    session.run(&["autostart", "on"]);
    assert_eq!(
        session
            .cmd(&["autostart", "no"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
    assert!(login.exists());
    session.run(&["start"]);
    session.run(&["autostart"]);
    session.run(&["daemon"]);
    assert_eq!(running, session.run(&["status"]));
    session.run(&["show"]);
    assert!(session.state().contains("visible true"));
    session.run(&["config"]);
    assert!(session.state().contains("settings true"));
    session.run(&["restart"]);
    assert_ne!(running, session.run(&["status"]));
    session.run(&["stop"]);
    assert!(session.run(&["status"]).contains("stopped"));
    session.run(&["config"]);
    assert!(session.state().contains("settings true"));
    session.run(&["unregister"]);
    assert!(!login.exists() && exe.is_file());
    session.run(&["register"]);
    assert!(session.run(&["status"]).contains("running (PID"));
    assert!(login.exists());
    age_theme();
    session.run(&["uninstall"]);
    assert!(theme_refreshed());
    assert!(!exe.exists() && !menu.exists() && !icon.exists());
    assert_eq!(fs::read_to_string(settings).unwrap(), data);
    fs::write(&exe, "unrelated").unwrap();
    for verb in ["install", "uninstall"] {
        assert!(!session.cmd(&[verb]).output().unwrap().status.success());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "unrelated");
    }
}

fn media_dashboard(playing: bool) -> Session {
    let session = Session::new();
    fs::write(session.0.join("profile/settings.json"),
        r#"{"trayIcon":false,"activeLayout":"music","layouts":[{"id":"music","name":"Music","tiles":[{"widget":"media","col":0,"row":0,"cols":22,"rows":12}]}]}"#).unwrap();
    fs::write(session.0.join("media.json"), serde_json::json!({
        "players": [{"key":"test","title":"Test track","app":"Videos","playing":playing,
                     "position":10,"length":4000,"can_seek":true}]
    }).to_string()).unwrap();
    session.run(&["show"]);
    assert_eq!(session.inspect("media-track", ""), "Test track");
    session
}

fn gestures(session: &Session, commands: &str) {
    let file = session.0.join("profile/crash-test.txt");
    let commands: String = commands.split(';').map(|s| format!("invoke {s}\n")).collect();
    fs::write(&file, commands).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !fs::read_to_string(&file).unwrap().is_empty() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(40));
    }
    std::thread::sleep(Duration::from_millis(120));
}

#[test]
fn repeat_gestures_on_the_playback_bar_and_editor() {
    let session = media_dashboard(true);
    let range = || session.inspect("media-range", "");
    let send = |commands| gestures(&session, commands);
    // A plain drag still seeks. A Shift-drag in reverse orders the endpoints.
    send("mouse down 650 493;mouse move 700 493;mouse up 700 493");
    assert_eq!(range(), "-");
    assert!(fs::read_to_string(session.0.join("media.json.log")).unwrap().contains("test Seek("));
    send("mouse down 980 493 shift;mouse move 720 493;mouse up 720 493");
    let original = range();
    let (start, end) = original.split_once('-').unwrap();
    assert!(!start.is_empty() && !end.is_empty());
    send("mouse down 720 493;mouse move 800 493;mouse up 800 493");
    let adjusted = range();
    assert_ne!(adjusted, original);
    assert!(adjusted.ends_with(end));
    send("mouse click 1050 90");
    send("mouse down 980 493;mouse move 918 493;mouse up 918 493");
    assert_eq!(range(), adjusted, "editing must not seek until confirmed");
    send("mouse click 1160 90");
    let updated = range();
    assert_ne!(updated, adjusted);
    assert_eq!(updated.split_once('-').unwrap().0, adjusted.split_once('-').unwrap().0);
    send("mouse click 1050 90");
    send("mouse down 918 493;mouse move 873 493;mouse up 873 493;key esc");
    assert_eq!(range(), updated);
    assert!(session.state().contains("visible true"));
}

#[test]
fn playback_tools_repeat_and_then_pause_while_hidden() {
    let session = media_dashboard(true);
    let send = |commands| gestures(&session, commands);
    // Use the actual header buttons, edit both fields and submit with Enter.
    send("mouse click 1128 90");
    send("key a ctrl;type 5;key enter;key a ctrl;type 0:04;key enter");
    send("key a ctrl;type 0:05;mouse click 1160 90");
    assert!(!session.0.join("media.json.log").exists(), "invalid range sent a playback command");
    send("key a ctrl;type 0:07;key enter");
    send("mouse click 1177 90");
    send("key a ctrl;type 0:05;key enter;hide");
    std::thread::sleep(Duration::from_secs(6));
    assert!(session.state().contains("visible false"));
    let commands = fs::read_to_string(session.0.join("media.json.log")).unwrap();
    assert!(commands.matches("test Seek(5.0)").count() >= 2, "{commands}");
    assert_eq!(commands.matches("test Pause").count(), 1, "{commands}");
    assert!(commands.ends_with("test Pause\n"), "{commands}");
}

#[test]
fn preview_both_ends_and_restore_paused_player_without_setting_a_loop() {
    let session = media_dashboard(false);
    let send = |commands| gestures(&session, commands);
    send("mouse click 1128 90");
    send("key a ctrl;type 20;key enter;key a ctrl;type 40");
    send("mouse click 660 550;mouse click 735 550");
    std::thread::sleep(Duration::from_millis(2500));
    send("mouse click 1032 550");
    std::thread::sleep(Duration::from_millis(2500));
    let log = fs::read_to_string(session.0.join("media.json.log")).unwrap();
    assert_eq!(log.lines().collect::<Vec<_>>(), [
        "test Seek(21.0)", "test Play", "test Pause", "test Seek(10.0)",
        "test Seek(38.0)", "test Play", "test Pause", "test Seek(10.0)",
    ]);
    assert_eq!(session.inspect("media-range", ""), "-");
}

#[test]
fn lighting_persists_across_hide_and_restart_and_preserves_other_settings() {
    let session = Session::new();
    let path = session.0.join("profile/settings.json");
    let mut settings: serde_json::Value = serde_json::from_str(include_str!("../examples/desktop/settings.json")).unwrap();
    settings["desktopStyle"] = "playfulDay".into();
    settings["trayIcon"] = false.into();
    settings["idle"] = serde_json::json!({"timeoutSeconds":60,"suppressWhenFullscreen":true});
    fs::write(&path, settings.to_string()).unwrap();
    let show = || {
        let out = session.cmd(&["show"]).env("DWELL_TEST_HEADLESS", "2500x1440").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    let scene = || session.inspect("lighting", "");
    let saved = || serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap();
    show();
    assert_eq!(scene(), "day");
    gestures(&session, "mouse move 2320 1");
    gestures(&session, "mouse click 2320 50");
    assert_eq!(scene(), "night");
    settings["desktopStyle"] = "playfulNight".into();
    assert_eq!(saved(), settings);
    gestures(&session, "key esc");
    assert!(session.state().contains("visible false"));
    show();
    assert_eq!(scene(), "night");
    session.run(&["stop"]);
    show();
    assert_eq!(scene(), "night");
    gestures(&session, "mouse move 2320 1439");
    gestures(&session, "mouse click 2320 1390");
    assert_eq!(scene(), "day");
    settings["desktopStyle"] = "playfulDay".into();
    assert_eq!(saved(), settings);
}
