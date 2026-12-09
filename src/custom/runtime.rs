//! Custom widgets on the dashboard: one runtime per widget on screen, which
//! checks the folder (in a child process first, so a widget that crashes
//! Slint can't take the daemon down), compiles it, waits for the user's
//! approval and secrets, runs its data source while the dashboard is
//! visible, and fills its tiles. Runs on the UI thread from the host's
//! pump; background work reports back through `Wake`.

use super::manifest::{self, Manifest, Run, Source};
use super::problem::Problem;
use super::slint_rt::{self, Compiled, Hooks};
use super::{mapping, runner, script, Installed, RunContext, Signature};
use crate::secrets::SecretStore;
use crate::widgets::Wake;
use crate::{CustomLine, CustomSecretAsk, CustomTileState};
use serde_json::{Map, Value as Json};
use slint::{ModelRc, VecModel};
use slint_interpreter::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Data younger than this isn't fetched again just because the dashboard
/// was shown.
const FRESH_ON_SHOW: Duration = Duration::from_secs(30);
const MAX_BACKOFF: Duration = Duration::from_secs(60 * 60);
const MAX_ACTION_ARG: usize = 2000;

/// Things only the host can do.
#[derive(Debug, PartialEq)]
pub enum Effect {
    OpenUrl(String),
    OpenFolder(PathBuf),
    Approve { id: String, fingerprint: String },
}

/// What the host lends every pump.
pub struct Context<'a> {
    pub widgets_dir: PathBuf,
    pub approved: &'a BTreeMap<String, String>,
    pub secrets: &'a dyn SecretStore,
    /// settings.json's `widgets` object; a widget's slice is `custom:<id>`.
    pub options: &'a Map<String, Json>,
    pub data_dir: &'a Path,
    pub persist: bool,
    /// For times a `map` formats.
    pub hour24: bool,
}

/// A custom tile of the layout on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct TileUse {
    pub id: String,
    pub variant: Option<String>,
    pub cols: u32,
    pub rows: u32,
}

enum Act {
    Tile(usize, i32),
    Secret(usize, String, String),
}

pub(super) enum Request {
    Refresh,
    OpenUrl(String),
    Run(String, String),
}

/// Reached from Slint callbacks and factories, so kept apart from the
/// runtime the pump mutates. Also drives `dwell widget preview`.
pub(super) struct Shared {
    compiled: RefCell<Option<Rc<Compiled>>>,
    values: RefCell<Rc<Vec<(String, Value)>>>,
    instances: RefCell<Vec<slint_rt::Weak>>,
    requests: RefCell<Vec<Request>>,
    /// Properties the instances refused (should not happen once mapped).
    refused: RefCell<Vec<String>>,
    wake: Wake,
}

impl Shared {
    pub(super) fn new(wake: Wake) -> Rc<Shared> {
        Rc::new(Shared {
            compiled: RefCell::new(None),
            values: RefCell::new(Rc::new(Vec::new())),
            instances: RefCell::new(Vec::new()),
            requests: RefCell::new(Vec::new()),
            refused: RefCell::new(Vec::new()),
            wake,
        })
    }

    /// Builds one tile's component; `variant` is the tile's variant id.
    pub(super) fn factory(self: &Rc<Self>, variant: String) -> slint::ComponentFactory {
        let source = self.clone();
        let target = self.clone();
        slint_rt::factory(move || source.compiled.try_borrow().ok().and_then(|compiled| compiled.clone()), hooks(self), move |instance| target.attach(instance, &variant))
    }

    pub(super) fn set_compiled(&self, compiled: Option<Rc<Compiled>>) {
        *self.compiled.borrow_mut() = compiled;
        self.refused.borrow_mut().clear();
    }

    /// New data for every tile, now and for tiles built later.
    pub(super) fn set_values(&self, values: Vec<(String, Value)>) {
        for instance in self.live() {
            let refused = slint_rt::apply(&instance, &values);
            self.refused.borrow_mut().extend(refused);
        }
        *self.values.borrow_mut() = Rc::new(values);
    }

    pub(super) fn subtitle(&self) -> Option<String> {
        let compiled = self.compiled.borrow().clone()?;
        if !compiled.has_prop("subtitle") {
            return None;
        }
        self.live().first().and_then(|instance| slint_rt::read_string(instance, "subtitle"))
    }

    pub(super) fn take_requests(&self) -> Vec<Request> {
        self.requests.borrow_mut().drain(..).collect()
    }

    pub(super) fn refused(&self) -> Vec<String> {
        self.refused.borrow().clone()
    }

    pub(super) fn live_is_empty(&self) -> bool {
        self.live().is_empty()
    }

    fn attach(&self, instance: &slint_interpreter::ComponentInstance, variant: &str) {
        if let Ok(compiled) = self.compiled.try_borrow() {
            if compiled.as_ref().is_some_and(|compiled| compiled.props.iter().any(|prop| prop.name == "variant")) {
                let _ = instance.set_property("variant", Value::String(variant.into()));
            }
        }
        let values = self.values.borrow().clone();
        let refused = slint_rt::apply(instance, &values);
        if let Ok(mut list) = self.refused.try_borrow_mut() {
            list.extend(refused);
        }
        if let Ok(mut instances) = self.instances.try_borrow_mut() {
            instances.retain(|weak| weak.upgrade().is_some());
            instances.push(slint_rt::downgrade(instance));
        }
    }

    fn live(&self) -> Vec<slint_interpreter::ComponentInstance> {
        self.instances.borrow().iter().filter_map(|weak| weak.upgrade()).collect()
    }
}

type Pending<T> = Arc<Mutex<Option<T>>>;

enum Preflight {
    NotStarted,
    Running(Pending<Result<(), String>>),
    Passed,
    Failed(String),
}

/// A finished data run: JSON, or (message, detail for the tile).
type RunResult = Result<Json, (String, String)>;

