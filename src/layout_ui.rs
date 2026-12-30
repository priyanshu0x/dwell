//! The layout picker and the grid editor on the dashboard (ui/layouts.slint):
//! previews a layout without choosing it, and saves every edit of a layout
//! to settings.json as it happens, the way the Kotlin editor did. The rules
//! are in `editor`.

use crate::editor::{self, Change, Draft, MARGIN};
use crate::layout::{self, Layout, Origin, Tile, GUTTER, PITCH};
use crate::settings::{store, Config};
use crate::{host, tray, App, EditTile, LayoutBlock, LayoutCard, LayoutView, PaletteItem};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// Longest layout name the picker takes: what fits on a card and in the tray.
const NAME_LIMIT: usize = 40;

/// A widget the editor can add: (tile `widget`, variant, columns, rows).
type PaletteEntry = (String, Option<String>, u32, u32);

#[derive(Default)]
pub struct State {
    /// The layout being edited; it is the one on screen.
    draft: RefCell<Option<Draft>>,
    /// The picker's "look at this one": shown but not chosen.
    preview: RefCell<Option<String>>,
    /// The layout last deleted in the picker and whether it was the chosen
    /// one, for Undo. Gone when the dashboard hides.
    deleted: RefCell<Option<(Layout, bool)>>,
    palette: RefCell<Vec<PaletteEntry>>,
    /// The layout last drawn, "" after the dashboard hid.
    drawn: RefCell<String>,
}

impl State {
    pub fn editing(&self) -> bool {
        self.draft.borrow().is_some()
    }

    /// The layout the picker is showing instead of the chosen one.
    pub fn preview(&self) -> Option<String> {
        self.preview.borrow().clone()
    }
}

