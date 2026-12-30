//! The settings screen on the dashboard: shows the rows `settings::form`
//! builds, keeps what the user typed, and on Save writes the changed fields
//! to settings.json and the secret store. settings.json stays the source of
//! truth: Dwell reads the file back after writing it, exactly as it does
//! after a hand edit.

use crate::settings::form::{self, Control, CustomSection, Entry, Link, LoginChange, Plan, Row, SecretOp, Target};
use crate::settings::store;
use crate::{host, tray, widgets, win, App, HostApi, SettingRow, SettingTab, SettingsView};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;

const GUIDE_URL: &str = "https://github.com/priyanshu0x/dwell/blob/main/docs/guide.md";
const CHECKING: &str = "CHECKING THE CITY…";

/// The screen while it is open.
pub struct Form {
    rows: Vec<Row>,
    shortcut_owners: std::collections::BTreeMap<String, String>,
    entries: Vec<Entry>,
    /// What is wrong with each row; "" when fine. Kept here so a problem
    /// on another tab is still there when the user gets to it.
    errors: Vec<String>,
    tab: usize,
    /// The section a tile's gear asked for, drawn highlighted.
    highlight: String,
    /// The tab's rows: the model's row `n` is `rows[shown[n]]`.
    shown: Vec<usize>,
    model: Rc<VecModel<SettingRow>>,
}

impl Form {
    fn view(&self, index: usize) -> SettingRow {
        let mut view = view_row(index, &self.rows[index], &self.entries[index], &self.errors[index], &self.highlight);
        if self.rows[index].target == Target::ShowShortcut {
            if let Ok(Some(chord)) = crate::hotkey::Chord::parse(&self.entries[index].text) {
                if let Some(owner) = self.shortcut_owners.get(&chord.label()) {
                    view.warning = format!("Already assigned to {owner}. Choose another key or free it in Keyboard Settings.").into();
                }
            }
        }
        view
    }

    /// Fills the model with one tab's rows.
    fn show_tab(&mut self, tab: usize) {
        self.tab = tab.min(form::TABS.len() - 1);
        self.shown = (0..self.rows.len()).filter(|index| self.rows[*index].tab == self.tab).collect();
        self.model.set_vec(self.shown.iter().map(|index| self.view(*index)).collect::<Vec<_>>());
    }

    fn tabs(&self) -> Vec<SettingTab> {
        form::TABS
            .iter()
            .enumerate()
            .map(|(tab, label)| SettingTab { label: (*label).into(), error: self.rows.iter().zip(&self.errors).any(|(row, error)| row.tab == tab && !error.is_empty()) })
            .collect()
    }
}

fn push_tabs(app: &Rc<App>) {
    let (Some(ui), form) = (app.dashboard(), app.form.borrow()) else {
        return;
    };
    let Some(form) = form.as_ref() else {
        return;
    };
    let view = ui.global::<SettingsView>();
    view.set_tabs(ModelRc::new(VecModel::from(form.tabs())));
    view.set_tab(form.tab as i32);
}

pub fn show_tab(app: &Rc<App>, tab: usize) {
    if let Some(form) = app.form.borrow_mut().as_mut() {
        form.show_tab(tab);
    }
    push_tabs(app);
}

pub fn wire(app: &Rc<App>, ui: &crate::Dashboard) {
    let view = ui.global::<SettingsView>();
    let weak = || Rc::downgrade(app);
    let opener = || {
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                open(&app);
            }
        }
    };
    view.on_request(opener());
    ui.global::<HostApi>().on_settings(opener());
    ui.global::<HostApi>().on_widget_settings({
        let app = weak();
        move |section| {
            if let Some(app) = app.upgrade() {
                open_at(&app, &section);
            }
        }
    });
    view.on_show_tab({
        let app = weak();
        move |tab| {
            if let Some(app) = app.upgrade() {
                show_tab(&app, tab.max(0) as usize);
            }
        }
    });
    view.on_edit({
        let app = weak();
        move |index, text| {
            if let Some(app) = app.upgrade() {
                change(&app, index, |entry| entry.text = text.to_string());
            }
        }
    });
    view.on_pick({
        let app = weak();
        move |index, choice| {
            if let Some(app) = app.upgrade() {
                change(&app, index, |entry| entry.selected = choice.max(0) as usize);
            }
        }
    });
    view.on_clear({
        let app = weak();
        move |index| {
            if let Some(app) = app.upgrade() {
                change(&app, index, |entry| entry.clear = !entry.clear);
            }
        }
    });
    view.on_press({
        let app = weak();
        move |index| {
            if let Some(app) = app.upgrade() {
                press(&app, index);
            }
        }
    });
    view.on_save({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                save(&app);
            }
        }
    });
    view.on_close({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                close(&app);
            }
        }
    });
}

