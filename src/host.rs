//! Glue between settings, layouts, widgets and the dashboard: loads and
//! hot-reloads settings.json, decides which layout is on screen, turns it
//! into tiles and drives the widgets.

use crate::layout::{Layout, Origin};
use crate::settings::{self, migrate, store, Config, Settings};
use crate::widgets::{self, Beat, Env, Outbox, Presence, TileUse};
use crate::recovery::crumb::{self, Kind, Phase};
use crate::{alerts, stage, tray, win, App, Host, NoticeState, RecoveryTileState, RecoveryView, TileData};
use chrono::{NaiveDateTime, Timelike};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::rc::Rc;
use std::time::Instant;

/// Reads settings at startup. With no Dwell file yet, imports the Kotlin
/// app's settings once and (outside `--dev`) writes Dwell's own file.
pub fn load_settings(app: &Rc<App>) {
    app.settings_stamp.set(store::modified(&app.settings_path));
    match store::read(&app.settings_path) {
        Ok(Some(settings)) => accept(app, settings),
        Ok(None) => {
            let (settings, problem) = first_run(app);
            accept(app, settings);
            app.problems.borrow_mut().extend(problem);
            app.first_run.set(app.persist && app.settings_path.exists());
        }
        Err(problems) => reject(app, problems),
    }
}

/// Picks up hand edits without a restart (polled every few seconds).
pub fn reload_settings_if_changed(app: &Rc<App>) {
    let stamp = store::modified(&app.settings_path);
    if stamp == app.settings_stamp.get() {
        return;
    }
    app.settings_stamp.set(stamp);
    let before = app.config.borrow().clone();
    let problems_before = app.problems.borrow().clone();
    match store::read(&app.settings_path) {
        Ok(Some(settings)) => accept(app, settings),
        // Deleted while running: keep what we have, recreate on next write.
        Ok(None) => {}
        Err(problems) => reject(app, problems),
    }
    if *app.config.borrow() != before || *app.problems.borrow() != problems_before {
        settings_changed(app);
    }
}