struct WidgetRt {
    installed: Installed,
    signature: Signature,
    fingerprint: Result<String, String>,
    preflight: Preflight,
    compile_errors: Vec<Problem>,
    shared: Rc<Shared>,
    data_at: Option<Instant>,
    failure: Option<(String, String)>,
    failures: u32,
    next_run: Option<Instant>,
    /// The data run in progress, and whether it is a script.
    running: Option<(Pending<RunResult>, bool)>,
    /// The action in progress: name, result, refresh afterwards, whether it is a script.
    action: Option<(String, Pending<Result<(), String>>, bool, bool)>,
    note: Option<String>,
    /// Whether the crash breadcrumb was looked for (once per process).
    looked_for_crash: bool,
    /// A script of it was running when Dwell last stopped: wait for RETRY.
    paused: bool,
    /// Scripts of it are running (data, action): the breadcrumb stays while any is.
    scripts_running: u32,
}

impl WidgetRt {
    fn new(installed: Installed, wake: Wake) -> WidgetRt {
        let signature = super::signature(&installed.dir);
        let fingerprint = installed.fingerprint();
        WidgetRt {
            installed,
            signature,
            fingerprint,
            preflight: Preflight::NotStarted,
            compile_errors: Vec::new(),
            shared: Shared::new(wake),
            data_at: None,
            failure: None,
            failures: 0,
            next_run: None,
            running: None,
            action: None,
            note: None,
            looked_for_crash: false,
            paused: false,
            scripts_running: 0,
        }
    }

    fn id(&self) -> &str {
        &self.installed.folder
    }

    fn manifest(&self) -> Option<&Manifest> {
        self.installed.manifest.as_ref()
    }

    /// Forgets everything that depended on the old files.
    fn reload(&mut self) {
        let installed = Installed::read(&self.installed.dir);
        let fingerprint = installed.fingerprint();
        let changed = fingerprint != self.fingerprint || installed.manifest != self.installed.manifest;
        self.installed = installed;
        if changed {
            self.fingerprint = fingerprint;
            self.preflight = Preflight::NotStarted;
            self.compile_errors.clear();
            self.shared.set_compiled(None);
            *self.shared.values.borrow_mut() = Rc::new(Vec::new());
            self.data_at = None;
            self.failure = None;
            self.failures = 0;
            self.next_run = None;
            self.note = None;
        }
    }

    fn compiled(&self) -> Option<Rc<Compiled>> {
        self.shared.compiled.borrow().clone()
    }

    fn refresh_interval(&self) -> Option<Duration> {
        match &self.manifest()?.source {
            Source::None => None,
            Source::File { refresh, .. } | Source::Command { refresh, .. } | Source::Url { refresh, .. } | Source::Script { refresh, .. } => Some(*refresh),
        }
    }

    fn backoff(&self) -> Duration {
        let base = self.refresh_interval().unwrap_or(Duration::from_secs(60)).max(Duration::from_secs(30));
        let doubled = base.saturating_mul(1u32 << self.failures.saturating_sub(1).min(10));
        doubled.min(MAX_BACKOFF.max(base))
    }
}

pub struct CustomHost {
    wake: Wake,
    /// Check each widget in a child process before loading it (off in tests).
    preflight: bool,
    root: PathBuf,
    installed: Vec<Installed>,
    widgets: Vec<WidgetRt>,
    tiles: Vec<TileUse>,
    acts: Rc<RefCell<Vec<Act>>>,
    pushed: Vec<CustomTileState>,
    /// Approvals given in this process (all of them in `--dev`, which never
    /// writes settings), so an approval works before settings reload.
    session_approved: HashMap<String, String>,
    ticks: u32,
    scanned: bool,
    /// What is installed changed since the host last asked.
    changed: bool,
}

impl CustomHost {
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn new(wake: Wake, preflight: bool) -> CustomHost {
        CustomHost {
            wake,
            preflight,
            root: PathBuf::new(),
            installed: Vec::new(),
            widgets: Vec::new(),
            tiles: Vec::new(),
            acts: Rc::new(RefCell::new(Vec::new())),
            pushed: Vec::new(),
            session_approved: HashMap::new(),
            ticks: 0,
            scanned: false,
            changed: false,
        }
    }

    pub fn installed(&self) -> &[Installed] {
        &self.installed
    }

    /// Re-reads the widgets folder. True when what is installed changed.
    pub fn rescan(&mut self, root: &Path) -> bool {
        let installed = super::scan(root);
        let changed = !self.scanned
            || root != self.root
            || installed.len() != self.installed.len()
            || installed.iter().zip(&self.installed).any(|(a, b)| a.folder != b.folder || a.manifest != b.manifest || a.problems != b.problems);
        self.root = root.to_path_buf();
        self.scanned = true;
        if changed {
            self.changed = true;
            self.installed = installed;
            // Runtimes of removed or moved widgets go; changed ones reload.
            let root = self.root.clone();
            self.widgets.retain(|widget| widget.installed.dir.parent() == Some(root.as_path()) && widget.installed.dir.join(super::manifest::MANIFEST_FILE).is_file());
            for widget in &mut self.widgets {
                widget.reload();
            }
        }
        changed
    }

    /// The custom tiles about to be drawn, in order. Returns what builds each
    /// tile's component; tile `i` is `CustomView.tiles[i]`.
    pub fn set_tiles(&mut self, tiles: Vec<TileUse>) -> Vec<slint::ComponentFactory> {
        let mut factories = Vec::with_capacity(tiles.len());
        for tile in &tiles {
            let index = match self.widgets.iter().position(|widget| widget.id() == tile.id) {
                Some(index) => Some(index),
                None => match self.installed.iter().find(|installed| installed.folder == tile.id) {
                    Some(installed) => {
                        self.widgets.push(WidgetRt::new(installed.clone(), self.wake.clone()));
                        Some(self.widgets.len() - 1)
                    }
                    None => None,
                },
            };
            let Some(index) = index else {
                factories.push(slint::ComponentFactory::default());
                continue;
            };
            let widget = &self.widgets[index];
            let variant = widget
                .manifest()
                .and_then(|manifest| manifest.variant(tile.variant.as_deref()).map(|(_, variant)| variant.id.clone()))
                .unwrap_or_default();
            factories.push(widget.shared.factory(variant));
        }
        self.tiles = tiles;
        self.pushed.clear();
        factories
    }