/// Opens the screen (and the dashboard under it) on the current settings.
pub fn open(app: &Rc<App>) {
    open_at(app, "");
}

/// Opens the screen on one widget's section, highlighted: a widget id or a
/// custom widget's layout id. Anything the screen has no section for opens
/// the Widgets tab as it is.
pub fn open_at(app: &Rc<App>, section: &str) {
    crate::show_dashboard(app);
    crate::layout_ui::leave(app);
    let Some(ui) = app.dashboard() else {
        return;
    };
    let custom: Vec<CustomSection> = app
        .custom
        .borrow()
        .installed()
        .iter()
        .filter_map(|installed| installed.manifest.as_ref())
        .map(|manifest| CustomSection {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            secrets: manifest.secrets.iter().map(|secret| (secret.name.clone(), secret.description.clone())).collect(),
        })
        .collect();
    let mut rows = form::rows(&app.config.borrow(), app.secrets.as_ref(), win::start_at_login_enabled(), &custom);
    if let Some(row) = rows.iter_mut().find(|row| row.target == Target::ShowShortcut) {
        let active = app.hotkey.active.borrow();
        if !active.is_empty() {
            row.help = format!("Active now — {active}. {}", row.help);
        } else if app.keeps_running() && !row.text.trim().is_empty() {
            row.help = format!("No active shortcut. {}", row.help);
        }
    }
    let entries: Vec<Entry> = rows.iter().map(Row::entry).collect();
    let highlight = if rows.iter().any(|row| !section.is_empty() && row.anchor == section) { section.to_string() } else { String::new() };
    let tab = if section.is_empty() { form::TAB_GENERAL } else { form::TAB_WIDGETS };
    let model = Rc::new(VecModel::default());
    let mut form = Form { shortcut_owners: Default::default(), errors: vec![String::new(); rows.len()], rows, entries, tab, highlight, shown: Vec::new(), model: model.clone() };
    form.show_tab(tab);
    let view = ui.global::<SettingsView>();
    view.set_rows(ModelRc::from(model));
    view.set_error(file_problem(app).into());
    view.set_busy(SharedString::new());
    app.form_epoch.set(app.form_epoch.get() + 1);
    *app.form.borrow_mut() = Some(form);
    push_tabs(app);
    view.set_open(true);
    #[cfg(not(windows))]
    {
        let epoch = app.form_epoch.get();
        let _ = std::thread::Builder::new().name("shortcut-check".into()).spawn(move || {
            let owners = win::shortcut_owners();
            crate::on_ui_thread(move |app| {
                if app.form_epoch.get() != epoch { return; }
                let mut current = app.form.borrow_mut();
                let Some(form) = current.as_mut() else { return };
                form.shortcut_owners = owners;
                if let Some(at) = form.shown.iter().position(|&i| form.rows[i].target == Target::ShowShortcut) {
                    form.model.set_row_data(at, form.view(form.shown[at]));
                }
            });
        });
    }
}

pub fn close(app: &Rc<App>) {
    // A city lookup still under way must not save into a closed screen.
    app.form_epoch.set(app.form_epoch.get() + 1);
    if app.form.borrow_mut().take().is_none() {
        return;
    }
    if let Some(ui) = app.dashboard() {
        ui.global::<SettingsView>().set_open(false);
        ui.invoke_focus_keys();
    }
}

/// The screen can't write over a file the user is in the middle of fixing.
fn file_problem(app: &App) -> String {
    if app.persist && app.file_invalid.get() {
        "settings.json has a mistake (see the note at the top of the dashboard), so nothing can be saved here until it is fixed. Press OPEN SETTINGS.JSON on the General tab, correct it and save the file.".to_string()
    } else {
        String::new()
    }
}

fn view_row(index: usize, row: &Row, entry: &Entry, error: &str, highlight: &str) -> SettingRow {
    let (kind, choices, state, saved) = match &row.control {
        Control::Section => (0, Vec::new(), "", false),
        Control::Text => (1, Vec::new(), "", false),
        Control::Secret { saved } => {
            let state = match (saved, entry.clear) {
                (true, true) => "WILL BE REMOVED",
                (true, false) => "SAVED",
                (false, _) => "NOT SET",
            };
            (2, Vec::new(), state, *saved)
        }
        Control::Choice(options) => (3, options.iter().map(|(_, label)| SharedString::from(label.as_str())).collect(), "", false),
        Control::Link => (4, Vec::new(), "", false),
    };
    SettingRow {
        id: index as i32,
        kind,
        label: row.label.as_str().into(),
        help: row.help.as_str().into(),
        placeholder: row.placeholder.as_str().into(),
        // What was typed since the screen opened, so a visit to another tab
        // doesn't lose it. For a secret that is only ever what the user
        // just typed: the stored value never comes here.
        value: entry.text.as_str().into(),
        choices: ModelRc::new(VecModel::from(choices)),
        selected: entry.selected as i32,
        state: state.into(),
        saved,
        error: error.into(),
        warning: SharedString::new(),
        highlight: !highlight.is_empty() && row.anchor == highlight,
    }
}

