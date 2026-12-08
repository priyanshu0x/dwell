//! The settings screen on the dashboard: shows the rows `settings::form`
//! builds, keeps what the user typed, and on Save writes the changed fields
//! to settings.json and the secret store. settings.json stays the source of
//! truth: Dwell reads the file back after writing it, exactly as it does
//! after a hand edit.

use crate::settings::form::{self, Control, Entry, Link, LoginChange, Plan, Row, SecretOp, Target};
use crate::settings::store;
use crate::{host, tray, widgets, win, App, HostApi, SettingRow, SettingsView};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;

const GUIDE_URL: &str = "https://github.com/priyanshu0x/dwell/blob/main/docs/guide.md";
const CHECKING: &str = "CHECKING THE CITY…";

/// The screen while it is open.
pub struct Form {
    rows: Vec<Row>,
    entries: Vec<Entry>,
    model: Rc<VecModel<SettingRow>>,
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
    crate::show_dashboard(app);
    let Some(ui) = app.dashboard() else {
        return;
    };
    let rows = form::rows(&app.config.borrow(), app.secrets.as_ref(), win::start_at_login_enabled());
    let entries: Vec<Entry> = rows.iter().map(Row::entry).collect();
    let shown: Vec<SettingRow> = rows.iter().zip(&entries).map(|(row, entry)| view_row(row, entry, "")).collect();
    let model = Rc::new(VecModel::from(shown));
    let view = ui.global::<SettingsView>();
    view.set_rows(ModelRc::from(model.clone()));
    view.set_error(file_problem(app).into());
    view.set_busy(SharedString::new());
    view.set_open(true);
    app.form_epoch.set(app.form_epoch.get() + 1);
    *app.form.borrow_mut() = Some(Form { rows, entries, model });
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
        "settings.json has a mistake (see the note at the top of the dashboard), so nothing can be saved here until it is fixed. Press OPEN SETTINGS.JSON below, correct it and save the file.".to_string()
    } else {
        String::new()
    }
}

fn view_row(row: &Row, entry: &Entry, error: &str) -> SettingRow {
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
        kind,
        label: row.label.as_str().into(),
        help: row.help.as_str().into(),
        placeholder: row.placeholder.as_str().into(),
        // A secret's field always starts empty.
        value: if kind == 2 { SharedString::new() } else { row.text.as_str().into() },
        choices: ModelRc::new(VecModel::from(choices)),
        selected: entry.selected as i32,
        state: state.into(),
        saved,
        error: error.into(),
    }
}

/// Records what the user did in one row; a fresh edit clears that row's error.
fn change(app: &Rc<App>, index: i32, edit: impl FnOnce(&mut Entry)) {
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
    let shown = view_row(row, entry, "");
    // Text rows are only re-pushed to drop an error: the field keeps what
    // was typed by itself, and pushing on every key would be wasted work.
    let was = form.model.row_data(index);
    if was.as_ref().is_some_and(|was| was.error != "" || was.selected != shown.selected || was.state != shown.state) {
        form.model.set_row_data(index, shown);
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
    close(app);
    // The fullscreen dashboard would cover whatever opens.
    host::leave_dashboard_for(app);
    match link {
        Link::SettingsFile => tray::open_settings(app),
        Link::Layouts => tray::edit_layouts(app),
        Link::Guide => win::open_url(GUIDE_URL),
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

/// Puts each problem next to its row and clears the rest.
fn show_row_errors(app: &Rc<App>, problems: &[(usize, String)]) {
    let form = app.form.borrow();
    let Some(form) = form.as_ref() else {
        return;
    };
    for (index, (row, entry)) in form.rows.iter().zip(&form.entries).enumerate() {
        let error = problems.iter().find(|(at, _)| *at == index).map_or("", |(_, problem)| problem.as_str());
        if form.model.row_data(index).is_some_and(|was| was.error != error) {
            form.model.set_row_data(index, view_row(row, entry, error));
        }
    }
}

fn now() -> chrono::NaiveDateTime {
    use chrono::Timelike;
    let now = chrono::Local::now().naive_local();
    now.with_nanosecond(0).unwrap_or(now)
}

fn save(app: &Rc<App>) {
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
            show_row_errors(app, &[(*row, format!("Windows Credential Manager didn't take it: {error}. Nothing else was saved; press Save to try again."))]);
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
    if let LoginChange::Write(on) = form::login_change(plan.start_at_login, app.persist) {
        let done = win::set_start_at_login(on);
        tray::sync(app);
        if !done {
            // Show the screen as it now is, with what didn't work.
            open(app);
            set_error(app, "Everything else was saved, but Windows didn't let Dwell change Start at login. Try the tray menu's Start at login, or check that a policy isn't blocking it.");
            return;
        }
    }
    close(app);
}
