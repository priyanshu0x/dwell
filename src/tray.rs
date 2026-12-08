//! The tray icon and its menu: show, widget items (pomodoro), the Layout
//! submenu, editing layouts, the settings screen, settings.json and its
//! problems, start at login, about, quit.

use crate::widgets::{Badge, TrayPart};
use crate::{host, settings::store, win, App, Tray, TrayLayout, TrayWidgetItem};
use slint::{ModelRc, VecModel};
use std::rc::Rc;

pub fn install(app: &Rc<App>) -> Result<(), slint::PlatformError> {
    let tray = Tray::new()?;
    let weak = || Rc::downgrade(app);

    tray.on_show({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                crate::show_dashboard(&app);
            }
        }
    });
    tray.on_set_layout({
        let app = weak();
        move |id| {
            if let Some(app) = app.upgrade() {
                host::choose_layout(&app, &id);
                // The click toggled the item's own checkmark; restore truth.
                sync(&app);
            }
        }
    });
    tray.on_edit_layouts({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                edit_layouts(&app);
            }
        }
    });
    tray.on_choose_layout({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                crate::layout_ui::open_picker(&app);
            }
        }
    });
    tray.on_arrange_layout({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                let shown = app.shown_layout.borrow().clone();
                crate::layout_ui::edit(&app, &shown);
            }
        }
    });
    tray.on_settings({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                crate::settings_ui::open(&app);
            }
        }
    });
    tray.on_open_settings({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                open_settings(&app);
            }
        }
    });
    tray.on_open_widgets_folder({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                let dir = crate::custom::widgets_dir(app.config.borrow().settings.custom_widgets.folder.as_deref(), &app.data_dir);
                if app.persist {
                    let _ = std::fs::create_dir_all(&dir);
                }
                win::open_folder(&dir);
            }
        }
    });
    tray.on_toggle_start_at_login({
        let app = weak();
        move || {
            win::set_start_at_login(!win::start_at_login_enabled());
            if let Some(app) = app.upgrade() {
                sync(&app);
            }
        }
    });
    tray.on_widget_action({
        let app = weak();
        move |widget, id| {
            if let Some(app) = app.upgrade() {
                host::tray_action(&app, &widget, &id);
            }
        }
    });
    tray.on_about({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                win::show_about(&app.settings_path, app.hotkey_ok.get());
            }
        }
    });
    tray.on_check_updates({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                let prerelease = app.config.borrow().settings.updates.prerelease;
                app.updater.borrow_mut().check_now(true, prerelease);
                sync(&app);
            }
        }
    });
    tray.on_update({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                app.updater.borrow_mut().request();
                sync(&app);
            }
        }
    });
    tray.on_leave_safe_mode({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                crate::leave_safe_mode(&app);
            }
        }
    });
    tray.on_open_crash_log({
        let app = weak();
        move || {
            if let Some(app) = app.upgrade() {
                host::open_crash_log(&app);
            }
        }
    });
    tray.on_quit(|| {
        // Whatever the exit code turns out to be, the supervisor must not
        // restart a deliberate quit.
        crate::recovery::crumb::quitting();
        let _ = slint::quit_event_loop();
    });

    *app.tray.borrow_mut() = Some(tray);
    sync(app);
    Ok(())
}

/// Menu state always reflects real state: the layout on screen, the
/// settings problems and the actual registry entry.
pub fn sync(app: &Rc<App>) {
    let tray = app.tray.borrow();
    let Some(tray) = tray.as_ref() else {
        return;
    };
    let shown = app.shown_layout.borrow();
    let layouts: Vec<TrayLayout> = app
        .config
        .borrow()
        .layouts
        .iter()
        .map(|entry| TrayLayout {
            id: entry.layout.id.as_str().into(),
            name: entry.layout.name.as_str().into(),
            active: entry.layout.id == *shown,
        })
        .collect();
    tray.set_layouts(ModelRc::new(VecModel::from(layouts)));
    tray.set_status(host::tray_status(app).into());
    tray.set_problem(host::tray_problem(app).into());
    tray.set_start_at_login(win::start_at_login_enabled());
    tray.set_show_title(if app.hotkey_ok.get() { "Show now (Ctrl+Alt+Space)" } else { "Show now" }.into());
    tray.set_safe_mode(app.recovery.borrow().in_safe_mode());
    tray.set_crash_log(crate::recovery::log::path(&app.data_dir).exists());
    push_update(tray, app);
    push_widget_parts(tray, &app.tray_parts.borrow());
}