    pub fn has_tiles(&self) -> bool {
        !self.tiles.is_empty()
    }

    /// Wires the tile callbacks of a dashboard or preview window.
    pub fn attach(&self, view: &crate::CustomView, wake: &Wake) {
        let acts = self.acts.clone();
        let wake_act = wake.clone();
        view.on_act(move |tile, action| {
            acts.borrow_mut().push(Act::Tile(tile.max(0) as usize, action));
            wake_act.wake();
        });
        let acts = self.acts.clone();
        let wake = wake.clone();
        view.on_save_secret(move |tile, name, value| {
            acts.borrow_mut().push(Act::Secret(tile.max(0) as usize, name.to_string(), value.to_string()));
            wake.wake();
        });
    }

    /// Advances every widget on screen and pushes the tiles' states. Runs
    /// once a second while the dashboard is visible and after a wake.
    /// `full`: the dashboard was just shown or its tiles rebuilt.
    pub fn pump(&mut self, view: &crate::CustomView, context: &Context, force: bool, full: bool) -> Vec<Effect> {
        self.ticks = self.ticks.wrapping_add(1);
        if full || self.ticks % 5 == 0 || context.widgets_dir != self.root {
            self.rescan(&context.widgets_dir);
        }
        let mut effects = Vec::new();
        let acts: Vec<Act> = self.acts.borrow_mut().drain(..).collect();
        for act in acts {
            self.act(act, context, &mut effects);
        }
        let on_screen: Vec<String> = self.tiles.iter().map(|tile| tile.id.clone()).collect();
        let preflight = self.preflight;
        let check_files = full || self.ticks % 2 == 0;
        for index in 0..self.widgets.len() {
            if !on_screen.iter().any(|id| id == self.widgets[index].id()) {
                continue;
            }
            let approved = self.is_approved(index, context);
            advance(&mut self.widgets[index], context, approved, preflight, force, full, check_files, &mut effects);
        }
        let states: Vec<CustomTileState> = (0..self.tiles.len())
            .map(|index| {
                let mut state = self.state(index, context);
                // The header's gear leads to the widget's secrets on the
                // settings screen; a widget that declares none gets no gear.
                let with_secrets = self.widget_of_tile(index).and_then(|at| self.widgets[at].manifest()).filter(|manifest| !manifest.secrets.is_empty());
                if let Some(manifest) = with_secrets {
                    state.settings_id = super::layout_id(&manifest.id).into();
                }
                state
            })
            .collect();
        if states != self.pushed {
            view.set_tiles(ModelRc::new(VecModel::from(states.clone())));
            self.pushed = states;
        }
        effects
    }

    fn is_approved(&self, index: usize, context: &Context) -> bool {
        let widget = &self.widgets[index];
        let Ok(fingerprint) = &widget.fingerprint else {
            return false;
        };
        context.approved.get(widget.id()) == Some(fingerprint) || self.session_approved.get(widget.id()) == Some(fingerprint)
    }

    fn widget_of_tile(&self, tile: usize) -> Option<usize> {
        let id = &self.tiles.get(tile)?.id;
        self.widgets.iter().position(|widget| widget.id() == id)
    }

    fn act(&mut self, act: Act, context: &Context, effects: &mut Vec<Effect>) {
        match act {
            Act::Tile(tile, 2) => {
                let dir = match self.widget_of_tile(tile) {
                    Some(index) => self.widgets[index].installed.dir.clone(),
                    None => context.widgets_dir.clone(),
                };
                effects.push(Effect::OpenFolder(dir));
            }
            Act::Tile(tile, action) => {
                let Some(index) = self.widget_of_tile(tile) else {
                    // A missing widget: look again, it may have arrived.
                    self.rescan(&context.widgets_dir);
                    return;
                };
                if action == 3 {
                    if let Ok(fingerprint) = self.widgets[index].fingerprint.clone() {
                        let id = self.widgets[index].id().to_string();
                        self.session_approved.insert(id.clone(), fingerprint.clone());
                        self.widgets[index].next_run = Some(Instant::now());
                        effects.push(Effect::Approve { id, fingerprint });
                    }
                    return;
                }
                // Retry: look at the files again and start over where it failed.
                let widget = &mut self.widgets[index];
                if widget.paused {
                    widget.paused = false;
                    widget.failure = None;
                    super::mark_running(&super::cache_dir(context.data_dir, context.persist, widget.id()), false);
                }
                widget.reload();
                if matches!(widget.preflight, Preflight::Failed(_)) {
                    widget.preflight = Preflight::NotStarted;
                    widget.compile_errors.clear();
                }
                widget.next_run = Some(Instant::now());
            }
            Act::Secret(tile, name, value) => {
                let Some(index) = self.widget_of_tile(tile) else {
                    return;
                };
                let widget = &mut self.widgets[index];
                let declared = widget.manifest().is_some_and(|manifest| manifest.secrets.iter().any(|secret| secret.name == name));
                if !declared {
                    return;
                }
                match context.secrets.set(&super::secret_id(widget.id(), &name), value.trim()) {
                    Ok(()) => {
                        widget.note = None;
                        widget.next_run = Some(Instant::now());
                    }
                    Err(error) => widget.note = Some(format!("Couldn't store {name}: {error}")),
                }
            }
        }
    }