fn first_run(app: &Rc<App>) -> (Settings, Option<String>) {
    let kotlin_path = migrate::kotlin_settings_path();
    let kotlin_root = std::fs::read_to_string(&kotlin_path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')).ok());
    let Some(root) = kotlin_root else {
        let settings = Settings::default();
        // Only a new Store installation chooses its initial layout from
        // the display. Existing configurations, including imports, win.
        #[cfg(all(windows, feature = "microsoft-store"))]
        let settings = if stage::large_monitor(win::initial_monitor_inches()) {
            Settings { active_layout: "desk".into(), ..settings }
        } else { settings };
        let problem = if app.persist {
            write_first(app, &settings, &["No Kotlin settings found; started from defaults.".to_string()])
        } else {
            None
        };
        return (settings, problem);
    };
    if !app.persist {
        // A preview of the import that touches no secret store.
        return (migrate::from_kotlin(&root, &crate::secrets::NoSecrets, &crate::secrets::NoSecrets).settings, None);
    }
    let outcome = migrate::from_kotlin(&root, &crate::secrets::CredentialStore::kotlin(), app.secrets.as_ref());
    let mut notes = vec![format!("Imported once from {}.", kotlin_path.display())];
    notes.extend(outcome.notes);
    notes.push(migrate::import_local_todos(&migrate::kotlin_widget_data_path(), &app.data_dir));
    notes.push(migrate::import_pomodoro_log(&migrate::kotlin_widget_data_path(), &app.data_dir));
    let problem = write_first(app, &outcome.settings, &notes);
    (outcome.settings, problem)
}

/// Writes the new settings file and migration.txt; a problem if it failed.
fn write_first(app: &Rc<App>, settings: &Settings, notes: &[String]) -> Option<String> {
    if let Err(error) = store::write_new(&app.settings_path, settings) {
        return Some(format!("couldn't create {}: {error}", app.settings_path.display()));
    }
    app.settings_stamp.set(store::modified(&app.settings_path));
    let report = app.data_dir.join("migration.txt");
    let mut text = String::from("Dwell first run\n\n");
    for note in notes {
        text.push_str("- ");
        text.push_str(note);
        text.push('\n');
    }
    let _ = store::write_atomic(&report, &text);
    None
}

/// Validates freshly read settings and makes them current, or keeps the
/// last good ones and reports why.
fn accept(app: &Rc<App>, mut settings: Settings) {
    let mut problems = Vec::new();
    if app.persist {
        let (moved, failed) = settings::seal_secrets(&mut settings, app.secrets.as_ref());
        problems.extend(failed);
        if !moved.is_empty() {
            let patched = store::patch(&app.settings_path, |root| {
                for secret in &moved {
                    if let Some(slice) = root
                        .get_mut("widgets")
                        .and_then(|widgets| widgets.get_mut(&secret.widget))
                        .and_then(|slice| slice.as_object_mut())
                    {
                        slice.insert(secret.field.clone(), crate::secrets::reference(&secret.id));
                    }
                }
            });
            match patched {
                Ok(()) => app.settings_stamp.set(store::modified(&app.settings_path)),
                Err(error) => problems.push(format!("couldn't replace a plain-text secret in settings.json: {error}")),
            }
        }
    }
    match Config::validate(settings) {
        Ok(config) => {
            *app.config.borrow_mut() = config;
            app.file_invalid.set(false);
            *app.problems.borrow_mut() = problems;
        }
        Err(invalid) => {
            problems.splice(0..0, invalid);
            reject(app, problems);
        }
    }
}

fn reject(app: &Rc<App>, problems: Vec<String>) {
    app.file_invalid.set(true);
    *app.problems.borrow_mut() = problems;
}

fn settings_changed(app: &Rc<App>) {
    crate::hotkey::sync(app);
    crate::layout_ui::settings_reloaded(app);
    refresh_custom(app);
    apply_layout(app, true);
    tray::sync(app);
}

/// The settings screen wrote settings.json: read it back at once, through
/// the same path as a hand edit, rather than at the next poll.
pub fn settings_written(app: &Rc<App>) {
    app.settings_stamp.set(None);
    reload_settings_if_changed(app);
}

/// `--dev`: the settings screen's result, kept in memory only.
pub fn adopt(app: &Rc<App>, config: Config) {
    *app.config.borrow_mut() = config;
    settings_changed(app);
}

/// Stored secrets of these widgets were replaced or removed.
pub fn secrets_changed(app: &Rc<App>, changed: &[&str]) {
    if changed.is_empty() {
        return;
    }
    for widget in app.widgets.borrow_mut().iter_mut().filter(|widget| changed.contains(&widget.spec().id)) {
        widget.secrets_changed();
    }
    if app.visible.get() {
        pump_widgets(app, false, true);
    }
}

/// `--dev <layout>`: starts on that layout, in memory only.
pub fn apply_dev_layout(app: &Rc<App>) {
    let Some(id) = app.launch.layout.clone() else {
        return;
    };
    if app.config.borrow().layout(&id).is_some() {
        let mut config = app.config.borrow_mut();
        config.settings.active_layout = id;
        config.settings.active_since = Some(now());
    } else {
        app.problems.borrow_mut().push(format!("--dev: there is no layout named \"{id}\""));
    }
}

fn now() -> NaiveDateTime {
    let now = chrono::Local::now().naive_local();
    now.with_nanosecond(0).unwrap_or(now)
}

/// Shows whichever layout the manual choice and schedule call for now.
/// Cheap when nothing changed, so it runs every tick.
pub fn apply_layout(app: &Rc<App>, force: bool) {
    // A layout being edited stays put whatever the schedule says; the
    // picker's preview stands in for the chosen layout while it is open.
    let resolved = if app.layouts.editing() {
        app.shown_layout.borrow().clone()
    } else {
        let config = app.config.borrow();
        app.layouts.preview().filter(|id| config.layout(id).is_some()).unwrap_or_else(|| config.resolve(now()).to_string())
    };
    if !force && *app.shown_layout.borrow() == resolved {
        return;
    }
    let changed = *app.shown_layout.borrow() != resolved;
    *app.shown_layout.borrow_mut() = resolved;
    refit(app);
    tray::sync(app);
    if app.visible.get() {
        push_to_dashboard(app);
        crate::fit_to_window(app);
        pump_widgets(app, false, changed || force);
    }
}

/// A switch by hand (tray, `V`, the settings screen). Wins until the next schedule boundary.
pub fn choose_layout(app: &Rc<App>, id: &str) {
    if app.config.borrow().layout(id).is_none() {
        return;
    }
    let since = now();
    {
        let mut config = app.config.borrow_mut();
        config.settings.active_layout = id.to_string();
        config.settings.active_since = Some(since);
    }
    // Never write over a file the user is in the middle of fixing.
    if app.persist && !app.file_invalid.get() && app.settings_path.exists() {
        let written = store::patch(&app.settings_path, |root| {
            root.insert("activeLayout".into(), id.into());
            root.insert("activeSince".into(), serde_json::to_value(since).unwrap_or_default());
        });
        if written.is_ok() {
            app.settings_stamp.set(store::modified(&app.settings_path));
        }
    }
    apply_layout(app, false);
}

/// The edge buttons pin the same choice offered in Settings > Desktop style.
pub fn choose_lighting(app: &Rc<App>, night: bool) {
    let style = if night { settings::DesktopStyle::PlayfulNight } else { settings::DesktopStyle::PlayfulDay };
    if !app.persist {
        app.config.borrow_mut().settings.desktop_style = style;
        if let Some(ui) = app.dashboard() {
            crate::desktop::update_lighting(&ui, style);
        }
        return;
    }
    reload_settings_if_changed(app);
    let result = if app.file_invalid.get() {
        Err(std::io::Error::other("Fix the errors in settings.json first."))
    } else if app.settings_path.exists() {
        store::patch(&app.settings_path, |root| {
            root.insert("desktopStyle".into(), serde_json::json!(style));
        })
    } else {
        let mut settings = app.config.borrow().settings.clone();
        settings.desktop_style = style;
        store::write_new(&app.settings_path, &settings)
    };
    match result {
        Ok(()) => settings_written(app),
        Err(error) => {
            *app.notice.borrow_mut() = Some(("Could not save Day/Night".into(), error.to_string(), true));
            if let Some(ui) = app.dashboard() {
                ui.global::<Host>().set_notice(notice(app));
            }
        }
    }
}

/// Next layout in tray-menu order, after the one on screen.
pub fn cycle_layout(app: &Rc<App>) {
    step_layout(app, false);
}

/// The layout after (or, with `back`, before) the one on screen, wrapping.
pub fn step_layout(app: &Rc<App>, back: bool) {
    let next = {
        let config = app.config.borrow();
        let shown = app.shown_layout.borrow();
        let ids: Vec<&str> = config.layouts.iter().map(|entry| entry.layout.id.as_str()).collect();
        let at = ids.iter().position(|id| *id == shown.as_str()).unwrap_or(ids.len() - 1);
        let step = if back { ids.len() - 1 } else { 1 };
        ids[(at + step) % ids.len()].to_string()
    };
    choose_layout(app, &next);
}

/// The settings screen's "Choose layout…": the picker with live previews.
pub fn open_layout_picker(app: &Rc<App>) {
    crate::layout_ui::open_picker(app);
}

/// The entry the tray "Edit layouts" action copies into settings.json.
pub fn shown_entry_needs_copy(app: &Rc<App>) -> Option<Layout> {
    let config = app.config.borrow();
    let entry = config.layout(&app.shown_layout.borrow())?;
    (entry.origin == Origin::BuiltIn).then(|| entry.layout.clone())
}

/// Picks the stand-in for the chosen layout on the current screen (see
/// `fallback`). True when that changed what is drawn.
pub fn refit(app: &Rc<App>) -> bool {
    // The layout being edited is shown as it is, however small it gets.
    let next = app.screen.get().filter(|_| !app.layouts.editing()).and_then(|screen| {
        let config = app.config.borrow();
        let entry = config.layout(&app.shown_layout.borrow())?;
        crate::fallback::substitute(&entry.layout, &config.layouts, screen)
    });
    if *app.substitute.borrow() == next {
        return false;
    }
    *app.substitute.borrow_mut() = next;
    true
}

/// The layout drawn now: the chosen one, or its stand-in on a small screen.
fn on_screen(app: &Rc<App>) -> Option<Layout> {
    if let Some(layout) = crate::layout_ui::edited(app) {
        return Some(layout);
    }
    if let Some(layout) = app.substitute.borrow().as_ref() {
        return Some(layout.clone());
    }
    app.config.borrow().layout(&app.shown_layout.borrow()).map(|entry| entry.layout.clone())
}

pub fn canvas(app: &Rc<App>) -> stage::Canvas {
    // While editing, the stage is the grid with room to drag into.
    if let Some((width, height, _)) = crate::layout_ui::edit_canvas(app) {
        return stage::Canvas { width, height };
    }
    let layout = on_screen(app).unwrap_or_else(|| Layout { id: String::new(), name: String::new(), tiles: Vec::new(), fallback: None });
    let rect = layout.canvas();
    let canvas = if app.screen.get().is_some_and(|screen| screen.wide_dashboard(&layout)) {
        WIDE
    } else {
        stage::Canvas { width: rect.width, height: rect.height }
    };
    // The picker's strip takes the bottom of the window: fit above it.
    stage::Canvas { height: canvas.height + crate::layout_ui::strip(app), ..canvas }
}

/// A tile as the dashboard draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub widget: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub variant: usize,
    /// Among tiles of the same widget; for custom tiles, among all custom
    /// tiles (their index in `CustomView.tiles`).
    pub slot: usize,
    pub title: String,
    pub custom: Option<crate::custom::runtime::TileUse>,
}

