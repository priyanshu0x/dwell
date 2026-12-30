//! GNOME's portal can grant the same key to two apps. Read the saved
//! accelerators, never the descriptions (which can still contain a key
//! after the user disabled it).
use crate::hotkey::Chord;
use std::collections::BTreeMap;
use std::process::Command;

const BRIDGE: &str = include_str!("gnome_shortcuts.py");
type Binding = (String, String, String); // GTK accelerator, application ID, action

fn enabled() -> bool {
    !super::headless() && std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|s| s.split(':').any(|d| d.eq_ignore_ascii_case("gnome")))
}

fn bridge() -> Command {
    let mut command = Command::new("/usr/bin/python3");
    command.args(["-I", "-c", BRIDGE]);
    command
}

fn scan() -> Vec<Binding> {
    if !enabled() {
        return Vec::new();
    }
    bridge()
        .output()
        .ok()
        .filter(|r| r.status.success())
        .and_then(|r| serde_json::from_slice(&r.stdout).ok())
        .unwrap_or_default()
}

fn normalize(key: &str) -> Option<String> {
    let mut rest = key;
    let mut text = String::new();
    while let Some(part) = rest.strip_prefix('<') {
        let (name, tail) = part.split_once('>')?;
        text.push_str(match name.to_ascii_lowercase().as_str() {
            "primary" | "ctrl" | "control" => "Ctrl+",
            "alt" | "mod1" => "Alt+",
            "shift" => "Shift+",
            _ => return None,
        });
        rest = tail;
    }
    if rest.contains('+') {
        return None;
    }
    text.push_str(rest);
    Some(Chord::parse(&text).ok()??.label())
}

fn owners(bindings: Vec<Binding>) -> BTreeMap<String, String> {
    let mut result = BTreeMap::<String, String>::new();
    for (key, app, action) in bindings {
        let Some(label) = normalize(&key) else { continue };
        if app == super::XDG_APP_ID {
            continue;
        }
        let name = if app.is_empty() {
            action.as_str()
        } else {
            app.rsplit('.').next().unwrap_or(&app)
        };
        let names = result.entry(label).or_default();
        if !names.is_empty() {
            names.push_str(", ");
        }
        names.push_str(name);
    }
    result
}

pub fn shortcut_owners() -> BTreeMap<String, String> {
    owners(scan())
}

fn pending() -> std::path::PathBuf {
    crate::settings::store::data_dir().join("shortcut-at-install.json")
}

// Snapshot only conflicts that predate this installation. Never consider
// media keys, custom commands or window manager shortcuts for replacement.
pub fn snapshot_install() {
    let file = pending();
    let _ = std::fs::remove_file(&file);
    if !enabled() || !super::wayland_session() {
        return;
    }
    let Some(dir) = file.parent() else { return };
    let Ok(settings) = crate::settings::store::read(&dir.join(crate::settings::store::SETTINGS_FILE)) else {
        return;
    };
    let Ok(Some(chord)) = Chord::parse(&settings.unwrap_or_default().show_shortcut) else {
        return;
    };
    let conflicts = matching(scan(), &chord.label());
    if !conflicts.is_empty() && std::fs::create_dir_all(dir).is_ok() {
        if let Ok(json) = serde_json::to_vec(&conflicts) {
            let _ = std::fs::write(file, json);
        }
    }
}

fn matching(entries: Vec<Binding>, label: &str) -> Vec<Binding> {
    entries
        .into_iter()
        .filter(|(key, app, _)| !app.is_empty() && app != super::XDG_APP_ID && normalize(key).as_deref() == Some(label))
        .collect()
}

fn consume(file: &std::path::Path) -> Vec<Binding> {
    let Ok(data) = std::fs::read(file) else { return vec![] };
    if std::fs::remove_file(file).is_err() {
        return vec![];
    }
    serde_json::from_slice(&data).unwrap_or_default()
}

pub fn first_grant(chord: &Chord, id: &str) {
    if !enabled() {
        return;
    }
    let older = consume(&pending());
    if older.is_empty() {
        return;
    }
    let label = chord.label();
    let current = scan();
    let Some((key, _, _)) = current
        .iter()
        .find(|(key, app, action)| app == super::XDG_APP_ID && action == id && normalize(key).as_deref() == Some(&label))
    else {
        return;
    };
    let approved = (key.clone(), id);
    let mut matches = matching(current, &label);
    matches.retain(|b| older.contains(b));
    let Some(names) = owners(matches.clone()).remove(&label) else { return };
    let text = format!("{names} already uses {label}. Replace that shortcut with Show Dwell? Other shortcuts will stay unchanged.");
    let confirmed = Command::new("/usr/bin/zenity")
        .args([
            "--question",
            "--no-markup",
            "--default-cancel",
            "--title=Dwell shortcut",
            "--ok-label=Replace",
            "--cancel-label=Keep existing",
            "--text",
            &text,
        ])
        .status()
        .is_ok_and(|s| s.success());
    if !confirmed {
        return;
    }
    let Ok(json) = serde_json::to_string(&(matches, approved)) else { return };
    if !bridge().arg(json).status().is_ok_and(|s| s.success()) {
        super::tray_notification(
            "Shortcut conflict",
            "Could not replace the shortcut. Check GNOME Keyboard Settings.",
            true,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_actual_assignments_warn_and_dwell_is_excluded() {
        let found = owners(vec![
            ("<Control><Alt>space".into(), "dwell".into(), "show".into()),
            ("<Alt><Primary>space".into(), "com.anthropic.Claude".into(), "ask".into()),
            ("".into(), "disabled".into(), "Ctrl+Alt+Space".into()),
            ("<Super><Alt>space".into(), "unrelated".into(), "other".into()),
            ("<Shift><Ctrl>d".into(), "".into(), "Custom shortcut".into()),
        ]);
        assert_eq!(found.len(), 2);
        assert_eq!(found["Ctrl+Alt+Space"], "Claude");
        assert_eq!(found["Ctrl+Shift+D"], "Custom shortcut");
    }

    #[test]
    fn installation_is_consumed_once_and_excludes_desktop_and_own_keys() {
        let file = std::env::temp_dir().join(format!("dwell-conflict-test-{}", std::process::id()));
        let bindings = matching(
            vec![
                ("<Control><Alt>space".into(), "".into(), "desktop".into()),
                ("<Control><Alt>space".into(), "dwell".into(), "self".into()),
                ("<Alt><Control>space".into(), "older".into(), "action".into()),
                ("<Alt>d".into(), "other".into(), "unrelated".into()),
            ],
            crate::hotkey::DEFAULT,
        );
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].1, "older");
        std::fs::write(&file, serde_json::to_vec(&bindings).unwrap()).unwrap();
        assert_eq!(consume(&file), bindings);
        assert!(consume(&file).is_empty());
    }
}