    fn state(&self, tile: usize, context: &Context) -> CustomTileState {
        let Some(use_) = self.tiles.get(tile) else {
            return CustomTileState::default();
        };
        let Some(index) = self.widget_of_tile(tile) else {
            return problem_state(
                &use_.id,
                &format!("No widget called \"{}\"", use_.id),
                &format!(
                    "The layout names custom:{}, but {} has no folder of that name with a widget.json. Install the widget there, or remove the tile from the layout in settings.json.",
                    use_.id,
                    context.widgets_dir.display()
                ),
                ("Open folder", 2),
                ("Settings", 4),
            );
        };
        let widget = &self.widgets[index];
        let Some(manifest) = widget.manifest() else {
            let newer = widget.installed.problems.iter().any(|problem| problem.code == "manifest.api-version-newer");
            let title = if newer { format!("{} needs a newer Dwell", widget.id()) } else { format!("{} can't load", widget.id()) };
            return problem_state(widget.id(), &title, &summarize(&widget.installed.problems, &widget.installed.dir), ("Retry", 1), ("Open folder", 2));
        };
        let name = manifest.name.clone();
        if let Some((_, variant)) = manifest.variant(use_.variant.as_deref()) {
            if use_.cols < variant.min_cols || use_.rows < variant.min_rows {
                return problem_state(
                    &name,
                    "Needs a bigger tile",
                    &format!(
                        "This tile is {} x {}; {} needs at least {} x {} for its \"{}\" variant. Make the tile bigger in settings.json.",
                        use_.cols, use_.rows, name, variant.min_cols, variant.min_rows, variant.id
                    ),
                    ("Settings", 4),
                    ("", 0),
                );
            }
        }
        if let Err(why) = &widget.fingerprint {
            return problem_state(&name, &format!("{name} can't load"), why, ("Retry", 1), ("Open folder", 2));
        }
        match &widget.preflight {
            Preflight::NotStarted | Preflight::Running(_) => return loading_state(&name, &format!("Checking {name}…")),
            Preflight::Failed(why) => {
                return problem_state(
                    &name,
                    &format!("{name} has a problem"),
                    &format!("{why}\n\nRun `dwell widget check \"{}\"` for every detail.", widget.installed.dir.display()),
                    ("Retry", 1),
                    ("Open folder", 2),
                )
            }
            Preflight::Passed => {}
        }
        if !widget.compile_errors.is_empty() {
            return problem_state(&name, &format!("{name} has a problem"), &summarize(&widget.compile_errors, &widget.installed.dir), ("Retry", 1), ("Open folder", 2));
        }
        let Some(compiled) = widget.compiled() else {
            return loading_state(&name, &format!("Loading {name}…"));
        };
        if manifest.unsupported_here() {
            return unsupported_state(widget, manifest);
        }
        if widget.paused {
            return problem_state(
                &name,
                &format!("{name} is paused"),
                "Dwell stopped while this widget's script was running, the last time it ran. To be safe it wasn't started again.\n\nPress RETRY to run it. If Dwell stops again, remove the widget from the layout and report the problem with its files.",
                ("Retry", 1),
                ("Open folder", 2),
            );
        }
        if manifest.needs_approval() && !self.is_approved(index, context) {
            return approval_state(widget, manifest, context);
        }
        let missing = missing_secrets(widget.id(), manifest, context.secrets);
        if !missing.is_empty() {
            let mut state = base_state(&name, 4, 1);
            state.title = format!("{name} needs {}", if missing.len() == 1 { "a secret" } else { "secrets" }).into();
            let only_to = match &manifest.source {
                Source::Url { request, .. } => format!(" (sent only to {})", request.host),
                _ if manifest.uses_scripts() && !manifest.runs_commands() => format!(" (sent only to {})", manifest.network.join(", ")),
                _ => String::new(),
            };
            state.body = format!(
                "Saved in {} (as Dwell:widget.{}.NAME), never in the widget folder or settings.json, and used only by this widget{}.{}{}",
                crate::secrets::KEPT_IN,
                widget.id(),
                only_to,
                if context.persist { "" } else { " This --dev window keeps it in memory only." },
                widget.note.as_ref().map(|note| format!("\n{note}")).unwrap_or_default()
            )
            .into();
            state.secrets = ModelRc::new(VecModel::from(
                missing.into_iter().map(|secret| CustomSecretAsk { name: secret.name.as_str().into(), about: secret.description.as_str().into() }).collect::<Vec<_>>(),
            ));
            return state;
        }
        let has_data = !matches!(manifest.source, Source::None);
        if has_data && widget.data_at.is_none() {
            if let Some((message, detail)) = &widget.failure {
                // The message already quotes the last line of stderr.
                let detail = detail.lines().filter(|line| !message.contains(line.trim())).collect::<Vec<_>>().join("\n");
                let body = if detail.is_empty() { message.clone() } else { format!("{message}\n\n{detail}") };
                return problem_state(&name, &format!("{name} couldn't load"), &body, ("Retry", 1), ("Open folder", 2));
            }
            return loading_state(&name, &format!("Loading {name}…"));
        }
        let _ = compiled;
        let mut state = base_state(&name, 0, 0);
        state.subtitle = widget.shared.subtitle().unwrap_or_default().into();
        if let (Some((message, _)), Some(at)) = (&widget.failure, widget.data_at) {
            state.dot = 1;
            state.status = format!("Showing data from {} · couldn't refresh: {}", ago(at.elapsed()), message).into();
            state.status_action = 1;
        } else if let Some(note) = &widget.note {
            state.dot = 1;
            state.status = note.as_str().into();
        } else if let Some(refused) = widget.shared.refused().first() {
            state.caveat = refused.as_str().into();
        }
        state
    }
}

fn hooks(shared: &Rc<Shared>) -> Hooks {
    let request = |shared: &Rc<Shared>| {
        let shared = Rc::downgrade(shared);
        move |request: Request| {
            if let Some(shared) = shared.upgrade() {
                shared.requests.borrow_mut().push(request);
                shared.wake.wake();
            }
        }
    };
    let refresh = request(shared);
    let open = request(shared);
    let run = request(shared);
    Hooks {
        refresh: Rc::new(move || refresh(Request::Refresh)),
        open_url: Rc::new(move |url| open(Request::OpenUrl(url))),
        run: Rc::new(move |name, arg| run(Request::Run(name, arg))),
    }
}