/// Tiles in canvas coordinates. Widgets that aren't ported yet become
/// placeholders that keep the layout's shape.
pub fn placements(layout: &Layout) -> Vec<Placement> {
    let origin = layout.canvas();
    let mut seen: Vec<&str> = Vec::new();
    let mut custom = 0;
    layout
        .tiles
        .iter()
        .filter_map(|tile| {
            if let Some(id) = tile.widget.strip_prefix(crate::custom::PREFIX) {
                let rect = tile.rect();
                custom += 1;
                return Some(Placement {
                    widget: "custom".to_string(),
                    x: rect.x - origin.x,
                    y: rect.y - origin.y,
                    width: rect.width,
                    height: rect.height,
                    variant: 0,
                    slot: custom - 1,
                    title: id.to_string(),
                    custom: Some(crate::custom::runtime::TileUse {
                        id: id.to_string(),
                        variant: tile.variant_id().map(str::to_string),
                        cols: tile.cols,
                        rows: tile.rows,
                    }),
                });
            }
            let spec = widgets::spec(&tile.widget)?;
            let slot = seen.iter().filter(|id| **id == spec.id).count();
            seen.push(spec.id);
            let rect = tile.rect();
            Some(Placement {
                widget: if spec.available { spec.id.to_string() } else { "placeholder".to_string() },
                x: rect.x - origin.x,
                y: rect.y - origin.y,
                width: rect.width,
                height: rect.height,
                variant: spec.variant(tile.variant_id()).map_or(0, |(index, _)| index),
                slot,
                title: spec.name.to_string(),
                custom: None,
            })
        })
        .collect()
}

// A presentation of the two-column dashboard only. Keep the persisted
// grid, variant choices, slots, and editor coordinates independent of it.
// Same proportions as the artwork (2327 × 1238). The window interpolates
// each axis between the compact margin and the revealed navigation bar.
const WIDE: stage::Canvas = stage::Canvas { width: 1948.0, height: 1036.0 };

