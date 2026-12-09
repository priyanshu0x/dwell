//! The widget contract. A widget is a tile that is given a rectangle and
//! data: it owns its data refresh, its slice of settings and its
//! view-model, and knows nothing about the window or the other tiles.
//! See docs/widgets.md.

pub mod pomodoro;
pub mod calendar;
pub mod media;
pub mod time_weather;
pub mod todos;

use crate::secrets::SecretStore;
use crate::settings::Settings;
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One way a widget can draw itself, with the smallest tile that fits it.
#[derive(Debug)]
pub struct VariantSpec {
    /// The value of a tile's `"variant"` option.
    pub id: &'static str,
    pub min_cols: u32,
    pub min_rows: u32,
}

/// Static facts about a widget, known without creating it, so settings can
/// be validated and placeholders drawn for widgets that aren't ported yet.
#[derive(Debug)]
pub struct WidgetSpec {
    /// The `"widget"` value of a tile and the key of its settings slice.
    pub id: &'static str,
    pub name: &'static str,
    /// False until the widget is ported; its tiles render as placeholders.
    pub available: bool,
    /// The first variant is the default. Never empty.
    pub variants: &'static [VariantSpec],
    /// Fields of the settings slice (`widgets.<id>`) that hold secrets. A
    /// plain string there is moved into the secret store on load.
    pub secret_fields: &'static [&'static str],
    /// Checks the settings slice; each problem names the field and the fix.
    /// Problems make settings.json invalid like any other mistake in it (the
    /// banner lists them and the last valid settings stay in use).
    pub validate: fn(&Map<String, Value>) -> Vec<String>,
    /// The fields of the slice the settings screen offers, in order. Fields
    /// not listed stay editable in settings.json only.
    pub settings: &'static [SettingField],
}

/// How the settings screen edits one field of a widget's slice.
#[derive(Debug)]
pub enum FieldKind {
    /// A string stored as typed (trimmed); empty removes the field.
    Text,
    /// One of `secret_fields`: typed once, stored in the secret store, shown
    /// afterwards only as "saved".
    Secret,
    /// `(value, label)` pairs; the first is what an absent field means.
    Choice(&'static [(&'static str, &'static str)]),
    /// A number stored as a JSON number. `default` is what an absent field
    /// means and is shown until the user types another; `whole` refuses
    /// fractions. The screen checks the range before `check` runs.
    Number { min: f64, max: f64, whole: bool, default: f64 },
    /// true or false, shown as ON / OFF; the value is what an absent field
    /// means.
    Switch(bool),
}

#[derive(Debug)]
pub struct SettingField {
    /// The key in `widgets.<id>`.
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub placeholder: &'static str,
    /// One line under the field: where to find the value, what it is for.
    pub help: &'static str,
    /// Checks a typed value before anything is saved; the message says what
    /// is wrong and how to fix it. Not called for an empty value.
    pub check: fn(&str) -> Result<(), String>,
}

/// For fields with nothing to check before saving.
pub fn any_text(_: &str) -> Result<(), String> {
    Ok(())
}

/// For widgets whose slice has nothing worth refusing.
pub fn accept_any(_: &Map<String, Value>) -> Vec<String> {
    Vec::new()
}

impl WidgetSpec {
    pub fn variant(&self, id: Option<&str>) -> Option<(usize, &'static VariantSpec)> {
        match id {
            None => Some((0, &self.variants[0])),
            Some(id) => self.variants.iter().enumerate().find(|(_, variant)| variant.id == id),
        }
    }
}

/// Every built-in widget, in the order they are listed to the user.
pub const SPECS: [&WidgetSpec; 5] = [&time_weather::SPEC, &todos::SPEC, &pomodoro::SPEC, &calendar::SPEC, &media::SPEC];

pub fn spec(id: &str) -> Option<&'static WidgetSpec> {
    SPECS.iter().copied().find(|spec| spec.id == id)
}

/// Instances of every ported widget. The host keeps them for the life of
/// the process, so state (a fetched forecast, a running timer) survives
/// layout switches.
pub fn create_all() -> Vec<Box<dyn Widget>> {
    vec![
        Box::new(time_weather::TimeWeather::new()),
        Box::new(todos::Todos::new()),
        Box::new(pomodoro::Pomodoro::new()),
        Box::new(calendar::Calendar::new()),
        Box::new(media::Media::new()),
    ]
}

/// Asks the host to call `update` and `render` again soon, from any thread.
/// Background work (a network fetch) uses it to show its result without
/// waiting for the next one-second tick.
#[derive(Clone)]
pub struct Wake(Arc<dyn Fn() + Send + Sync>);

impl Wake {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Wake {
        Wake(Arc::new(wake))
    }

    pub fn wake(&self) {
        (self.0)()
    }
}

/// What a widget may see of the app.
pub struct Env<'a> {
    pub settings: &'a Settings,
    /// This widget's `widgets.<id>` slice; an empty object when absent.
    pub options: &'a Map<String, Value>,
    pub secrets: &'a dyn SecretStore,
    /// For caches and widget data; the widget picks a file name of its own.
    pub data_dir: &'a Path,
    /// False in `--dev` runs: nothing may be written outside memory.
    pub persist: bool,
    /// This process is the tray daemon. `--dev` windows and `/s` screensaver
    /// sessions can run beside it, so state only one process may own (a
    /// running timer) is written only when this is true.
    pub daemon: bool,
    pub wake: &'a Wake,
}

