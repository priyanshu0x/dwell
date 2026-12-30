//! Wayland global shortcuts belong to the desktop. Keep a dedicated bus
//! connection alive for the grant, and close it to retire a pending dialog
//! or binding without affecting other Dwell clients.
use crate::hotkey::{Chord, Worker};
use std::collections::HashMap;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const API: &str = "org.freedesktop.portal.GlobalShortcuts";
type Properties = HashMap<String, OwnedValue>;
type Shortcuts = Vec<(String, Properties)>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn trigger(chord: &Chord) -> String {
    let mut value = String::new();
    if chord.ctrl {
        value.push_str("CTRL+");
    }
    if chord.alt {
        value.push_str("ALT+");
    }
    if chord.shift {
        value.push_str("SHIFT+");
    }
    if chord.key.len() == 1 || chord.key == "Space" {
        value.push_str(&chord.key.to_ascii_lowercase());
    } else {
        value.push_str(&chord.key);
    }
    value
}

// Subscribe before the call. A portal with a remembered decision can
// send Response before the method reply reaches this thread.
fn response(signals: &mut MessageIterator, reply: zbus::Message) -> Result<Properties> {
    let path: OwnedObjectPath = reply.body().deserialize()?;
    for signal in signals {
        let signal = signal?;
        let h = signal.header();
        if h.path() != Some(&*path)
            || h.interface().map(|v| v.as_str()) != Some("org.freedesktop.portal.Request")
            || h.member().map(|v| v.as_str()) != Some("Response")
        {
            continue;
        }
        let (code, result): (u32, Properties) = signal.body().deserialize()?;
        if code != 0 {
            return Err("desktop declined the request".into());
        }
        return Ok(result);
    }
    Err("portal disconnected".into())
}

fn label(items: Shortcuts, id: &str) -> Option<String> {
    let (_, mut props) = items.into_iter().find(|(name, _)| name == id)?;
    let description = String::try_from(props.remove("trigger_description")?).ok()?;
    let mut text = description.strip_prefix("Press ").unwrap_or(&description).to_string();
    for (from, to) in [
        ("<Control>", "Ctrl+"),
        ("<Primary>", "Ctrl+"),
        ("<Ctrl>", "Ctrl+"),
        ("<Alt>", "Alt+"),
        ("<Shift>", "Shift+"),
        ("<Super>", "Super+"),
    ] {
        text = text.replace(from, to).replace(&from.to_ascii_lowercase(), to);
    }
    if let Some(prefix) = text.strip_suffix("+space") {
        text = format!("{prefix}+Space");
    }
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

pub fn run(chord: Chord, worker: Worker) -> Result<()> {
    let bus = Connection::session()?;
    let cancel = bus.clone();
    worker.on_stop(move || {
        let _ = cancel.close();
    });
    let empty = Properties::new();
    // A terminal or autostart launch may otherwise inherit the launcher's
    // identity. Older desktops don't implement the host registry.
    let _ = bus.call_method(
        Some(SERVICE),
        PATH,
        Some("org.freedesktop.host.portal.Registry"),
        "Register",
        &(super::XDG_APP_ID, &empty),
    );
    let owner: String = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(SERVICE,),
        )?
        .body()
        .deserialize()?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(owner.as_str())?
        .path_namespace(PATH)?
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &bus, None)?;
    let options = HashMap::from([("session_handle_token", Value::from("dwell"))]);
    let mut result = response(&mut signals, bus.call_method(Some(SERVICE), PATH, Some(API), "CreateSession", &options)?)?;
    let session = result.remove("session_handle").ok_or("missing session handle")?;
    let session = match <&str>::try_from(&session) {
        Ok(path) => OwnedObjectPath::try_from(path.to_string())?,
        Err(_) => OwnedObjectPath::try_from(session)?,
    };

    let preferred = trigger(&chord);
    // Reuse the same ID after a restart. A new preference must not silently
    // restore the previous chord on desktops that remember grants by ID.
    let id = format!("show-{}", preferred.replace('+', "-"));
    let props = HashMap::from([
        ("description", Value::from("Show Dwell")),
        ("preferred_trigger", Value::from(preferred.as_str())),
    ]);
    let shortcuts = vec![(id.as_str(), props)];
    let mut result = response(
        &mut signals,
        bus.call_method(Some(SERVICE), PATH, Some(API), "BindShortcuts", &(&session, shortcuts, "", &empty))?,
    )?;
    let items = Shortcuts::try_from(result.remove("shortcuts").ok_or("missing shortcut list")?)?;
    let granted = label(items, &id).ok_or("no active shortcut")?;
    worker.report(granted);
    super::conflicts::first_grant(&chord, &id);

    for signal in signals {
        let signal = signal?;
        let h = signal.header();
        if h.path() == Some(&*session) && h.member().map(|v| v.as_str()) == Some("Closed") {
            break;
        }
        if h.interface().map(|v| v.as_str()) != Some(API) {
            continue;
        }
        match h.member().map(|v| v.as_str()) {
            Some("Activated") => {
                let (path, name, _, _): (OwnedObjectPath, String, u64, Properties) = signal.body().deserialize()?;
                if path == session && name == id {
                    worker.press();
                }
            }
            Some("ShortcutsChanged") => {
                let (path, items): (OwnedObjectPath, Shortcuts) = signal.body().deserialize()?;
                if path == session {
                    worker.report(label(items, &id).unwrap_or_default());
                }
            }
            _ => {}
        }
    }
    Ok(())
}