fn align_dashboard(tiles: &mut [Placement]) {
    let left = WIDE.width * 1365.0 / 2327.0;
    let top = WIDE.height * 803.0 / 1238.0;
    let gutter_x = WIDE.width * 29.0 / 2327.0;
    let gutter_y = WIDE.height * 29.0 / 1238.0;
    for tile in tiles {
        let right = tile.x > 0.0;
        let bottom = tile.y > 0.0;
        tile.x = if right { left + gutter_x } else { 0.0 };
        tile.y = if bottom { top + gutter_y } else { 0.0 };
        tile.width = if right { WIDE.width - tile.x } else { left };
        tile.height = if bottom { WIDE.height - tile.y } else { top };
    }
}

/// Pushes the layout, banner and display settings into the dashboard.
pub fn push_to_dashboard(app: &Rc<App>) {
    let Some(ui) = app.dashboard() else {
        return;
    };
    let config = app.config.borrow();
    ui.set_right_click_hides(config.settings.right_click_hides);
    let host = ui.global::<Host>();
    host.set_banner(banner(&all_problems(app), app.file_invalid.get()).into());
    let Some(entry) = config.layout(&app.shown_layout.borrow()) else {
        return;
    };
    let substitute = app.substitute.borrow();
    let layout = substitute.as_ref().unwrap_or(&entry.layout);
    host.set_fallback_note(substitute.as_ref().map(|shown| crate::fallback::note(&entry.layout, shown)).unwrap_or_default().into());
    let canvas = layout.canvas();
    // While editing: the larger grid, with the tiles inset by its margin.
    let (canvas_width, canvas_height, inset) = crate::layout_ui::edit_canvas(app).unwrap_or((canvas.width, canvas.height, 0.0));
    let mut tiles = placements(layout);
    let wide = !app.layouts.editing() && app.screen.get().is_some_and(|screen| screen.wide_dashboard(layout));
    if wide {
        align_dashboard(&mut tiles);
    }
    host.set_wide(wide);
    crate::desktop::apply(&ui, wide, config.settings.desktop_style);
    host.set_canvas_width(if wide { WIDE.width } else { canvas_width });
    host.set_canvas_height(if wide { WIDE.height } else { canvas_height });
    crate::layout_ui::sync(app, &ui, &layout.id);
    let (placed, paused) = pause_crashed(tiles, &app.recovery.borrow());
    ui.global::<RecoveryView>().set_tiles(ModelRc::new(VecModel::from(paused)));
    host.set_notice(notice(app));
    let custom_uses: Vec<_> = placed.iter().filter_map(|tile| tile.custom.clone()).collect();
    if app.visible.get() {
        let ids: Vec<String> = custom_uses.iter().map(|tile| tile.id.clone()).collect();
        crumb::custom_on_screen(&ids);
        // New tiles mean new component instances at the next paint.
        for id in &ids {
            crumb::custom_changed(id);
        }
    }
    let factories = app.custom.borrow_mut().set_tiles(custom_uses);
    let tiles: Vec<TileData> = placed
        .into_iter()
        .map(|tile| {
            let factory = if tile.custom.is_some() { factories.get(tile.slot).cloned().unwrap_or_default() } else { Default::default() };
            TileData {
                widget: tile.widget.into(),
                x: tile.x + inset,
                y: tile.y + inset,
                width: tile.width,
                height: tile.height,
                variant: tile.variant as i32,
                slot: tile.slot as i32,
                title: tile.title.into(),
                custom: if tile.custom.is_some() { tile.slot as i32 } else { 0 },
                factory,
            }
        })
        .collect();
    host.set_tiles(ModelRc::new(VecModel::from(tiles)));
}

/// Settings problems, then those of custom tiles (which never make the
/// file invalid: a widget folder can come and go).
fn all_problems(app: &App) -> Vec<String> {
    let mut problems = app.problems.borrow().clone();
    problems.extend(app.custom_problems.borrow().iter().cloned());
    problems
}

/// Swaps tiles Dwell won't run after a crash for a tile that says why: a
/// quarantined custom widget, every custom widget in safe mode, a built-in
/// paused in safe mode. Custom tiles left are renumbered, since their slot
/// is their index in `CustomView.tiles`.
pub fn pause_crashed(placed: Vec<Placement>, state: &crate::recovery::policy::State) -> (Vec<Placement>, Vec<RecoveryTileState>) {
    let mut paused = Vec::new();
    let mut custom = 0;
    let tiles = placed
        .into_iter()
        .map(|mut tile| {
            let state_tile = match &tile.custom {
                Some(custom) => match state.quarantined.get(&custom.id) {
                    Some(quarantine) => Some(RecoveryTileState {
                        name: custom.id.as_str().into(),
                        title: format!("{} crashed Dwell", custom.id).into(),
                        body: format!(
                            "It crashed Dwell {}, so it isn't loaded. The other widgets are fine. Try again after fixing or updating the widget; if it crashes again, Dwell restarts and turns it off again.",
                            times(quarantine.crashes)
                        )
                        .into(),
                        action: "Try again".into(),
                        action_id: 1,
                        second: "Open folder".into(),
                        second_id: 2,
                        key: custom.id.as_str().into(),
                    }),
                    None if state.in_safe_mode() => Some(RecoveryTileState {
                        name: custom.id.as_str().into(),
                        title: "Off in safe mode".into(),
                        body: "Dwell crashed several times, so custom widgets aren't loaded until you choose Try again normally.".into(),
                        action: "Try again normally".into(),
                        action_id: 3,
                        second: "Crash log".into(),
                        second_id: 4,
                        key: custom.id.as_str().into(),
                    }),
                    None => None,
                },
                None if state.is_suspended(&tile.widget) => Some(RecoveryTileState {
                    name: tile.title.as_str().into(),
                    title: format!("{} is paused", tile.title).into(),
                    body: format!("Dwell crashed while the {} widget was working, so it is paused in safe mode. The other widgets keep running.", tile.title).into(),
                    action: "Try again normally".into(),
                    action_id: 3,
                    second: "Crash log".into(),
                    second_id: 4,
                    key: tile.widget.as_str().into(),
                }),
                None => None,
            };
            match state_tile {
                Some(state_tile) => {
                    tile.widget = "recovery".into();
                    tile.custom = None;
                    tile.slot = paused.len();
                    paused.push(state_tile);
                }
                None if tile.custom.is_some() => {
                    tile.slot = custom;
                    custom += 1;
                }
                None => {}
            }
            tile
        })
        .collect();
    (tiles, paused)
}