#[allow(clippy::too_many_arguments)]
fn advance(widget: &mut WidgetRt, context: &Context, approved: bool, preflight: bool, force: bool, full: bool, check_files: bool, effects: &mut Vec<Effect>) {
    if check_files {
        let signature = super::signature(&widget.installed.dir);
        if signature != widget.signature {
            widget.signature = signature;
            widget.reload();
        }
    }
    if widget.manifest().is_none() || widget.fingerprint.is_err() {
        return;
    }
    let cache = super::cache_dir(context.data_dir, context.persist, widget.id());
    if !widget.looked_for_crash {
        widget.looked_for_crash = true;
        widget.paused = widget.manifest().is_some_and(Manifest::uses_scripts) && super::was_running(&cache);
    }
    // A child process compiles and renders the widget first: if that
    // crashes, only the child goes.
    if let Preflight::NotStarted = widget.preflight {
        widget.preflight = if preflight { Preflight::Running(spawn_preflight(&widget.installed.dir, widget.shared.wake.clone())) } else { Preflight::Passed };
    }
    if let Preflight::Running(pending) = &widget.preflight {
        let finished = pending.lock().ok().and_then(|mut slot| slot.take());
        match finished {
            Some(Ok(())) => widget.preflight = Preflight::Passed,
            Some(Err(why)) => widget.preflight = Preflight::Failed(why),
            None => return,
        }
    }
    if !matches!(widget.preflight, Preflight::Passed) {
        return;
    }
    if widget.compiled().is_none() && widget.compile_errors.is_empty() {
        let Some(manifest) = widget.manifest().cloned() else {
            return;
        };
        let _crumb = crate::recovery::crumb::enter(crate::recovery::crumb::Kind::Custom, widget.id(), crate::recovery::crumb::Phase::Compile);
        let (compiled, problems) = slint_rt::compile(&widget.installed.dir, &manifest);
        match compiled {
            Some(compiled) => widget.shared.set_compiled(Some(compiled)),
            None => widget.compile_errors = problems.into_iter().filter(Problem::is_error).collect(),
        }
    }
    let Some(compiled) = widget.compiled() else {
        return;
    };
    let Some(manifest) = widget.manifest().cloned() else {
        return;
    };
    if manifest.needs_approval() && !approved {
        return;
    }
    if !missing_secrets(widget.id(), &manifest, context.secrets).is_empty() {
        return;
    }
    if widget.paused || manifest.unsupported_here() {
        return;
    }
    let now = Instant::now();
    for request in widget.shared.take_requests() {
        match request {
            Request::Refresh => widget.next_run = Some(now),
            Request::OpenUrl(url) if super::safe_url(&url) => effects.push(Effect::OpenUrl(url)),
            Request::OpenUrl(_) => widget.note = Some("The widget asked to open a link that isn't http(s); refused.".into()),
            Request::Run(name, arg) => start_action(widget, &manifest, context, &name, arg),
        }
    }
    // An action finished: say so if it failed, then refresh if it asked to.
    let finished = widget.action.as_ref().and_then(|(_, pending, _, _)| pending.lock().ok().and_then(|mut slot| slot.take()));
    if let Some(result) = finished {
        let (name, _, refresh, scripted) = widget.action.take().unwrap_or_default();
        if scripted {
            script_finished(widget, &cache);
        }
        match result {
            Ok(()) => {
                widget.note = None;
                if refresh {
                    widget.next_run = Some(now);
                }
            }
            Err(why) => widget.note = Some(format!("Action \"{name}\" failed: {why}")),
        }
    }
    let finished = widget.running.as_ref().and_then(|(pending, _)| pending.lock().ok().and_then(|mut slot| slot.take()));
    if let Some(result) = finished {
        if widget.running.take().is_some_and(|(_, scripted)| scripted) {
            script_finished(widget, &cache);
        }
        let outcome = result.and_then(|json| {
            let json = super::reshape(&manifest, json, context.hour24).map_err(|errors| {
                let first = &errors[0];
                (format!("the data doesn't fit the map: {}: {}", first.key, first.message), first.fix.clone())
            })?;
            let mapped = mapping::map(&json, &compiled.props, &widget.installed.dir);
            let first = mapped.errors().next().map(|first| (format!("the data doesn't fit the widget: {}: {}", first.path, first.message), first.fix.clone()));
            match first {
                Some(failure) => Err(failure),
                None => Ok(mapped.values),
            }
        });
        match outcome {
            Ok(values) => {
                // Left set on a crash; the paints right after are watched too.
                let _crumb = crate::recovery::crumb::enter(crate::recovery::crumb::Kind::Custom, widget.id(), crate::recovery::crumb::Phase::Data);
                crate::recovery::crumb::custom_changed(widget.id());
                widget.shared.set_values(values);
                widget.data_at = Some(now);
                widget.failure = None;
                widget.failures = 0;
                widget.next_run = widget.refresh_interval().map(|every| now + every);
            }
            Err(failure) => {
                widget.failures += 1;
                widget.failure = Some(failure);
                widget.next_run = Some(now + widget.backoff());
            }
        }
    }
    let Some(refresh) = widget.refresh_interval() else {
        return;
    };
    if full && widget.data_at.is_none_or(|at| at.elapsed() >= FRESH_ON_SHOW) && widget.failures == 0 {
        widget.next_run = Some(now);
    }
    if force {
        widget.next_run = Some(now);
    }
    let due = widget.next_run.is_none_or(|at| now >= at);
    if due && widget.running.is_none() {
        widget.next_run = Some(now + refresh);
        start_run(widget, &manifest, context);
    }
}

fn missing_secrets<'m>(id: &str, manifest: &'m Manifest, store: &dyn SecretStore) -> Vec<&'m super::manifest::SecretDecl> {
    manifest
        .secrets
        .iter()
        .filter(|secret| secret.required && !matches!(store.get(&super::secret_id(id, &secret.name)), Ok(Some(value)) if !value.is_empty()))
        .collect()
}

