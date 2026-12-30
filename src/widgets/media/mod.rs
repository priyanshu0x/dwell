//! Now playing: what a player or browser tab reports to the system, with
//! play / pause, skip, seek and the volume.
//!
//! - `source`: what is asked of the OS, and the worker thread that asks.
//!   Nothing here blocks the UI thread; the OS tells the worker when
//!   something changed, and the worker wakes the UI.
//! - `windows`, `mpris`: the two real sources. `fake`: the one tests drive.
//! - `model`: what the tile shows, including a press before the player
//!   confirmed it.
//!
//! While no tile is on screen (dashboard hidden, or a layout without this
//! widget) only active playback schedules need to read player state.

#[cfg(feature = "test-hooks")]
mod fake;
mod model;
mod timers;
#[cfg(all(unix, not(target_os = "macos")))]
mod mpris;
mod source;
#[cfg(all(unix, not(target_os = "macos")))]
mod system_audio;
#[cfg(all(unix, not(target_os = "macos")))]
mod thumbnail;
#[cfg(windows)]
mod windows;

use super::{Beat, Env, Outbox, TileUse, VariantSpec, Wake, Widget, WidgetSpec};
use crate::{Dashboard, MediaView};
use model::{Action, Model};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use source::{Driver, Msg, Snapshot, Volume};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub const SPEC: WidgetSpec = WidgetSpec {
    id: "media",
    name: "Now playing",
    available: true,
    // Fluid. The card holds the cover, three lines, the bar, the buttons
    // and the volume; the strip is the cover, two lines and the buttons.
    variants: &[VariantSpec { id: "card", min_cols: 11, min_rows: 6 }, VariantSpec { id: "strip", min_cols: 9, min_rows: 4 }],
    secret_fields: &[],
    validate: super::accept_any,
    settings: &[],
};

const ACT_TOGGLE: i32 = 1;
const ACT_NEXT: i32 = 2;
const ACT_PREVIOUS: i32 = 3;
const ACT_MUTE: i32 = 4;
const ACT_SWITCH: i32 = 5;

pub struct Media {
    target: Rc<RefCell<Option<source::Player>>>,
    sender: Rc<RefCell<Option<std::sync::mpsc::Sender<Msg>>>>,
    schedule: timers::Schedule,
    actions: Rc<RefCell<Vec<Action>>>,
    /// Started by the first tile that shows, so a process that never shows
    /// one (the settings window, a layout without it) opens nothing.
    driver: Option<Driver>,
    model: Model,
    snapshot: Arc<Snapshot>,
    volume: Option<Volume>,
    generation: u64,
    /// The worker has been told a tile is on screen.
    active: bool,
    /// `update` ran since the last beat: a tile is on screen.
    touched: bool,
    settle: i32,
    /// The cover the window holds, so the pixels are handed over once.
    shown_cover: Option<u64>,
    dynamic: bool,
    preview: Option<String>,
    toggle_preview: Rc<std::cell::Cell<bool>>,
}

impl Media {
    pub fn new() -> Media {
        Media {
            target: Rc::default(),
            sender: Rc::default(),
            schedule: timers::Schedule::default(),
            actions: Rc::default(),
            driver: None,
            model: Model::default(),
            snapshot: Arc::default(),
            volume: None,
            generation: 0,
            active: false,
            touched: false,
            settle: 0,
            shown_cover: None,
            dynamic: true,
            preview: None,
            toggle_preview: Rc::default(),
        }
    }
}

#[cfg(test)]
#[test]
fn volume_changes_while_the_pointer_is_still_down() {
    use slint::platform::{PointerEventButton, WindowEvent};
    use slint_interpreter::{Compiler, Value};
    let screen = crate::custom::slint_rt::Headless::install().unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/widgets/media.slint");
    let mut source = std::fs::read_to_string(&path).unwrap();
    source.push_str(r#"
        export component VolumeTest inherits Window {
            width: 176px;
            height: 30px;
            VolumeRow { width: 176px; }
        }
    "#);
    let result = spin_on::spin_on(Compiler::default().build_from_source(source, path));
    let ui = result.component("VolumeTest").unwrap_or_else(|| panic!("{:?}", result.diagnostics().collect::<Vec<_>>())).create().unwrap();
    let level = Rc::new(std::cell::Cell::new(-1.0));
    let received = level.clone();
    ui.set_global_callback("MediaView", "set-volume", move |args| {
        if let Value::Number(value) = args[0] {
            received.set(value);
        }
        Value::Void
    }).unwrap();
    ui.show().unwrap();
    screen.settle(176.0, 30.0, 1.0);
    let at = |x| slint::LogicalPosition::new(x, 15.0);
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(56.0) });
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(56.0), button });
    assert!((level.get() - 0.2).abs() < 0.001);
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(116.0) });
    assert!((level.get() - 0.8).abs() < 0.001);
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(116.0), button });
    ui.hide().unwrap();
}