fn times(count: u32) -> String {
    match count {
        0 | 1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}

/// The dashboard's notice line: safe mode while it lasts, then a one-time
/// message (a restart, an update), then an update on offer.
pub fn notice(app: &App) -> NoticeState {
    if let Some(safe) = &app.recovery.borrow().safe {
        return NoticeState {
            title: "Safe mode".into(),
            body: format!("Dwell crashed repeatedly ({}). Custom widgets are off{}.", safe.reason, if safe.no_auto_show { " and the dashboard opens only when you ask" } else { "" }).into(),
            tone: 1,
            action: "Try again normally".into(),
            action_id: 2,
            second: "Crash log".into(),
            second_id: 4,
        };
    }
    if let Some((title, body, attention)) = app.notice.borrow().clone() {
        return NoticeState {
            title: title.into(),
            body: body.into(),
            tone: attention as i32,
            action: "OK".into(),
            action_id: 1,
            second: if attention { "Crash log".into() } else { Default::default() },
            second_id: 4,
        };
    }
    if let Some((title, body, button)) = app.updater.borrow().notice() {
        return NoticeState { title: title.into(), body: body.into(), tone: 0, action: button.as_str().into(), action_id: 3, ..Default::default() };
    }
    NoticeState::default()
}

/// A button of the dashboard notice.
pub fn notice_action(app: &Rc<App>, action: i32) {
    match action {
        1 => {
            app.notice.borrow_mut().take();
        }
        2 => crate::leave_safe_mode(app),
        3 => {
            app.updater.borrow_mut().request();
            // It installs once the dashboard is hidden.
            if let Some(ui) = app.dashboard() {
                ui.invoke_dismiss();
            }
        }
        4 => open_crash_log(app),
        _ => {}
    }
    refresh_notice(app);
}

pub fn refresh_notice(app: &Rc<App>) {
    if let Some(ui) = app.dashboard() {
        ui.global::<Host>().set_notice(notice(app));
    }
    tray::sync(app);
}

pub fn open_crash_log(app: &Rc<App>) {
    let path = crate::recovery::log::path(&app.data_dir);
    if path.exists() {
        leave_dashboard_for(app);
        win::open_in_editor(&path);
    }
}

/// A button on a paused tile.
pub fn recovery_action(app: &Rc<App>, key: &str, action: i32) {
    match action {
        1 => {
            let mut state = crate::recovery::load(&app.data_dir);
            state.release(key);
            if app.persist {
                let _ = crate::recovery::save(&app.data_dir, &state);
            }
            app.recovery.borrow_mut().release(key);
            // A crash in its script also left the widget paused; Try again
            // answers both, so one press is enough.
            crate::custom::mark_running(&crate::custom::cache_dir(&app.data_dir, app.persist, key), false);
            push_to_dashboard(app);
            pump_widgets(app, false, true);
        }
        2 => {
            let dir = crate::custom::widgets_dir(app.config.borrow().settings.custom_widgets.folder.as_deref(), &app.data_dir).join(key);
            leave_dashboard_for(app);
            win::open_folder(&dir);
        }
        3 => crate::leave_safe_mode(app),
        4 => open_crash_log(app),
        _ => {}
    }
}

/// Re-reads the widgets folder and re-checks custom tiles in every layout.
pub fn refresh_custom(app: &Rc<App>) {
    let problems = {
        let config = app.config.borrow();
        let dir = crate::custom::widgets_dir(config.settings.custom_widgets.folder.as_deref(), &app.data_dir);
        let Ok(mut custom) = app.custom.try_borrow_mut() else {
            return;
        };
        custom.rescan(&dir);
        custom.take_changed();
        let layouts: Vec<&Layout> = config.layouts.iter().map(|entry| &entry.layout).collect();
        crate::custom::layout_problems(&layouts, custom.installed())
    };
    if *app.custom_problems.borrow() != problems {
        *app.custom_problems.borrow_mut() = problems;
        if let Some(ui) = app.dashboard() {
            ui.global::<Host>().set_banner(banner(&all_problems(app), app.file_invalid.get()).into());
        }
        tray::sync(app);
    }
}

fn banner(problems: &[String], invalid: bool) -> String {
    if problems.is_empty() {
        return String::new();
    }
    let mut text = String::from("settings.json: ");
    text.push_str(&problems.iter().take(4).cloned().collect::<Vec<_>>().join("\n"));
    if problems.len() > 4 {
        text.push_str(&format!("\n(+{} more)", problems.len() - 4));
    }
    if invalid {
        text.push_str("\nShowing the last valid settings until the file is fixed; Dwell reloads it on save.");
    }
    text
}

/// Tray tooltip: the layout on screen and when the schedule next changes it,
/// then a line from each widget that has something running.
pub fn tray_status(app: &Rc<App>) -> String {
    let config = app.config.borrow();
    let shown = app.shown_layout.borrow();
    let mut name = config.layout(&shown).map_or(shown.to_string(), |entry| entry.layout.name.clone());
    if app.substitute.borrow().is_some() {
        name.push_str(" (simplified for this screen)");
    }
    let mut text = status_line(&name, crate::schedule::next_boundary(&config.rules, now()), now());
    if app.recovery.borrow().in_safe_mode() {
        text.push_str("\nSafe mode: custom widgets are off");
    }
    if let Some(line) = app.updater.borrow().tooltip() {
        text.push('\n');
        text.push_str(&line);
    }
    for (_, part) in app.tray_parts.borrow().iter().filter(|(_, part)| !part.status.is_empty()) {
        text.push('\n');
        text.push_str(&part.status);
    }
    text
}

fn status_line(layout: &str, next: Option<NaiveDateTime>, now: NaiveDateTime) -> String {
    match next {
        Some(at) if at.date() == now.date() => format!("Dwell · {layout} · next change {}", at.format("%H:%M")),
        Some(at) => format!("Dwell · {layout} · next change {}", at.format("%a %H:%M")),
        None => format!("Dwell · {layout}"),
    }
}

/// One-line summary for the tray menu.
pub fn tray_problem(app: &Rc<App>) -> String {
    let problems = all_problems(app);
    let Some(first) = problems.first() else {
        return String::new();
    };
    let mut text: String = first.chars().take(90).collect();
    if first.chars().count() > 90 {
        text.push('…');
    }
    if problems.len() > 1 {
        text.push_str(&format!(" (+{} more)", problems.len() - 1));
    }
    text
}

fn env<'a>(app: &'a App, config: &'a Config, id: &str) -> Env<'a> {
    Env {
        settings: &config.settings,
        options: config.settings.widget_options(id),
        secrets: app.secrets.as_ref(),
        data_dir: &app.data_dir,
        persist: app.persist,
        daemon: app.keeps_running(),
        wake: &app.wake,
    }
}

/// Runs `update` and `render` for every widget with a tile on screen.
/// `force` is Ctrl+R; `full` re-pushes everything (new window or layout).
pub fn pump_widgets(app: &Rc<App>, force: bool, full: bool) {
    let Some(ui) = app.dashboard() else {
        return;
    };
    let Some(layout) = on_screen(app) else {
        return;
    };
    let config = app.config.borrow();
    let mut widgets = app.widgets.borrow_mut();
    for widget in widgets.iter_mut() {
        let spec = widget.spec();
        let tiles: Vec<TileUse> = layout
            .tiles
            .iter()
            .filter(|tile| tile.widget == spec.id)
            .map(|tile| TileUse {
                variant: spec.variant(tile.variant_id()).map_or(&spec.variants[0], |(_, variant)| variant),
                options: &tile.options,
            })
            .collect();
        if tiles.is_empty() || app.recovery.borrow().is_suspended(spec.id) {
            continue;
        }
        let env = env(app, &config, spec.id);
        {
            let _crumb = crumb::enter(Kind::BuiltIn, spec.id, Phase::Update);
            widget.update(&env, &tiles, force);
        }
        let _crumb = crumb::enter(Kind::BuiltIn, spec.id, Phase::Render);
        widget.render(&ui, &env, &tiles, full);
    }
    drop(widgets);
    let effects = {
        let Ok(mut custom) = app.custom.try_borrow_mut() else {
            return;
        };
        if !custom.has_tiles() {
            return;
        }
        let context = crate::custom::runtime::Context {
            widgets_dir: crate::custom::widgets_dir(config.settings.custom_widgets.folder.as_deref(), &app.data_dir),
            approved: &config.settings.custom_widgets.approved,
            secrets: app.secrets.as_ref(),
            options: &config.settings.widgets,
            data_dir: &app.data_dir,
            persist: app.persist,
            hour24: config.settings.clock.hour24,
        };
        let effects = custom.pump(&ui.global::<crate::CustomView>(), &context, force, full);
        let changed = custom.take_changed();
        drop(custom);
        drop(config);
        if changed {
            refresh_custom(app);
        }
        effects
    };
    for effect in effects {
        custom_effect(app, effect);
    }
}

/// What a custom tile asked for that only the host can do.
fn custom_effect(app: &Rc<App>, effect: crate::custom::runtime::Effect) {
    use crate::custom::runtime::Effect;
    match effect {
        Effect::Approve { id, fingerprint } => {
            app.config.borrow_mut().settings.custom_widgets.approved.insert(id.clone(), fingerprint.clone());
            // Never write over a file the user is in the middle of fixing;
            // the approval then lasts until Dwell quits.
            if app.persist && !app.file_invalid.get() && app.settings_path.exists() {
                let written = store::patch(&app.settings_path, |root| {
                    let custom = root.entry("customWidgets").or_insert_with(|| serde_json::json!({}));
                    if !custom.is_object() {
                        *custom = serde_json::json!({});
                    }
                    if let Some(custom) = custom.as_object_mut() {
                        let approved = custom.entry("approved").or_insert_with(|| serde_json::json!({}));
                        if !approved.is_object() {
                            *approved = serde_json::json!({});
                        }
                        if let Some(approved) = approved.as_object_mut() {
                            approved.insert(id, fingerprint.into());
                        }
                    }
                });
                if written.is_ok() {
                    app.settings_stamp.set(store::modified(&app.settings_path));
                }
            }
            pump_widgets(app, false, false);
        }
        Effect::OpenUrl(url) => {
            leave_dashboard_for(app);
            win::open_url(&url);
        }
        Effect::OpenFolder(dir) => {
            leave_dashboard_for(app);
            let _ = std::fs::create_dir_all(&dir);
            win::open_folder(&dir);
        }
    }
}

/// A link clicked in a widget's text. The address comes from task text,
/// which anyone who can add a task to the user's list controls, so only
/// web and mail links are opened: ShellExecute would run anything else.
pub fn open_link(app: &Rc<App>, url: &str) {
    let Some(url) = crate::widgets::todos::markup::allowed_link(url) else {
        return;
    };
    // A test must never put a browser on the screen of whoever is at the
    // machine; it reads what would have opened from this file.
    #[cfg(feature = "test-hooks")]
    {
        use std::io::Write;
        if let Some(log) = std::env::var_os("DWELL_TEST_LINK_LOG") {
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
                let _ = writeln!(file, "{url}");
            }
        }
        let _ = app;
    }
    #[cfg(not(feature = "test-hooks"))]
    {
        leave_dashboard_for(app);
        win::open_url(url);
    }
}

