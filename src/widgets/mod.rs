//! The widget contract. A widget is a tile that is given a rectangle and
//! data: it owns its data refresh, its slice of settings and its
//! view-model, and knows nothing about the window or the other tiles.
//! See docs/widgets.md.

pub mod time_weather;
pub mod todos;

use crate::secrets::SecretStore;
use crate::settings::Settings;
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Arc;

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
}

impl WidgetSpec {
    pub fn variant(&self, id: Option<&str>) -> Option<(usize, &'static VariantSpec)> {
        match id {
            None => Some((0, &self.variants[0])),
            Some(id) => self.variants.iter().enumerate().find(|(_, variant)| variant.id == id),
        }
    }
}

const ONE_VARIANT: &[VariantSpec] = &[VariantSpec { id: "default", min_cols: 6, min_rows: 5 }];

pub const POMODORO: WidgetSpec = WidgetSpec {
    id: "pomodoro",
    name: "Pomodoro",
    available: false,
    variants: ONE_VARIANT,
    secret_fields: &[],
};

pub const CALENDAR: WidgetSpec = WidgetSpec {
    id: "calendar",
    name: "Calendar",
    available: false,
    variants: ONE_VARIANT,
    secret_fields: &["icsUrl"],
};

/// Every built-in widget, in the order they are listed to the user.
pub const SPECS: [&WidgetSpec; 4] = [&time_weather::SPEC, &todos::SPEC, &POMODORO, &CALENDAR];

pub fn spec(id: &str) -> Option<&'static WidgetSpec> {
    SPECS.iter().copied().find(|spec| spec.id == id)
}

/// Instances of every ported widget. The host keeps them for the life of
/// the process, so state (a fetched forecast, a running timer) survives
/// layout switches.
pub fn create_all() -> Vec<Box<dyn Widget>> {
    vec![Box::new(time_weather::TimeWeather::new()), Box::new(todos::Todos::new())]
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
    pub wake: &'a Wake,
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