fn run_context(widget: &WidgetRt, manifest: &Manifest, context: &Context, action: Option<(String, String)>) -> RunContext {
    let secrets = manifest
        .secrets
        .iter()
        .filter_map(|secret| match context.secrets.get(&super::secret_id(widget.id(), &secret.name)) {
            Ok(Some(value)) => Some((secret.name.clone(), value)),
            _ => None,
        })
        .collect();
    let options = context.options.get(&super::layout_id(widget.id())).cloned().unwrap_or(Json::Object(Map::new()));
    RunContext { secrets, options: options.to_string(), cache_dir: super::cache_dir(context.data_dir, context.persist, widget.id()), action }
}

fn start_run(widget: &mut WidgetRt, manifest: &Manifest, context: &Context) {
    let pending: Pending<RunResult> = Arc::new(Mutex::new(None));
    let slot = pending.clone();
    let wake = widget.shared.wake.clone();
    match &manifest.source {
        Source::None => return,
        Source::File { .. } => {
            let Some(path) = manifest.source_file(&widget.installed.dir) else {
                return;
            };
            std::thread::spawn(move || {
                let result = match std::fs::read(&path) {
                    Ok(bytes) => super::parse_output(&bytes),
                    Err(error) => Err((format!("couldn't read {}: {error}", path.display()), String::new())),
                };
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(result);
                }
                wake.wake();
            });
        }
        Source::Url { request, .. } => {
            let secrets = run_context(widget, manifest, context, None).secrets;
            let options = context.options.get(&super::layout_id(widget.id())).and_then(Json::as_object).cloned().unwrap_or_default();
            let prepared = super::http::prepare(request, &manifest.network, &super::http::Values { widget: widget.id(), options: &options, secrets: &secrets });
            std::thread::spawn(move || {
                let result = prepared.and_then(|prepared| super::http::fetch(&prepared).and_then(|fetched| super::http::parse_response(&fetched, &prepared)));
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(result);
                }
                wake.wake();
            });
        }
        Source::Script { run, .. } => {
            let job = super::script_job(&widget.installed.dir, manifest, run, run_context(widget, manifest, context, None), context.hour24);
            script_started(widget, context);
            let id = widget.id().to_string();
            std::thread::spawn(move || {
                let _crumb = crate::recovery::crumb::enter_on_worker(crate::recovery::crumb::Kind::Custom, &id, crate::recovery::crumb::Phase::Script);
                #[cfg(feature = "test-hooks")]
                crate::recovery::testhooks::maybe_crash_in_script(&id);
                let outcome = script::run(job);
                let result = outcome.result.map_err(|failure| (failure.short(), failure.fix));
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(result);
                }
                wake.wake();
            });
            widget.running = Some((pending, true));
            return;
        }
        Source::Command { runs, .. } => {
            let Some(run) = manifest::for_this_os(runs) else {
                return;
            };
            let job = super::prepare_job(&widget.installed.dir, manifest, run, run_context(widget, manifest, context, None));
            std::thread::spawn(move || {
                let result = match job {
                    Ok(job) => {
                        let outcome = runner::run(&job);
                        match outcome.result {
                            Ok(stdout) => super::parse_output(&stdout),
                            Err(failure) => Err((failure.describe(&outcome.stderr_tail), tail(&outcome.stderr_tail, 6))),
                        }
                    }
                    Err(why) => Err((why, String::new())),
                };
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(result);
                }
                wake.wake();
            });
        }
    }
    widget.running = Some((pending, false));
}

fn script_started(widget: &mut WidgetRt, context: &Context) {
    widget.scripts_running += 1;
    super::mark_running(&super::cache_dir(context.data_dir, context.persist, widget.id()), true);
}

fn script_finished(widget: &mut WidgetRt, cache: &Path) {
    widget.scripts_running = widget.scripts_running.saturating_sub(1);
    if widget.scripts_running == 0 {
        super::mark_running(cache, false);
    }
}

fn start_action(widget: &mut WidgetRt, manifest: &Manifest, context: &Context, name: &str, arg: String) {
    let Some(action) = manifest.actions.iter().find(|action| action.name == name) else {
        widget.note = Some(format!("The widget asked for action \"{name}\", which widget.json doesn't declare."));
        return;
    };
    if widget.action.is_some() {
        return;
    }
    if arg.chars().count() > MAX_ACTION_ARG {
        widget.note = Some(format!("Action \"{name}\" got an argument longer than {MAX_ACTION_ARG} characters; not run."));
        return;
    }
    let pending: Pending<Result<(), String>> = Arc::new(Mutex::new(None));
    let slot = pending.clone();
    let wake = widget.shared.wake.clone();
    let run_context = run_context(widget, manifest, context, Some((name.to_string(), arg)));
    let scripted = match &action.run {
        Run::Script(spec) => {
            let job = super::script_job(&widget.installed.dir, manifest, spec, run_context, context.hour24);
            script_started(widget, context);
            let id = widget.id().to_string();
            std::thread::spawn(move || {
                let _crumb = crate::recovery::crumb::enter_on_worker(crate::recovery::crumb::Kind::Custom, &id, crate::recovery::crumb::Phase::Script);
                let outcome = script::run(job);
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(outcome.result.map(|_| ()).map_err(|failure| failure.short()));
                }
                wake.wake();
            });
            true
        }
        Run::Command(runs) => {
            let Some(run) = manifest::for_this_os(runs) else {
                widget.note = Some(format!("Action \"{name}\" runs a command for {} only; it doesn't support this system.", manifest::systems(runs)));
                return;
            };
            let job = super::prepare_job(&widget.installed.dir, manifest, run, run_context);
            std::thread::spawn(move || {
                let result = match job {
                    Ok(job) => {
                        let outcome = runner::run(&job);
                        outcome.result.map(|_| ()).map_err(|failure| failure.describe(&outcome.stderr_tail))
                    }
                    Err(why) => Err(why),
                };
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(result);
                }
                wake.wake();
            });
            false
        }
    };
    widget.action = Some((name.to_string(), pending, action.refresh, scripted));
}

/// Runs `dwell widget check --preflight` on the folder in a child process.
fn spawn_preflight(dir: &Path, wake: Wake) -> Pending<Result<(), String>> {
    let pending: Pending<Result<(), String>> = Arc::new(Mutex::new(None));
    let slot = pending.clone();
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let result = preflight(&dir);
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(result);
        }
        wake.wake();
    });
    pending
}