/// The fullscreen dashboard is always on top: anything opened for the user
/// would appear behind it. The `--dev` window is ordinary and stays.
pub fn leave_dashboard_for(app: &Rc<App>) {
    if app.launch.mode != crate::LaunchMode::Dev {
        if let Some(ui) = app.dashboard() {
            ui.invoke_dismiss();
        }
    }
}

/// Runs every widget's `background` for this beat, whether the dashboard
/// is on screen or not, then delivers their alerts and refreshes the tray.
pub fn pulse_widgets(app: &Rc<App>, beat: &Beat) {
    let mut raised = Vec::new();
    {
        let config = app.config.borrow();
        let mut widgets = app.widgets.borrow_mut();
        for widget in widgets.iter_mut() {
            let spec = widget.spec();
            if app.recovery.borrow().is_suspended(spec.id) {
                continue;
            }
            let mut out = Outbox::default();
            let _crumb = crumb::enter(Kind::BuiltIn, spec.id, Phase::Background);
            widget.background(&env(app, &config, spec.id), beat, &mut out);
            raised.extend(out.alerts.into_iter().map(|alert| (spec.id, alert)));
        }
    }
    // Only the daemon speaks up; a --dev window or screensaver session
    // running beside it would double every alert.
    if app.keeps_running() {
        let mut queue = app.alerts.borrow_mut();
        for (widget, alert) in raised {
            queue.push(widget, alert);
        }
    }
    deliver_alerts(app, beat.presence == Presence::Locked);
    tray::sync_widgets(app);
}