/// The update item and tooltip; cheap when unchanged, so it runs every beat.
pub fn sync_update(app: &Rc<App>) {
    let tray = app.tray.borrow();
    let Some(tray) = tray.as_ref() else {
        return;
    };
    let before = tray.get_update_item();
    push_update(tray, app);
    if tray.get_update_item() != before {
        tray.set_status(host::tray_status(app).into());
    }
}

fn push_update(tray: &Tray, app: &Rc<App>) {
    let (title, enabled) = app.updater.borrow().tray_item();
    if tray.get_update_item() != title.as_str() {
        tray.set_update_item(title.into());
    }
    if tray.get_update_enabled() != enabled {
        tray.set_update_enabled(enabled);
    }
}

/// Picks up widgets' tray changes. Cheap when nothing changed, so it runs
/// every beat; the menu is only rebuilt when an item changed.
pub fn sync_widgets(app: &Rc<App>) {
    let parts: Vec<(&'static str, TrayPart)> =
        app.widgets.borrow().iter().filter_map(|widget| widget.tray().map(|part| (widget.spec().id, part))).collect();
    if *app.tray_parts.borrow() == parts {
        return;
    }
    *app.tray_parts.borrow_mut() = parts;
    let tray = app.tray.borrow();
    let Some(tray) = tray.as_ref() else {
        return;
    };
    tray.set_status(host::tray_status(app).into());
    push_widget_parts(tray, &app.tray_parts.borrow());
}

fn push_widget_parts(tray: &Tray, parts: &[(&'static str, TrayPart)]) {
    let items: Vec<TrayWidgetItem> = parts
        .iter()
        .flat_map(|(widget, part)| {
            part.items.iter().map(move |item| TrayWidgetItem {
                widget: (*widget).into(),
                id: item.id.into(),
                title: item.title.as_str().into(),
                enabled: item.enabled,
            })
        })
        .collect();
    let changed = {
        use slint::Model;
        let current = tray.get_widget_items();
        current.row_count() != items.len() || current.iter().zip(&items).any(|(old, new)| old != *new)
    };
    if changed {
        tray.set_widget_items(ModelRc::new(VecModel::from(items)));
    }
    let badge = parts.iter().map(|(_, part)| part.badge).max().unwrap_or(Badge::None);
    tray.set_badge(match badge {
        Badge::None => 0,
        Badge::Active => 1,
        Badge::Attention => 2,
    });
}

/// Opens settings.json, writing the defaults first if it was deleted, so
/// the editor never opens on nothing.
pub fn open_settings(app: &Rc<App>) {
    if app.persist && !app.settings_path.exists() {
        let _ = store::write_new(&app.settings_path, &app.config.borrow().settings);
    }
    win::open_in_editor(&app.settings_path);
}

/// Makes the layout on screen editable and opens settings.json. A built-in
/// is copied into the file first (same id, so the copy replaces it;
/// deleting the copy restores the original).
pub fn edit_layouts(app: &Rc<App>) {
    if !app.persist {
        return;
    }
    if !app.settings_path.exists() {
        let _ = store::write_new(&app.settings_path, &app.config.borrow().settings);
    }
    if !app.file_invalid.get() {
        if let Some(layout) = host::shown_entry_needs_copy(app) {
            let copied = store::patch(&app.settings_path, |root| {
                let layouts = root.entry("layouts").or_insert_with(|| serde_json::Value::Array(Vec::new()));
                if let (Some(list), Ok(value)) = (layouts.as_array_mut(), serde_json::to_value(&layout)) {
                    list.push(value);
                }
            });
            if copied.is_ok() {
                host::reload_settings_if_changed(app);
            }
        }
    }
    win::open_in_editor(&app.settings_path);
}