/// Records what the user did in one row; a fresh edit clears that row's error.
fn change(app: &Rc<App>, index: i32, edit: impl FnOnce(&mut Entry)) {
    let had_error = {
        let mut form = app.form.borrow_mut();
        let Some(form) = form.as_mut() else {
            return;
        };
        let index = index.max(0) as usize;
        let (Some(row), Some(entry)) = (form.rows.get(index), form.entries.get_mut(index)) else {
            return;
        };
        edit(entry);
        if let Control::Choice(options) = &row.control {
            entry.selected = entry.selected.min(options.len().saturating_sub(1));
        }
        let had_error = !std::mem::take(&mut form.errors[index]).is_empty();
        let shown = form.view(index);
        // Text rows are only re-pushed to drop an error: the field keeps what
        // was typed by itself, and pushing on every key would be wasted work.
        if let Some(at) = form.shown.iter().position(|shown| *shown == index) {
            let was = form.model.row_data(at);
            if was.as_ref().is_some_and(|was| was.error != "" || was.selected != shown.selected || was.state != shown.state || was.warning != shown.warning) {
                form.model.set_row_data(at, shown);
            }
        }
        had_error
    };
    if had_error {
        // The tab's mark goes with its last problem.
        push_tabs(app);
    }
}

fn press(app: &Rc<App>, index: i32) {
    let link = {
        let form = app.form.borrow();
        match form.as_ref().and_then(|form| form.rows.get(index.max(0) as usize)).map(|row| &row.target) {
            Some(Target::Link(link)) => *link,
            _ => return,
        }
    };
    // The answer comes back onto this screen, so it stays open.
    if link == Link::CheckUpdates {
        let prerelease = app.config.borrow().settings.updates.prerelease;
        app.updater.borrow_mut().check_now(true, prerelease);
        tray::sync_update(app);
        sync_update_row(app);
        return;
    }
    close(app);
    // The picker and the grid editor draw on the dashboard, which
    // therefore stays.
    if link == Link::ChooseLayout {
        host::open_layout_picker(app);
        return;
    }
    if link == Link::ArrangeTiles {
        let shown = app.shown_layout.borrow().clone();
        crate::layout_ui::edit(app, &shown);
        return;
    }
    // The fullscreen dashboard would cover whatever opens.
    host::leave_dashboard_for(app);
    match link {
        Link::ChooseLayout | Link::ArrangeTiles | Link::CheckUpdates => {}
        Link::SettingsFile => tray::open_settings(app),
        Link::Layouts => tray::edit_layouts(app),
        Link::Guide => win::open_url(GUIDE_URL),
        Link::Privacy => win::open_url(crate::PRIVACY_URL),
        Link::StoreUpdates => win::open_url(crate::STORE_UPDATES),
    }
}

/// Puts what the updater is doing under "Check now". Called after every
/// updater tick; cheap when the screen is closed or nothing changed.
pub fn sync_update_row(app: &Rc<App>) {
    let mut form = app.form.borrow_mut();
    let Some(form) = form.as_mut() else {
        return;
    };
    let Some(index) = form.rows.iter().position(|row| row.target == Target::Link(Link::CheckUpdates)) else {
        return;
    };
    let line = app.updater.borrow().status_line();
    let help = if line.is_empty() { form::check_updates_help() } else { line };
    if form.rows[index].help != help {
        form.rows[index].help = help;
        if let Some(at) = form.shown.iter().position(|shown| *shown == index) {
            form.model.set_row_data(at, form.view(index));
        }
    }
}

fn set_busy(app: &Rc<App>, text: &str) {
    if let Some(ui) = app.dashboard() {
        ui.global::<SettingsView>().set_busy(text.into());
    }
}

fn set_error(app: &Rc<App>, text: &str) {
    if let Some(ui) = app.dashboard() {
        ui.global::<SettingsView>().set_error(text.into());
    }
}