pub fn wire(app: &Rc<App>, ui: &crate::Dashboard) {
    let view = ui.global::<LayoutView>();
    let weak = || Rc::downgrade(app);
    macro_rules! on {
        ($setter:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {
            view.$setter({
                let app = weak();
                move |$($arg),*| {
                    if let Some($app) = app.upgrade() {
                        $body
                    }
                }
            });
        };
    }
    on!(on_open_picker, |app| open_picker(&app));
    on!(on_preview, |app, id| preview(&app, &id));
    on!(on_keep, |app, id| keep(&app, &id));
    on!(on_cancel, |app| cancel(&app));
    on!(on_edit, |app, id| edit(&app, &id));
    on!(on_duplicate, |app, id| duplicate(&app, &id));
    on!(on_new_layout, |app| new_layout(&app));
    on!(on_delete, |app, id| delete(&app, &id));
    on!(on_rename, |app, id, name| rename(&app, &id, &name));
    on!(on_undo_delete, |app| undo_delete(&app));
    on!(on_jump, |app, n| jump(&app, n));
    on!(on_start_editing, |app| {
        let shown = app.shown_layout.borrow().clone();
        edit(&app, &shown)
    });
    on!(on_commit, |app, index, col, row, cols, rows| commit(&app, index, change(col, row, cols, rows)));
    on!(on_add, |app, item| add(&app, item));
    on!(on_remove, |app, index| remove(&app, index));
    on!(on_undo, |app| undo(&app));
    on!(on_revert, |app| revert(&app));
    on!(on_done, |app| done(&app));
    view.on_probe({
        let app = weak();
        move |index, col, row, cols, rows| match app.upgrade() {
            Some(app) => probe(&app, index, change(col, row, cols, rows)).into(),
            None => Default::default(),
        }
    });
}

/// The picker or the grid editor is open: the user is in the middle of
/// something the dashboard must not be hidden from under.
pub fn busy(app: &App) -> bool {
    app.layouts.editing() || view(app).is_some_and(|ui| ui.global::<LayoutView>().get_picker_open())
}

fn change(col: i32, row: i32, cols: i32, rows: i32) -> Change {
    Change { col: col.into(), row: row.into(), cols: cols.into(), rows: rows.into() }
}

fn view(app: &App) -> Option<crate::Dashboard> {
    app.dashboard()
}

/// Opens the picker, showing the dashboard first when it is hidden (the
/// tray item). The settings screen can call this too.
pub fn open_picker(app: &Rc<App>) {
    if app.layouts.editing() {
        return;
    }
    if !app.visible.get() {
        crate::show_dashboard(app);
    }
    let Some(ui) = view(app) else {
        return;
    };
    close_sheets(app);
    let shown = app.shown_layout.borrow().clone();
    fill_cards(app, &shown);
    ui.global::<LayoutView>().set_status(Default::default());
    ui.global::<LayoutView>().set_picker_open(true);
    crate::fit_to_window(app);
}

/// The picker and the editor take the whole dashboard and its keys. A sheet
/// left open (the tray can ask for them at any time) would sit on top of
/// them with no way to type in it.
fn close_sheets(app: &Rc<App>) {
    crate::settings_ui::close(app);
    if let Some(ui) = view(app) {
        let todos = ui.global::<crate::TodosView>();
        if todos.get_sheet_open() {
            todos.invoke_close_detail();
        }
    }
}

/// Height the picker's strip covers at the bottom of the window, in design
/// pixels; 0 while it is closed.
pub fn strip(app: &Rc<App>) -> f32 {
    let Some(ui) = view(app) else {
        return 0.0;
    };
    let view = ui.global::<LayoutView>();
    if view.get_picker_open() { view.get_strip_height() } else { 0.0 }
}

/// The cards, with `select` highlighted (the first one when it is gone).
fn fill_cards(app: &Rc<App>, select: &str) {
    let Some(ui) = view(app) else {
        return;
    };
    let config = app.config.borrow();
    let screen = app.screen.get();
    let cards: Vec<LayoutCard> = config
        .layouts
        .iter()
        .map(|entry| LayoutCard {
            id: entry.layout.id.as_str().into(),
            name: entry.layout.name.as_str().into(),
            kind: match entry.origin {
                Origin::BuiltIn => 0,
                Origin::Edited => 1,
                Origin::Custom => 2,
            },
            // The same rule the dashboard uses before it swaps in a simpler layout.
            fits: entry.layout.tiles.len() <= 1 || screen.is_none_or(|screen| crate::fallback::fits(&entry.layout, screen)),
            aspect: {
                let canvas = entry.layout.canvas();
                canvas.width / canvas.height.max(1.0)
            },
            blocks: ModelRc::new(VecModel::from(blocks(app, &entry.layout))),
        })
        .collect();
    let selected = config.layouts.iter().position(|entry| entry.layout.id == select).unwrap_or(0);
    let view = ui.global::<LayoutView>();
    view.set_cards(ModelRc::new(VecModel::from(cards)));
    view.set_selected(selected as i32);
    view.set_can_undo_delete(app.layouts.deleted.borrow().is_some());
}

fn blocks(app: &App, layout: &Layout) -> Vec<LayoutBlock> {
    let canvas = layout.canvas();
    layout
        .tiles
        .iter()
        .map(|tile| {
            let rect = tile.rect();
            LayoutBlock {
                x: (rect.x - canvas.x) / canvas.width,
                y: (rect.y - canvas.y) / canvas.height,
                w: rect.width / canvas.width,
                h: rect.height / canvas.height,
                // The same widget in two layouts is told apart by its variant.
                label: match tile.variant_id() {
                    Some(variant) => format!("{}
{variant}", limits(app, tile).2).into(),
                    None => limits(app, tile).2.into(),
                },
            }
        })
        .collect()
}

/// A tile's smallest size and display name.
fn limits(app: &App, tile: &Tile) -> (u32, u32, String) {
    if let Some(id) = tile.widget.strip_prefix(crate::custom::PREFIX) {
        if let Ok(custom) = app.custom.try_borrow() {
            if let Some(manifest) = custom.installed().iter().find(|widget| widget.folder == id).and_then(|widget| widget.manifest.as_ref()) {
                let (cols, rows) = manifest.variant(tile.variant_id()).map_or((1, 1), |(_, variant)| (variant.min_cols, variant.min_rows));
                return (cols, rows, manifest.name.clone());
            }
        }
        return (1, 1, id.to_string());
    }
    match crate::widgets::spec(&tile.widget) {
        Some(spec) => {
            let (cols, rows) = spec.variant(tile.variant_id()).map_or((1, 1), |(_, variant)| (variant.min_cols, variant.min_rows));
            (cols, rows, spec.name.to_string())
        }
        None => (1, 1, tile.widget.clone()),
    }
}

fn preview(app: &Rc<App>, id: &str) {
    if app.config.borrow().layout(id).is_none() {
        return;
    }
    *app.layouts.preview.borrow_mut() = Some(id.to_string());
    host::apply_layout(app, false);
}

fn keep(app: &Rc<App>, id: &str) {
    app.layouts.preview.borrow_mut().take();
    close_picker(app);
    // Choosing the layout already on screen would restart its schedule hold
    // for nothing.
    if *app.shown_layout.borrow() != id || app.config.borrow().settings.active_layout != id {
        host::choose_layout(app, id);
    }
    host::apply_layout(app, true);
}

fn cancel(app: &Rc<App>) {
    app.layouts.preview.borrow_mut().take();
    close_picker(app);
    host::apply_layout(app, true);
}

fn close_picker(app: &Rc<App>) {
    if let Some(ui) = view(app) {
        ui.global::<LayoutView>().set_picker_open(false);
    }
}

/// Number keys on the dashboard: the n-th layout in the tray's order.
fn jump(app: &Rc<App>, n: i32) {
    let id = app.config.borrow().layouts.get((n.max(1) - 1) as usize).map(|entry| entry.layout.id.clone());
    if let Some(id) = id {
        host::choose_layout(app, &id);
    }
}

/// Starts editing `id`, which becomes the layout on screen. Also the tray's
/// "Move and resize tiles…".
pub fn edit(app: &Rc<App>, id: &str) {
    if app.layouts.editing() {
        return;
    }
    if !app.visible.get() {
        crate::show_dashboard(app);
    }
    let Some(layout) = app.config.borrow().layout(id).map(|entry| entry.layout.clone()) else {
        return;
    };
    app.layouts.preview.borrow_mut().take();
    close_picker(app);
    close_sheets(app);
    if *app.shown_layout.borrow() != id || app.config.borrow().settings.active_layout != id {
        host::choose_layout(app, id);
    }
    *app.layouts.palette.borrow_mut() = palette(app);
    *app.layouts.draft.borrow_mut() = Some(Draft::new(layout));
    if let Some(ui) = view(app) {
        let view = ui.global::<LayoutView>();
        view.set_picked(-1);
        view.set_message(Default::default());
    }
    // Sharing the screen with a simpler stand-in makes no sense while the
    // real layout is being edited.
    host::refit(app);
    redraw(app);
}

/// Every widget variant that can be added, at its smallest size.
fn palette(app: &App) -> Vec<PaletteEntry> {
    let mut items: Vec<PaletteEntry> = Vec::new();
    for spec in crate::widgets::SPECS.iter().filter(|spec| spec.available) {
        for (index, variant) in spec.variants.iter().enumerate() {
            items.push((spec.id.to_string(), (index > 0 || spec.variants.len() > 1).then(|| variant.id.to_string()), variant.min_cols, variant.min_rows));
        }
    }
    if let Ok(custom) = app.custom.try_borrow() {
        for widget in custom.installed() {
            let Some(manifest) = &widget.manifest else {
                continue;
            };
            for variant in &manifest.variants {
                let named = (manifest.variants.len() > 1).then(|| variant.id.clone());
                items.push((crate::custom::layout_id(&widget.folder), named, variant.min_cols, variant.min_rows));
            }
        }
    }
    items
}

/// Publishes the editor's state; called whenever the dashboard is redrawn.
pub fn sync(app: &App, ui: &crate::Dashboard, drawn: &str) {
    let view = ui.global::<LayoutView>();
    // The same layout drawn again (a drop, leaving the editor, the strip
    // opening) must not fade in: at a new scale the first frame takes long
    // enough to show as a blank dashboard.
    let again = app.layouts.drawn.replace(drawn.to_string()) == drawn;
    // A whole-window reveal uses a single full-brightness frame. Starting
    // another fade on each tile would capture them partway through it.
    view.set_settled(again || app.layouts.editing() || ui.get_preparing());
    let draft = app.layouts.draft.borrow();
    let Some(draft) = draft.as_ref() else {
        if view.get_editing() {
            view.set_editing(false);
            view.set_edit_tiles(Default::default());
            // Editing can end from outside (a hand edit of the file, the
            // tray's Settings): the dashboard's keys take over again.
            ui.invoke_focus_keys();
        }
        return;
    };
    let layout = &draft.layout;
    let (left, top, _, _) = editor::edit_grid(layout);
    let tiles: Vec<EditTile> = layout
        .tiles
        .iter()
        .map(|tile| {
            let (min_cols, min_rows, name) = limits(app, tile);
            EditTile {
                name: name.to_uppercase().into(),
                x: (tile.col as i64 - left) as f32 * PITCH,
                y: (tile.row as i64 - top) as f32 * PITCH,
                width: tile.cols as f32 * PITCH - GUTTER,
                height: tile.rows as f32 * PITCH - GUTTER,
                cols: tile.cols as i32,
                rows: tile.rows as i32,
                min_cols: min_cols as i32,
                min_rows: min_rows as i32,
            }
        })
        .collect();
    if view.get_picked() >= tiles.len() as i32 {
        view.set_picked(-1);
    }
    view.set_edit_tiles(ModelRc::new(VecModel::from(tiles)));
    view.set_edit_name(layout.name.to_uppercase().into());
    view.set_can_undo(draft.can_undo());
    view.set_changed(draft.changed());
    let palette: Vec<PaletteItem> = app
        .layouts
        .palette
        .borrow()
        .iter()
        .map(|(widget, variant, cols, rows)| {
            let name = limits(app, &Tile { widget: widget.clone(), col: 0, row: 0, cols: *cols, rows: *rows, options: Default::default() }).2;
            PaletteItem { label: variant.as_ref().map_or(name.clone(), |variant| format!("{name} · {variant}")).into(), size: format!("{cols} × {rows}").into() }
        })
        .collect();
    view.set_palette(ModelRc::new(VecModel::from(palette)));
    view.set_editing(true);
}

/// The editing canvas's size and how far the tiles sit from its corner, in
/// design pixels; `None` when no layout is being edited.
pub fn edit_canvas(app: &App) -> Option<(f32, f32, f32)> {
    let draft = app.layouts.draft.borrow();
    let (width, height) = editor::edit_canvas(&draft.as_ref()?.layout);
    Some((width, height, MARGIN as f32 * PITCH))
}

/// The layout being edited, for the dashboard to draw.
pub fn edited(app: &App) -> Option<Layout> {
    app.layouts.draft.borrow().as_ref().map(|draft| draft.layout.clone())
}

fn names(app: &App, layout: &Layout) -> Vec<String> {
    layout.tiles.iter().map(|tile| limits(app, tile).2).collect()
}

/// What `place` would say, without doing it.
fn attempt(app: &App, index: i32, change: Change) -> Result<Layout, String> {
    let draft = app.layouts.draft.borrow();
    let Some(draft) = draft.as_ref() else {
        return Err(String::new());
    };
    let Some(tile) = usize::try_from(index).ok().and_then(|index| draft.layout.tiles.get(index)) else {
        return Err(editor::Refusal::NoSuchTile.to_string());
    };
    let (min_cols, min_rows, _) = limits(app, tile);
    editor::place(&draft.layout, index as usize, change, (min_cols, min_rows), &names(app, &draft.layout)).map_err(|refusal| refusal.to_string())
}

fn probe(app: &Rc<App>, index: i32, change: Change) -> String {
    attempt(app, index, change).err().unwrap_or_default()
}

fn commit(app: &Rc<App>, index: i32, change: Change) {
    if change.is_none() {
        return;
    }
    let outcome = attempt(app, index, change);
    apply(app, outcome);
}

fn add(app: &Rc<App>, item: i32) {
    let Some((widget, variant, cols, rows)) = usize::try_from(item).ok().and_then(|item| app.layouts.palette.borrow().get(item).cloned()) else {
        return;
    };
    let outcome = match app.layouts.draft.borrow().as_ref() {
        Some(draft) => editor::add(&draft.layout, &widget, variant.as_deref(), cols, rows).map_err(|refusal| refusal.to_string()),
        None => return,
    };
    if let (Ok(layout), Some(ui)) = (&outcome, view(app)) {
        ui.global::<LayoutView>().set_picked(layout.tiles.len() as i32 - 1);
    }
    apply(app, outcome);
}

fn remove(app: &Rc<App>, index: i32) {
    let outcome = match (app.layouts.draft.borrow().as_ref(), usize::try_from(index)) {
        (Some(draft), Ok(index)) => editor::remove(&draft.layout, index).map_err(|refusal| refusal.to_string()),
        _ => return,
    };
    if let Some(ui) = view(app) {
        ui.global::<LayoutView>().set_picked(-1);
    }
    apply(app, outcome);
}

fn undo(app: &Rc<App>) {
    let stepped = app.layouts.draft.borrow_mut().as_mut().is_some_and(Draft::undo);
    after_step(app, stepped, "Nothing to undo.");
}

fn revert(app: &Rc<App>) {
    let stepped = app.layouts.draft.borrow_mut().as_mut().is_some_and(Draft::revert);
    after_step(app, stepped, "Nothing has changed since you started editing.");
}

fn after_step(app: &Rc<App>, stepped: bool, nothing: &str) {
    let message = if stepped {
        let layout = edited(app);
        match layout.map(|layout| save(app, &layout)) {
            Some(Ok(warning)) => warning.unwrap_or_default(),
            Some(Err(reason)) => reason,
            None => String::new(),
        }
    } else {
        nothing.to_string()
    };
    say(app, &message);
    if stepped {
        redraw(app);
    }
}

/// Takes an edit: into the draft, into settings, onto the screen; or shows
/// why not.
fn apply(app: &Rc<App>, outcome: Result<Layout, String>) {
    match outcome {
        Ok(layout) => match save(app, &layout) {
            Ok(warning) => {
                if let Some(draft) = app.layouts.draft.borrow_mut().as_mut() {
                    draft.apply(layout);
                }
                say(app, &warning.unwrap_or_default());
                redraw(app);
            }
            Err(reason) => say(app, &reason),
        },
        Err(reason) => say(app, &reason),
    }
}

fn say(app: &App, message: &str) {
    if let Some(ui) = view(app) {
        ui.global::<LayoutView>().set_message(message.into());
    }
}

fn redraw(app: &Rc<App>) {
    host::push_to_dashboard(app);
    crate::fit_to_window(app);
    host::pump_widgets(app, false, true);
    tray::sync(app);
}

fn done(app: &Rc<App>) {
    app.layouts.draft.borrow_mut().take();
    say(app, "");
    // The stage goes back to the tiles' own size, and a simpler stand-in
    // may be due on this screen again.
    host::apply_layout(app, true);
}

/// The settings screen is opening over the dashboard: the picker goes back
/// to the chosen layout and editing ends (every edit is already saved), so
/// the keyboard has one place to be when settings close.
pub fn leave(app: &Rc<App>) {
    if app.layouts.editing() {
        done(app);
    } else if strip(app) > 0.0 {
        cancel(app);
    }
}

/// The dashboard was hidden: nothing half-open waits behind it. Edits are
/// already saved.
pub fn closed(app: &Rc<App>) {
    let was_open = app.layouts.editing() || app.layouts.preview.borrow().is_some() || strip(app) > 0.0;
    app.layouts.draft.borrow_mut().take();
    app.layouts.preview.borrow_mut().take();
    app.layouts.deleted.borrow_mut().take();
    if let Some(ui) = view(app) {
        let view = ui.global::<LayoutView>();
        view.set_picker_open(false);
        view.set_editing(false);
    }
    if was_open {
        host::apply_layout(app, true);
    }
}

/// settings.json was edited by hand: when that changed or removed the
/// layout being edited, the file wins and editing ends.
pub fn settings_reloaded(app: &Rc<App>) {
    let stale = match app.layouts.draft.borrow().as_ref() {
        Some(draft) => app.config.borrow().layout(&draft.layout.id).is_none_or(|entry| entry.layout != draft.layout),
        None => false,
    };
    if stale {
        app.layouts.draft.borrow_mut().take();
    }
    let gone = app.layouts.preview().is_some_and(|id| app.config.borrow().layout(&id).is_none());
    if gone {
        app.layouts.preview.borrow_mut().take();
    }
}

/// The user's layouts with `layout` put in (or, when it equals the built-in
/// of the same id, taken out: an unchanged copy would only hide later
/// improvements to the built-in).
fn with_layout(user: &[Layout], layout: &Layout) -> Vec<Layout> {
    let mut next: Vec<Layout> = user.to_vec();
    let builtin_same = layout::builtins().iter().any(|builtin| builtin == layout);
    match (next.iter().position(|existing| existing.id == layout.id), builtin_same) {
        (Some(at), true) => {
            next.remove(at);
        }
        (Some(at), false) => next[at] = layout.clone(),
        (None, true) => {}
        (None, false) => next.push(layout.clone()),
    }
    next
}

/// Makes `layouts` (and `active`, when given) the settings in memory and,
/// outside `--dev`, in settings.json. `Err`: nothing changed, and why.
/// `Ok(Some(..))`: in effect, but not saved to the file, and what to do.
fn store_layouts(app: &Rc<App>, layouts: Vec<Layout>, active: Option<&str>) -> Result<Option<String>, String> {
    let mut settings = app.config.borrow().settings.clone();
    settings.layouts = layouts;
    if let Some(active) = active {
        settings.active_layout = active.to_string();
    }
    let config = Config::validate(settings).map_err(|problems| problems.first().cloned().unwrap_or_default())?;
    let values: Vec<serde_json::Value> = config.settings.layouts.iter().filter_map(|layout| serde_json::to_value(layout).ok()).collect();
    *app.config.borrow_mut() = config;
    if !app.persist {
        return Ok(None);
    }
    // Never write over a file the user is in the middle of fixing.
    if app.file_invalid.get() {
        return Ok(Some("settings.json has a mistake, so this change lasts only until Dwell restarts. Fix the file (tray > Open settings.json) to keep it.".to_string()));
    }
    if !app.settings_path.exists() {
        let _ = store::write_new(&app.settings_path, &app.config.borrow().settings);
    }
    let written = store::patch(&app.settings_path, |root| {
        root.insert("layouts".into(), serde_json::Value::Array(values));
        if let Some(active) = active {
            root.insert("activeLayout".into(), active.into());
        }
    });
    match written {
        Ok(()) => {
            // Our own write: no need to read it back.
            app.settings_stamp.set(store::modified(&app.settings_path));
            Ok(None)
        }
        Err(error) => Ok(Some(format!("Couldn't save to settings.json ({error}); this change lasts only until Dwell restarts."))),
    }
}

fn save(app: &Rc<App>, layout: &Layout) -> Result<Option<String>, String> {
    let layouts = with_layout(&app.config.borrow().settings.layouts, layout);
    store_layouts(app, layouts, None)
}

fn status(app: &App, text: &str) {
    if let Some(ui) = view(app) {
        ui.global::<LayoutView>().set_status(text.into());
    }
}

fn taken(app: &App) -> Vec<String> {
    app.config.borrow().layouts.iter().map(|entry| entry.layout.id.clone()).collect()
}

fn duplicate(app: &Rc<App>, id: &str) {
    let Some(source) = app.config.borrow().layout(id).map(|entry| entry.layout.clone()) else {
        return;
    };
    let taken = taken(app);
    let copy = editor::duplicate(&source, &taken.iter().map(String::as_str).collect::<Vec<_>>());
    created(app, copy);
}

fn new_layout(app: &Rc<App>) {
    let taken = taken(app);
    let layout = editor::empty(&taken.iter().map(String::as_str).collect::<Vec<_>>());
    created(app, layout);
}

fn created(app: &Rc<App>, layout: Layout) {
    let mut layouts = app.config.borrow().settings.layouts.clone();
    layouts.push(layout.clone());
    let text = match store_layouts(app, layouts, None) {
        Ok(None) => format!("Added \"{}\". E edits it, R renames it.", layout.name),
        Ok(Some(warning)) => warning,
        Err(problem) => problem,
    };
    fill_cards(app, &layout.id);
    status(app, &text);
    preview(app, &layout.id);
    tray::sync(app);
}

/// The name a layout gets from what was typed, or why not.
fn renamed(layout: &Layout, typed: &str) -> Result<Layout, &'static str> {
    let name: String = typed.trim().chars().take(NAME_LIMIT).collect();
    if name.is_empty() {
        return Err("A layout needs a name. Type one, then press Enter.");
    }
    Ok(Layout { name, ..layout.clone() })
}

fn rename(app: &Rc<App>, id: &str, typed: &str) {
    let Some(layout) = app.config.borrow().layout(id).map(|entry| entry.layout.clone()) else {
        return;
    };
    let text = match renamed(&layout, typed) {
        Ok(new) if new.name == layout.name => String::new(),
        // A built-in under a new name is a changed copy, like a moved tile.
        Ok(new) => match save(app, &new) {
            Ok(None) => format!("\"{}\" is now \"{}\".", layout.name, new.name),
            Ok(Some(warning)) => warning,
            Err(problem) => problem,
        },
        Err(problem) => problem.to_string(),
    };
    fill_cards(app, id);
    status(app, &text);
    tray::sync(app);
}

fn delete(app: &Rc<App>, id: &str) {
    let Some((layout, origin)) = app.config.borrow().layout(id).map(|entry| (entry.layout.clone(), entry.origin)) else {
        return;
    };
    if origin == Origin::BuiltIn {
        status(app, &format!("{} is built in and stays. Duplicate it to make your own.", layout.name));
        return;
    }
    let was_active = app.config.borrow().settings.active_layout == id;
    let layouts: Vec<Layout> = app.config.borrow().settings.layouts.iter().filter(|existing| existing.id != id).cloned().collect();
    // Deleting your own chosen layout needs another to fall back on; a
    // changed built-in just becomes the original again.
    let fallback = layout::builtins().first().map(|builtin| builtin.id.clone()).unwrap_or_default();
    let active = (was_active && origin == Origin::Custom).then_some(fallback.as_str());
    match store_layouts(app, layouts, active) {
        Ok(_) => {
            *app.layouts.deleted.borrow_mut() = Some((layout.clone(), was_active));
            let select = if origin == Origin::Custom { active.unwrap_or(&app.config.borrow().settings.active_layout).to_string() } else { id.to_string() };
            fill_cards(app, &select);
            status(app, &if origin == Origin::Custom { format!("Deleted \"{}\".", layout.name) } else { format!("\"{}\" is the built-in again.", layout.name) });
            preview(app, &select);
            host::apply_layout(app, true);
        }
        // Something still names it: a schedule rule or another layout's fallback.
        Err(problem) => status(app, &format!("Can't delete \"{}\": {problem}", layout.name)),
    }
    tray::sync(app);
}

fn undo_delete(app: &Rc<App>) {
    let Some((layout, was_active)) = app.layouts.deleted.borrow_mut().take() else {
        return;
    };
    let layouts = with_layout(&app.config.borrow().settings.layouts, &layout);
    let text = match store_layouts(app, layouts, was_active.then_some(layout.id.as_str())) {
        Ok(None) => format!("\"{}\" is back.", layout.name),
        Ok(Some(warning)) => warning,
        Err(problem) => problem,
    };
    fill_cards(app, &layout.id);
    status(app, &text);
    preview(app, &layout.id);
    host::apply_layout(app, true);
    tray::sync(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(widget: &str, col: u32) -> Tile {
        Tile { widget: widget.into(), col, row: 0, cols: 7, rows: 6, options: Default::default() }
    }

    #[test]
    fn a_rename_trims_refuses_an_empty_name_and_copies_a_builtin() {
        let builtin = layout::builtins().into_iter().find(|layout| layout.id == "everyday").unwrap();
        assert!(renamed(&builtin, "   ").is_err());
        let new = renamed(&builtin, "  Desk  ").unwrap();
        assert_eq!((new.id.as_str(), new.name.as_str()), ("everyday", "Desk"));
        assert_eq!(renamed(&builtin, &"x".repeat(90)).unwrap().name.chars().count(), NAME_LIMIT);
        // Only the name differs, and that is enough to keep a copy.
        let user = with_layout(&[], &new);
        assert_eq!(user, [new]);
        assert_eq!(with_layout(&user, &renamed(&user[0], &builtin.name).unwrap()), Vec::<Layout>::new());
    }

    #[test]
    fn editing_a_builtin_copies_it_and_undoing_every_change_removes_the_copy() {
        let builtin = layout::builtins().into_iter().find(|layout| layout.id == "everyday").unwrap();
        let mut edited = builtin.clone();
        edited.tiles.push(tile("pomodoro", 40));
        let user = with_layout(&[], &edited);
        assert_eq!(user, [edited.clone()]);
        assert_eq!(layout::catalog(&user).iter().find(|entry| entry.layout.id == "everyday").unwrap().origin, Origin::Edited);
        // Back to exactly the built-in: the copy goes, the original shows.
        assert_eq!(with_layout(&user, &builtin), Vec::<Layout>::new());
        assert_eq!(with_layout(&[], &builtin), Vec::<Layout>::new());
    }

    #[test]
    fn saving_your_own_layout_replaces_it_in_place() {
        let mine = Layout { id: "night".into(), name: "Night".into(), tiles: vec![tile("todos", 0)], fallback: None };
        let other = Layout { id: "desk".into(), name: "Desk".into(), tiles: vec![], fallback: None };
        let mut changed = mine.clone();
        changed.tiles[0].cols = 9;
        let user = with_layout(&[mine, other.clone()], &changed);
        assert_eq!(user, [changed, other]);
    }
}