#[test]
fn live_help_requires_one_continuous_hover_over_the_switch() {
    use slint::platform::{update_timers_and_animations, WindowEvent};
    use slint_interpreter::{Compiler, Value};
    let screen = crate::custom::slint_rt::Headless::install().unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/widgets/media.slint");
    let mut source = std::fs::read_to_string(&path).unwrap();
    source.push_str(r#"
        export component HoverTest inherits Window {
            width: 500px; height: 200px;
            out property <bool> revealed: toggle.show;
            out property <bool> explaining: toggle.explaining;
            tile := TouchArea {
                x: 0px; width: 450px;
                toggle := LiveSwitch { x: 10px; y: 140px; show: tile.has-hover; help-room: 330px; }
            }
        }
    "#);
    let result = spin_on::spin_on(Compiler::default().build_from_source(source, path));
    let ui = result.component("HoverTest").unwrap_or_else(|| panic!("{:?}", result.diagnostics().collect::<Vec<_>>())).create().unwrap();
    ui.show().unwrap();
    screen.settle(500.0, 200.0, 1.0);
    let hover = |x| {
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, 155.0) });
        update_timers_and_animations();
    };
    let wait = |ms| {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        update_timers_and_animations();
    };
    let shown = |name| matches!(ui.get_property(name).unwrap(), Value::Bool(true));
    hover(300.0);
    assert!(shown("revealed") && !shown("explaining"));
    hover(50.0);
    wait(600);
    hover(300.0);
    hover(50.0);
    wait(600);
    assert!(!shown("explaining"));
    wait(500);
    assert!(shown("explaining"));
    hover(300.0);
    assert!(!shown("explaining") && shown("revealed"));
    hover(490.0);
    assert!(!shown("revealed"));
    ui.hide().unwrap();
}