fn preflight(dir: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("couldn't find Dwell's own program to check the widget: {error}"))?;
    let job = runner::Job {
        program: exe,
        args: vec!["widget".into(), "check".into(), dir.display().to_string(), "--preflight".into(), "--json".into()],
        cwd: dir.to_path_buf(),
        env: runner::base_env(),
        timeout: Duration::from_secs(60),
    };
    let outcome = runner::run(&job);
    let stdout = match &outcome.result {
        Ok(stdout) => stdout.clone(),
        // check exits 1 when it found problems; its report is still on stdout.
        Err(runner::Failure::Exit(1)) => Vec::new(),
        Err(failure) => return Err(format!("Dwell's checker stopped while loading this widget ({}). It may crash Slint, so it isn't loaded.", failure.describe(&outcome.stderr_tail))),
    };
    let report: Json = match serde_json::from_slice(&stdout) {
        Ok(report) => report,
        Err(_) if outcome.result.is_err() => {
            return Err(format!("Dwell's checker found problems: {}", runner::clip(outcome.stderr_tail.trim(), 300)));
        }
        Err(_) => return Ok(()),
    };
    if report.get("ok").and_then(Json::as_bool) == Some(true) {
        return Ok(());
    }
    let errors: Vec<String> = report
        .get("problems")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter(|problem| problem.get("severity").and_then(Json::as_str) == Some("error"))
        .take(3)
        .map(|problem| {
            let file = problem.get("file").and_then(Json::as_str).unwrap_or("");
            let line = problem.get("line").and_then(Json::as_u64).map(|line| format!(":{line}")).unwrap_or_default();
            let message = problem.get("message").and_then(Json::as_str).unwrap_or("");
            format!("{file}{line}: {message}")
        })
        .collect();
    Err(if errors.is_empty() { "Dwell's checker found problems.".to_string() } else { errors.join("\n") })
}

fn summarize(problems: &[Problem], dir: &Path) -> String {
    let mut lines: Vec<String> = problems
        .iter()
        .filter(|problem| problem.is_error())
        .take(3)
        .map(|problem| {
            let place = match problem.line {
                Some(line) => format!("{}:{line}: ", problem.file),
                None if !problem.file.is_empty() => format!("{}: ", problem.file),
                None => String::new(),
            };
            format!("{place}{}", problem.message)
        })
        .collect();
    lines.push(format!("Run `dwell widget check \"{}\"` for every detail and the fixes.", dir.display()));
    lines.join("\n")
}

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].iter().map(|line| runner::clip(line, 160)).collect::<Vec<_>>().join("\n")
}

fn base_state(name: &str, state: i32, dot: i32) -> CustomTileState {
    CustomTileState { name: name.into(), state, dot, ..Default::default() }
}

fn loading_state(name: &str, note: &str) -> CustomTileState {
    let mut state = base_state(name, 1, 2);
    state.body = note.into();
    state
}

fn problem_state(name: &str, title: &str, body: &str, first: (&str, i32), second: (&str, i32)) -> CustomTileState {
    let mut state = base_state(name, 2, 2);
    state.title = title.into();
    state.body = body.into();
    state.action = first.0.into();
    state.action_id = first.1;
    state.second = second.0.into();
    state.second_id = second.1;
    state
}

fn approval_state(widget: &WidgetRt, manifest: &Manifest, context: &Context) -> CustomTileState {
    let name = &manifest.name;
    let mut state = base_state(name, 3, 1);
    let changed = context.approved.contains_key(widget.id());
    let runs = manifest.runs_commands();
    state.title = if changed {
        format!("{name} changed since you allowed it")
    } else if runs {
        format!("Allow {name} to run?")
    } else {
        format!("Allow {name} to use your secret?")
    }
    .into();
    state.body = if runs {
        "These commands run with your Windows account's permissions: they can read and change your files and use the network. Dwell can't sandbox them. Allow only widgets you trust; any edit to the folder asks again."
    } else if manifest.uses_scripts() {
        "Its script runs inside Dwell's sandbox: it can't read your files or start programs, and it can reach only the hosts shown, over https. It may send the secret to those hosts. Allow only if you trust this widget with that secret; any edit to the folder asks again."
    } else {
        "Nothing runs on your PC: Dwell itself fetches the data, and sends the secret only to the host shown, over https. Allow only if you trust this widget with that secret; any edit to the folder asks again."
    }
    .into();
    let mut lines = Vec::new();
    let dir = &widget.installed.dir;
    if let Source::Url { request, refresh } = &manifest.source {
        lines.push(CustomLine {
            label: "FETCHES".into(),
            value: format!("{} {} when the dashboard opens and every {} while it is open", request.method.as_str(), request.display_url(), every(*refresh)).into(),
        });
        for used in request.secret_uses() {
            lines.push(CustomLine { label: "SENDS".into(), value: format!("{} in {}, only to {}", used.name, used.place, request.host).into() });
        }
    }
    if let Source::Script { run, refresh } = &manifest.source {
        lines.push(CustomLine {
            label: "RUNS".into(),
            value: format!("{} in Dwell's sandbox when the dashboard opens and every {} while it is open; stopped after {} s", run.file, every(*refresh), run.timeout.as_secs()).into(),
        });
    }
    if let Source::Command { runs, refresh } = &manifest.source {
        if let Some(run) = manifest::for_this_os(runs) {
            let program = runner::resolve_program(&run.command, dir);
            state.command = match &program {
                Ok(program) => runner::command_line(program, &run.args),
                Err(why) => format!("{} ({why})", run.command),
            }
            .into();
            lines.push(CustomLine { label: "WHEN".into(), value: format!("When the dashboard opens and every {} while it is open; stopped after {} s", every(*refresh), run.timeout.as_secs()).into() });
        }
    }
    for action in &manifest.actions {
        let runs = match &action.run {
            Run::Script(spec) => format!("{} in Dwell's sandbox", spec.function.as_ref().map_or(spec.file.clone(), |function| format!("{function}() of {}", spec.file))),
            Run::Command(runs) => match manifest::for_this_os(runs) {
                Some(run) => runner::resolve_program(&run.command, dir).map(|program| runner::command_line(&program, &run.args)).unwrap_or_else(|why| format!("{} ({why})", run.command)),
                None => format!("nothing here (a command for {} only)", manifest::systems(runs)),
            },
        };
        lines.push(CustomLine { label: format!("ACTION \"{}\" RUNS", action.name.to_uppercase()).into(), value: format!("{runs} (when you use it in the tile)").into() });
    }
    if !manifest.secrets.is_empty() {
        let names: Vec<&str> = manifest.secrets.iter().map(|secret| secret.name.as_str()).collect();
        if manifest.uses_scripts() && !runs {
            for name in &names {
                lines.push(CustomLine { label: "SENDS".into(), value: format!("{name}, in requests its script makes, only to {}", manifest.network.join(", ")).into() });
            }
        }
        lines.push(CustomLine { label: "SECRETS".into(), value: format!("{} (you enter them next; kept in {})", names.join(", "), crate::secrets::KEPT_IN.trim_start_matches("Windows ")).into() });
    }
    let network = match (&manifest.source, runs) {
        (Source::Url { request, .. }, false) => format!("{} only (enforced: Dwell refuses any other host, and plain http)", request.allowed_hosts(&manifest.network).join(", ")),
        (_, false) if manifest.uses_scripts() => format!("{} only (enforced: Dwell refuses any other host, and plain http)", manifest.network.join(", ")),
        _ if manifest.network.is_empty() => "None declared (declarations are not enforced)".to_string(),
        _ => format!("{} (declared by the widget, not enforced)", manifest.network.join(", ")),
    };
    lines.push(CustomLine { label: "NETWORK".into(), value: network.into() });
    lines.push(CustomLine { label: "FOLDER".into(), value: dir.display().to_string().into() });
    state.lines = ModelRc::new(VecModel::from(lines));
    state.action = "Allow".into();
    state.action_id = 3;
    state.second = "Open folder".into();
    state.second_id = 2;
    state
}