/// Whether anyone is at the machine, as the host sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presence {
    /// In use, or at least not known to be left alone.
    #[default]
    Here,
    /// The dashboard is on screen and nobody has touched the machine for the
    /// idle timeout: it auto-opened, or was opened and then left.
    Idle,
    /// The workstation is locked, or the session is disconnected (another
    /// user switched in, a remote session dropped).
    Locked,
}

/// What `background` is told every second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Beat {
    /// Time since the previous beat while the machine was running...
    pub awake: Duration,
    /// ...and while it was asleep or hibernating. Both come from monotonic
    /// clocks, so changing the wall clock moves neither.
    pub asleep: Duration,
    pub presence: Presence,
    pub dashboard_visible: bool,
}

/// A short sound the host can play; named by meaning so every widget's
/// "something finished" sounds alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chime {
    /// Falling two-note bell: something ended, rest.
    Finish,
    /// Rising two-note bell: time to begin.
    Begin,
}

/// Something the user should notice while the dashboard is probably hidden.
/// The host delivers it: never while the workstation is locked (dropped),
/// held while a fullscreen app has the screen (when the user asked for that)
/// or Windows says now is a bad time, and dropped once `expires` passes.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub title: String,
    pub body: String,
    pub chime: Option<Chime>,
    /// A Windows notification from the tray icon. Skipped while the dashboard
    /// is on screen (the tile says it) and when the tray icon is turned off.
    pub toast: bool,
    /// Bring up the dashboard as well (daemon only).
    pub show_dashboard: bool,
    pub expires: Instant,
}

/// What `background` hands back to the host.
#[derive(Default)]
pub struct Outbox {
    pub alerts: Vec<Alert>,
}

impl Outbox {
    /// A newer alert from the same widget replaces one still waiting.
    pub fn alert(&mut self, alert: Alert) {
        self.alerts.push(alert);
    }
}

/// How a widget marks the tray icon. The strongest mark of all widgets wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Badge {
    #[default]
    None,
    /// Something is running (a timer).
    Active,
    /// Something waits for the user (a paused or finished timer).
    Attention,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrayItem {
    /// Passed back to `tray_action`.
    pub id: &'static str,
    pub title: String,
    /// False for an informational line.
    pub enabled: bool,
}

/// A widget's share of the tray: a tooltip line, a badge and menu items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayPart {
    /// Added to the tooltip; empty for none. Keep it to one short line and
    /// change it rarely (no seconds): the tooltip is rebuilt when it changes.
    pub status: String,
    pub badge: Badge,
    pub items: Vec<TrayItem>,
}

/// One tile of this widget in the active layout.
#[allow(dead_code, reason = "per-tile options beyond the variant arrive with the next widgets")]
#[derive(Clone, Copy, Debug)]
pub struct TileUse<'a> {
    pub variant: &'static VariantSpec,
    /// The tile's own options, e.g. `{"variant": "console"}`.
    pub options: &'a Map<String, Value>,
}

pub trait Widget {
    fn spec(&self) -> &'static WidgetSpec;

    /// Connects the callbacks of this widget's Slint global. Runs once per
    /// dashboard window (it is created on first show and then kept). A
    /// handler must not touch the widget directly: it queues what happened
    /// (`Rc<RefCell<Vec<..>>>` the widget owns) and calls `wake.wake()`, and
    /// the next `update` acts on it. Widgets without interaction skip this.
    fn attach(&mut self, _ui: &crate::Dashboard, _wake: &Wake) {}

    /// Runs on the UI thread once a second for the life of the process,
    /// whether the dashboard is hidden or not and whatever layout is active,
    /// before `update`. For widgets that keep time or react to the user
    /// leaving (a timer). Never touches Slint. Alerts go into `out`.
    fn background(&mut self, _env: &Env, _beat: &Beat, _out: &mut Outbox) {}

    /// This widget's share of the tray, read after `background` and after a
    /// tray action. `None` adds nothing.
    fn tray(&self) -> Option<TrayPart> {
        None
    }

    /// One of this widget's tray items was chosen.
    fn tray_action(&mut self, _id: &str, _env: &Env) {}

    /// The settings screen replaced one of this widget's secrets. The slice
    /// still holds the same reference, so nothing else tells the widget.
    fn secrets_changed(&mut self) {}

    /// What a restart now would interrupt ("the focus round"), if anything.
    /// An update waits until this is `None`.
    fn busy(&self) -> Option<&'static str> {
        None
    }

    /// Runs on the UI thread every second while the dashboard is visible and
    /// the active layout has at least one tile of this widget, and again
    /// after a `Wake`. Start background refreshes and collect their results
    /// here; never block. `force` is the user asking for fresh data (Ctrl+R).
    fn update(&mut self, env: &Env, tiles: &[TileUse], force: bool);

    /// Pushes the view-model into this widget's Slint global. Runs right
    /// after `update`. `full` is set when the dashboard window or the layout
    /// is new: push everything, including models that are costly to rebuild
    /// and are otherwise only replaced when their data changed.
    fn render(&mut self, ui: &crate::Dashboard, env: &Env, tiles: &[TileUse], full: bool);
}