fn deliver_alerts(app: &Rc<App>, locked: bool) {
    if app.alerts.borrow().is_empty() {
        return;
    }
    // Our own fullscreen dashboard is not an app to keep quiet for.
    let quiet = !app.visible.get() && {
        let suppress = app.config.borrow().settings.idle.suppress_when_fullscreen;
        match win::interruptible() {
            win::Interruptible::No => true,
            win::Interruptible::FullScreen => suppress,
            win::Interruptible::Yes => suppress && win::foreground_is_fullscreen(),
        }
    };
    let due = app.alerts.borrow_mut().due(alerts::Moment { locked, quiet }, Instant::now());
    for alert in due {
        if alert.show_dashboard && !app.visible.get() {
            crate::show_dashboard(app);
        }
        if let Some(chime) = alert.chime {
            win::play_wav(alerts::wav(chime));
        }
        // On screen, the tile already says it.
        if alert.toast && !app.visible.get() {
            win::tray_notification(&alert.title, &alert.body, alert.chime.is_some());
        }
    }
}

/// A widget's item in the tray menu was chosen.
pub fn tray_action(app: &Rc<App>, widget: &str, id: &str) {
    {
        let config = app.config.borrow();
        // A menu can't open inside a widget call, but never panic over it.
        let Ok(mut widgets) = app.widgets.try_borrow_mut() else {
            return;
        };
        if let Some(target) = widgets.iter_mut().find(|candidate| candidate.spec().id == widget && !app.recovery.borrow().is_suspended(widget)) {
            let _crumb = crumb::enter(Kind::BuiltIn, target.spec().id, Phase::Action);
            target.tray_action(id, &env(app, &config, widget));
        }
    }
    tray::sync_widgets(app);
    if app.visible.get() {
        pump_widgets(app, false, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(id: &str) -> Layout {
        crate::layout::builtins().into_iter().find(|layout| layout.id == id).unwrap()
    }

    #[test]
    fn wide_projection_aligns_rows_without_changing_saved_tiles_or_variants() {
        let settings: Settings = serde_json::from_str(include_str!("../examples/desktop/settings.json")).unwrap();
        let config = Config::validate(settings).unwrap();
        let layout = config.layout(&config.settings.active_layout).unwrap().layout.clone();
        let mut tiles = placements(&layout);
        let screen = crate::fallback::Screen { width: 1366.0, height: 768.0, large_monitor: true };
        assert!(screen.wide_dashboard(&layout));
        assert!(crate::fallback::substitute(&layout, &[], screen).is_none());
        assert!(!crate::fallback::Screen { large_monitor: false, ..screen }.wide_dashboard(&layout));
        align_dashboard(&mut tiles);
        assert_eq!(tiles[0].height, tiles[3].height);
        assert_eq!(tiles[1].y, tiles[2].y);
        assert_eq!(tiles[1].x + tiles[1].width, WIDE.width);
        assert_eq!(tiles[1].y + tiles[1].height, WIDE.height);
        let original = placements(&layout);
        assert_ne!(original[1].y, original[2].y);
        let mut other = layout;
        other.tiles[0].options.insert("variant".into(), "focus".into());
        assert!(!screen.wide_dashboard(&other));
        assert!(!screen.wide_dashboard(&builtin("developer")));
    }

    #[test]
    fn single_widget_layout_is_one_full_size_tile() {
        let tiles = placements(&builtin("console"));
        assert_eq!(tiles.len(), 1);
        let tile = &tiles[0];
        assert_eq!((tile.widget.as_str(), tile.variant), ("time-weather", 1));
        assert_eq!((tile.x, tile.y, tile.width, tile.height), (0.0, 0.0, 604.0, 748.0));
    }

    #[test]
    fn unported_widgets_become_named_placeholders() {
        let tiles = placements(&builtin("everyday"));
        let kinds: Vec<(&str, &str)> = tiles.iter().map(|tile| (tile.widget.as_str(), tile.title.as_str())).collect();
        assert_eq!(kinds, [("time-weather", "Time + weather"), ("calendar", "Calendar"), ("todos", "Todos")]);
        assert_eq!((tiles[1].x, tiles[1].width), (624.0, 508.0));
    }

    #[test]
    fn repeated_widgets_get_their_own_slots() {
        let mut layout = builtin("sidecar");
        let mut second = layout.tiles[0].clone();
        second.col = 13;
        layout.tiles.push(second);
        let slots: Vec<usize> = placements(&layout).iter().map(|tile| tile.slot).collect();
        assert_eq!(slots, [0, 1]);
    }

    #[test]
    fn tray_status_names_the_next_change() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let now = day.and_hms_opt(10, 0, 0).unwrap();
        assert_eq!(status_line("Focus", None, now), "Dwell · Focus");
        assert_eq!(status_line("Focus", day.and_hms_opt(12, 0, 0), now), "Dwell · Focus · next change 12:00");
        let tomorrow = day.succ_opt().unwrap().and_hms_opt(9, 0, 0);
        assert_eq!(status_line("Clock", tomorrow, now), "Dwell · Clock · next change Tue 09:00");
    }

    #[test]
    fn crashed_widgets_get_a_paused_tile_and_the_rest_keep_their_slots() {
        use crate::layout::Tile;
        use crate::recovery::policy::{Quarantine, SafeMode, State};
        let tile = |widget: &str, col| Tile { widget: widget.into(), col, row: 0, cols: 7, rows: 6, options: Default::default() };
        let layout = Layout { id: "x".into(), name: "X".into(), tiles: vec![tile("custom:boom", 0), tile("todos", 7), tile("custom:fine", 14)], fallback: None };
        let mut state = State::default();
        state.quarantined.insert("boom".into(), Quarantine { crashes: 2, since: 0 });
        let (tiles, paused) = pause_crashed(placements(&layout), &state);
        assert_eq!(tiles.iter().map(|tile| (tile.widget.as_str(), tile.slot)).collect::<Vec<_>>(), [("recovery", 0), ("todos", 0), ("custom", 0)]);
        assert_eq!(paused[0].title, "boom crashed Dwell");
        assert!(paused[0].body.contains("twice"));
        assert_eq!((paused[0].action_id, paused[0].key.as_str()), (1, "boom"));

        state.safe = Some(SafeMode { suspended: vec!["todos".into()], ..SafeMode::default() });
        let (tiles, paused) = pause_crashed(placements(&layout), &state);
        assert!(tiles.iter().all(|tile| tile.widget == "recovery"));
        assert_eq!(paused.iter().map(|tile| tile.title.to_string()).collect::<Vec<_>>(), ["boom crashed Dwell", "Todos is paused", "Off in safe mode"]);
        assert_eq!(paused[2].action_id, 3);
    }

    #[test]
    fn banner_lists_problems_and_says_what_happens() {
        assert_eq!(banner(&[], true), "");
        let text = banner(&["a".into(), "b".into(), "c".into(), "d".into(), "e".into()], true);
        assert!(text.starts_with("settings.json: a\nb"));
        assert!(text.contains("(+1 more)"));
        assert!(text.contains("last valid settings"));
    }
}