impl Widget for Media {
    fn spec(&self) -> &'static WidgetSpec {
        &SPEC
    }

    fn attach(&mut self, ui: &Dashboard, wake: &Wake) {
        let view = ui.global::<MediaView>();
        let (actions, waker) = (self.actions.clone(), wake.clone());
        let push = move |action| {
            actions.borrow_mut().push(action);
            waker.wake();
        };
        let act = push.clone();
        view.on_act(move |code| {
            act(match code {
                ACT_TOGGLE => Action::Toggle,
                ACT_NEXT => Action::Next,
                ACT_PREVIOUS => Action::Previous,
                ACT_MUTE => Action::Mute,
                ACT_SWITCH => Action::Switch,
                _ => return,
            });
        });
        let toggle = self.toggle_preview.clone();
        let wake = wake.clone();
        view.on_toggle_preview(move || {
            toggle.set(!toggle.get());
            wake.wake();
        });
        let selected = self.target.clone();
        let editing = Rc::new(RefCell::new(None));
        let capture = editing.clone();
        view.on_begin_schedule(move || *capture.borrow_mut() = selected.borrow().clone());
        let sender = self.sender.clone();
        view.on_time_seconds(|text| timers::seconds(&text, false).and_then(|s| i32::try_from(s).ok()).unwrap_or(-1));
        view.on_range_error(|first, last, length| {
            timers::repeat_range(&first, &last, length).err().unwrap_or_default().into()
        });
        let clip_sender = sender.clone();
        let clip_target = editing.clone();
        view.on_listen(move |which, first, last| {
            let request = if which == 0 {
                None
            } else {
                let Ok(timers::Change::Repeat(Some(range))) = timers::change(clip_target.borrow().as_ref(), true, false, &first, &last, false, Instant::now()) else { return };
                Some((range, which == 2))
            };
            if let Some(tx) = clip_sender.borrow().as_ref() { let _ = tx.send(Msg::Listen(request)); }
        });
        view.on_configure(move |repeat, clear, first, last, all| {
            let change = match timers::change(editing.borrow().as_ref(), repeat, clear, &first, &last, all, Instant::now()) {
                Ok(change) => change,
                Err(message) => return message.into(),
            };
            if sender.borrow().as_ref().is_some_and(|tx| tx.send(Msg::Schedule(change)).is_ok()) {
                "".into()
            } else {
                "The media player is unavailable.".into()
            }
        });
        let seek = push.clone();
        view.on_seek(move |place| seek(Action::Seek(place)));
        view.on_set_volume(move |level| push(Action::Volume(level)));
    }

    fn background(&mut self, _env: &Env, beat: &Beat, _out: &mut Outbox) {
        // `update` runs every second while a tile is on screen, after this.
        if self.active && (!beat.dashboard_visible || !self.touched) {
            self.preview = None;
            self.active = false;
            if let Some(driver) = &self.driver {
                driver.send(Msg::Active(false));
            }
        }
        self.touched = false;
    }

    fn update(&mut self, env: &Env, _tiles: &[TileUse], force: bool) {
        self.touched = true;
        let preference = env.data_dir.join("media-preview.json");
        if self.driver.is_none() && env.persist {
            self.dynamic = std::fs::read_to_string(&preference).map_or(true, |s| s.trim() != "false");
        }
        if self.toggle_preview.replace(false) {
            self.dynamic = !self.dynamic;
            if env.persist && crate::settings::store::write_atomic(&preference, &self.dynamic.to_string()).is_err() {
                self.model.fail("Could not save the thumbnail preference.".into(), Instant::now());
            }
        }
        let driver = self.driver.get_or_insert_with(|| Driver::start(env.wake.clone()));
        if !self.active {
            *self.sender.borrow_mut() = Some(driver.tx.clone());
            self.active = true;
            driver.send(Msg::Active(true));
        }
        if force {
            driver.send(Msg::Dirty);
        }
        let failures = {
            let mut shared = driver.shared.lock().unwrap_or_else(|poison| poison.into_inner());
            if shared.generation != self.generation {
                self.generation = shared.generation;
                self.snapshot = shared.snapshot.clone();
                self.volume = shared.volume;
                self.schedule = shared.schedule.clone();
            }
            std::mem::take(&mut shared.failures)
        };
        let now = Instant::now();
        for failure in failures {
            self.model.fail(failure, now);
        }
        for action in self.actions.borrow_mut().drain(..) {
            if let Some((player, command)) = self.model.act(action, &self.snapshot, self.volume, now) {
                driver.send(Msg::Command(player, command));
            }
            // The sliders may let go of the place they were dropped at.
            self.settle = self.settle.wrapping_add(1);
        }
        self.model.settle(&self.snapshot, self.volume, now);
    }

    fn render(&mut self, ui: &Dashboard, _env: &Env, _tiles: &[TileUse], full: bool) {
        let view = self.model.view(&self.snapshot, self.volume, Instant::now());
        let out = ui.global::<MediaView>();
        let target = self.snapshot.players.get(view.player_index as usize);
        if out.get_editing() && !self.target.borrow().as_ref().zip(target).is_some_and(|(old, current)| {
            current.can_seek && old.key == current.key && old.title == current.title && old.artist == current.artist
                && old.timeline.map(|t| t.length as i32) == current.timeline.map(|t| t.length as i32)
        }) {
            out.invoke_cancel_loop();
        }
        *self.target.borrow_mut() = target.cloned();
        out.set_local_video(target.is_some_and(|p| p.local_video));
        out.set_dynamic_preview(self.dynamic);
        let preview = target.filter(|p| self.dynamic && p.local_video).map(|p| &p.key);
        if self.preview.as_ref() != preview {
            self.preview = preview.cloned();
            if let Some(driver) = &self.driver {
                driver.send(Msg::Preview(self.preview.clone()));
            }
        }
        out.set_player_name(target.map_or("", |p| p.app.as_str()).into());
        let range = self.schedule.repeat.as_ref();
        out.set_listening(self.schedule.listening());
        out.set_repeat_here(range.is_some_and(|r| target.is_some_and(|p| p.key == r.key)));
        out.set_repeat_start(range.map_or_else(String::new, |r| model::clock(r.start.into())).into());
        out.set_repeat_end(range.map_or_else(String::new, |r| model::clock(r.end.into())).into());
        out.set_countdown(self.schedule.countdown(Instant::now()).into());
        out.set_sleep_target(self.schedule.sleep.as_ref().map_or("", |s| s.label.as_str()).into());
        out.set_state(view.state);
        out.set_subtitle(view.subtitle.into());
        out.set_empty_title(view.empty_title.into());
        out.set_empty_body(view.empty_body.into());
        out.set_track(view.track.into());
        out.set_who(view.who.into());
        out.set_album(view.album.into());
        out.set_playing(view.playing);
        out.set_stream_only(view.stream_only);
        out.set_can_previous(view.can_previous);
        out.set_can_next(view.can_next);
        out.set_can_toggle(view.can_toggle);
        out.set_can_seek(view.can_seek);
        out.set_timed(view.timed);
        out.set_progress(view.progress);
        out.set_position(view.position.into());
        out.set_length(view.length.into());
        out.set_length_seconds(view.length_seconds);
        out.set_has_volume(view.has_volume);
        out.set_volume(view.volume);
        out.set_muted(view.muted);
        out.set_switch(if view.players > 1 { format!("{}/{}", view.player_index + 1, view.players).into() } else { "".into() });
        out.set_status(view.status.into());
        out.set_settle(self.settle);

        let cover = view.cover.as_ref().map(|cover| cover.id);
        if full || cover != self.shown_cover {
            self.shown_cover = cover;
            out.set_has_art(cover.is_some());
            out.set_art(view.cover.map_or_else(Image::default, |cover| {
                Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&cover.rgba, cover.width, cover.height))
            }));
        }
    }
}