/// Puts each problem next to its row and clears the rest. When the tab on
/// screen has none of them, moves to the first tab that does, so "fix the
/// marked field" always has a marked field in view.
fn show_row_errors(app: &Rc<App>, problems: &[(usize, String)]) {
    {
        let mut form = app.form.borrow_mut();
        let Some(form) = form.as_mut() else {
            return;
        };
        for (index, error) in form.errors.iter_mut().enumerate() {
            *error = problems.iter().find(|(at, _)| *at == index).map_or_else(String::new, |(_, problem)| problem.clone());
        }
        let tab_of_first = problems.iter().map(|(at, _)| form.rows[*at].tab).min();
        match tab_of_first {
            Some(tab) if !problems.iter().any(|(at, _)| form.rows[*at].tab == form.tab) => form.show_tab(tab),
            _ => {
                for (at, index) in form.shown.clone().into_iter().enumerate() {
                    if form.model.row_data(at).is_some_and(|was| was.error != form.errors[index]) {
                        form.model.set_row_data(at, form.view(index));
                    }
                }
            }
        }
    }
    push_tabs(app);
}

fn now() -> chrono::NaiveDateTime {
    use chrono::Timelike;
    let now = chrono::Local::now().naive_local();
    now.with_nanosecond(0).unwrap_or(now)
}

pub fn save(app: &Rc<App>) {
    let Some(ui) = app.dashboard() else {
        return;
    };
    // Already waiting for the city lookup; its answer finishes this save.
    if ui.global::<SettingsView>().get_busy() != "" {
        return;
    }
    let planned = {
        let form = app.form.borrow();
        let Some(form) = form.as_ref() else {
            return;
        };
        form::plan(&form.rows, &form.entries, &app.config.borrow(), now())
    };
    let plan = match planned {
        Ok(plan) => plan,
        Err(problems) => {
            show_row_errors(app, &problems);
            set_error(app, "Nothing was saved yet: fix the marked field and press Save again.");
            return;
        }
    };
    show_row_errors(app, &[]);
    if plan.is_empty() {
        close(app);
        return;
    }
    let blocked = file_problem(app);
    if !blocked.is_empty() && !plan.edits.is_empty() {
        set_error(app, &blocked);
        return;
    }
    if let Err(problems) = form::preview(&app.config.borrow(), &plan.edits) {
        set_error(app, &format!("Nothing was saved: {}", problems.join("; ")));
        return;
    }
    set_error(app, "");
    let Some((row, city)) = plan.city.clone() else {
        commit(app, plan);
        return;
    };
    // The place search needs the network; never on the UI thread.
    set_busy(app, CHECKING);
    let epoch = app.form_epoch.get();
    std::thread::spawn(move || {
        let found = widgets::time_weather::knows_city(&city);
        crate::on_ui_thread(move |app| {
            if app.form_epoch.get() != epoch {
                return;
            }
            set_busy(app, "");
            match found {
                Err(Some(problem)) => {
                    show_row_errors(app, &[(row, format!("{problem}. Check the spelling, try a larger town nearby, or add the country: \"Springfield, US\"."))]);
                    set_error(app, "Nothing was saved yet: fix the marked field and press Save again.");
                }
                // Found, or it couldn't be asked (offline): the weather tile
                // says so later if the name turns out wrong.
                Ok(()) | Err(None) => commit(app, plan),
            }
        });
    });
}

fn commit(app: &Rc<App>, plan: Plan) {
    for (row, op) in &plan.secrets {
        let stored = match op {
            SecretOp::Set { id, value } => app.secrets.set(id, value),
            SecretOp::Delete { id } => app.secrets.delete(id),
        };
        if let Err(error) = stored {
            show_row_errors(app, &[(*row, format!("{} didn't take it: {error}. Nothing else was saved; press Save to try again.", crate::secrets::STORE))]);
            return;
        }
    }
    if !plan.edits.is_empty() {
        if app.persist {
            let written = if app.settings_path.exists() { Ok(()) } else { store::write_new(&app.settings_path, &app.config.borrow().settings) }
                .and_then(|()| store::patch(&app.settings_path, |root| form::apply(root, &plan.edits)));
            if let Err(error) = written {
                set_error(app, &format!("Couldn't write settings.json: {error}. Check that the file isn't read-only or open in a program that locks it, then press Save again."));
                return;
            }
            host::settings_written(app);
        } else {
            // `--dev` keeps everything in memory.
            let previewed = form::preview(&app.config.borrow(), &plan.edits);
            if let Ok(config) = previewed {
                host::adopt(app, config);
            }
        }
    }
    host::secrets_changed(app, &plan.resecreted);
    if plan.custom_secrets && app.visible.get() {
        // Custom widgets read their secrets when they next fetch.
        host::pump_widgets(app, true, false);
    }
    if let LoginChange::Write(on) = form::login_change(plan.start_at_login, app.persist) {
        let done = win::set_start_at_login(on);
        tray::sync(app);
        if !done {
            // Show the screen as it now is, with what didn't work.
            open(app);
            let system = if cfg!(windows) { "Windows" } else { "the system" };
            set_error(app, &format!("Everything else was saved, but {system} didn't let Dwell change Start at login. Try the tray menu's Start at login, or check that a policy isn't blocking it."));
            return;
        }
    }
    close(app);
}