/// The widget's data comes from a command written for other systems: say
/// so plainly instead of failing.
fn unsupported_state(widget: &WidgetRt, manifest: &Manifest) -> CustomTileState {
    let (program, systems) = match &manifest.source {
        Source::Command { runs, .. } => (runs.first().map(|run| run.command.clone()).unwrap_or_default(), manifest::systems(runs)),
        _ => (String::new(), String::new()),
    };
    let here = manifest::Os::current().map_or("this system", manifest::Os::label);
    problem_state(
        &manifest.name,
        &format!("{} doesn't support {here}", manifest.name),
        &format!(
            "It gets its data by running a program written for {systems} ({program}), and has no version for {here}. Widgets whose logic is a script (\"script\": \"data.rhai\") run everywhere Dwell does: ask its author for one.\n\nFolder: {}",
            widget.installed.dir.display()
        ),
        ("Open folder", 2),
        ("", 0),
    )
}

fn every(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        s if s % 3600 == 0 && s >= 3600 => format!("{} h", s / 3600),
        s if s % 60 == 0 && s >= 60 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

pub fn ago(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => "just now".into(),
        m if m < 60 => format!("{m} min ago"),
        m if m < 48 * 60 => format!("{} h ago", m / 60),
        m => format!("{} days ago", m / (24 * 60)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wording_for_times() {
        assert_eq!(ago(Duration::from_secs(20)), "just now");
        assert_eq!(ago(Duration::from_secs(12 * 60)), "12 min ago");
        assert_eq!(ago(Duration::from_secs(3 * 3600)), "3 h ago");
        assert_eq!(every(Duration::from_secs(300)), "5 min");
        assert_eq!(every(Duration::from_secs(45)), "45 s");
        assert_eq!(every(Duration::from_secs(7200)), "2 h");
    }

    #[test]
    fn stderr_tails_keep_the_last_lines() {
        assert_eq!(tail("a\n\nb\nc\n", 2), "b\nc");
    }

    /// The UI's Dwell.run("hide", id) on the Hacker News example: the
    /// script action runs its function, which updates the store, and the
    /// crash breadcrumb is there only while it runs.
    #[test]
    fn a_script_action_runs_its_function_and_updates_the_store() {
        let data = std::env::temp_dir().join(format!("dwell-rt-action-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("widgets").join("hn-front-page");
        let installed = Installed::read(&example);
        let manifest = installed.manifest.clone().unwrap();
        let mut widget = WidgetRt::new(installed, Wake::new(|| {}));
        let approved = BTreeMap::new();
        let store = crate::secrets::MemoryStore::default();
        let options = Map::new();
        let context = Context { widgets_dir: data.clone(), approved: &approved, secrets: &store, options: &options, data_dir: &data, persist: true, hour24: true };
        start_action(&mut widget, &manifest, &context, "hide", "4242".into());
        let cache = super::super::cache_dir(&data, true, "hn-front-page");
        assert!(super::super::was_running(&cache));
        let (_, pending, refresh, scripted) = widget.action.take().unwrap();
        assert!(refresh && scripted);
        let started = Instant::now();
        let result = loop {
            if let Some(result) = pending.lock().unwrap().take() {
                break result;
            }
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(result, Ok(()));
        script_finished(&mut widget, &cache);
        assert!(!super::super::was_running(&cache));
        let stored: Json = serde_json::from_slice(&std::fs::read(cache.join("store.json")).unwrap()).unwrap();
        assert_eq!(stored["hidden"], serde_json::json!(["4242"]));
        // A bad argument is the action's error, for the tile's footer.
        start_action(&mut widget, &manifest, &context, "hide", "x".repeat(30));
        let (_, pending, _, _) = widget.action.take().unwrap();
        let result = loop {
            if let Some(result) = pending.lock().unwrap().take() {
                break result;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(result.unwrap_err().contains("not a story id"));
        let _ = std::fs::remove_dir_all(data);
    }
}
