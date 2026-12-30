//! One dashboard shortcut. The desktop may grant a different key on Wayland.
use crate::{on_ui_thread, show_dashboard, win, App};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub const DEFAULT: &str = "Ctrl+Alt+Space";
pub const INVALID: &str = "Use Ctrl or Alt, optional Shift, and one letter, digit, Space or F1–F12. Leave blank to disable.";

#[derive(Debug, PartialEq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl Chord {
    pub fn parse(input: &str) -> Result<Option<Self>, &'static str> {
        if input.trim().is_empty() {
            return Ok(None);
        }
        let mut c = Self {
            ctrl: false,
            alt: false,
            shift: false,
            key: String::new(),
        };
        for part in input.split('+') {
            match part.trim().to_ascii_uppercase().as_str() {
                "CTRL" if !c.ctrl => c.ctrl = true,
                "ALT" if !c.alt => c.alt = true,
                "SHIFT" if !c.shift => c.shift = true,
                key if c.key.is_empty() => {
                    c.key = match key {
                        "SPACE" => "Space".into(),
                        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => k.into(),
                        k if (1..=12).any(|n| k == format!("F{n}")) => k.into(),
                        _ => return Err(INVALID),
                    }
                }
                _ => return Err(INVALID),
            }
        }
        if !(c.ctrl || c.alt) || c.key.is_empty() {
            return Err(INVALID);
        }
        Ok(Some(c))
    }

    pub fn label(&self) -> String {
        let mut label = String::new();
        if self.ctrl {
            label.push_str("Ctrl+");
        }
        if self.alt {
            label.push_str("Alt+");
        }
        if self.shift {
            label.push_str("Shift+");
        }
        label + self.key.as_str()
    }
}

#[derive(Default)]
pub struct State {
    requested: RefCell<Option<String>>,
    pub active: RefCell<String>,
    generation: Cell<u64>,
    stop: RefCell<Option<Box<dyn FnOnce() + Send>>>,
}

#[derive(Clone, Copy)]
pub struct Worker(u64);

impl Worker {
    fn dispatch(self, action: impl FnOnce(&Rc<App>) + Send + 'static) {
        on_ui_thread(move |app| {
            if app.hotkey.generation.get() == self.0 {
                action(app);
            }
        });
    }

    pub fn press(self) {
        self.dispatch(show_dashboard);
    }

    pub fn report(self, label: String) {
        self.dispatch(move |app| crate::hotkey_result(app, label));
    }

    // The worker can finish starting after a second Save. Retire it too.
    pub fn on_stop(self, stop: impl FnOnce() + Send + 'static) {
        on_ui_thread(move |app| {
            if app.hotkey.generation.get() == self.0 {
                *app.hotkey.stop.borrow_mut() = Some(Box::new(stop));
            } else {
                stop();
            }
        });
    }
}

pub fn sync(app: &Rc<App>) {
    if !app.keeps_running() {
        return;
    }
    let state = &app.hotkey;
    let requested = app.config.borrow().settings.show_shortcut.clone();
    if state.requested.borrow().as_ref() == Some(&requested) {
        return;
    }
    state.requested.replace(Some(requested.clone()));
    let worker = Worker(state.generation.get() + 1);
    state.generation.set(worker.0);
    if let Some(stop) = state.stop.take() {
        stop();
    }
    state.active.borrow_mut().clear();
    if let Some(ui) = app.dashboard() {
        ui.set_show_shortcut("".into());
    }
    let Ok(Some(chord)) = Chord::parse(&requested) else {
        worker.report(String::new());
        return;
    };
    let spawned = std::thread::Builder::new().name("dwell-hotkey".into()).spawn(move || {
        win::hotkey_loop(chord, worker);
        worker.report(String::new());
    });
    if spawned.is_err() {
        worker.report(String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_normalizes() {
        for bad in [
            "A",
            "Shift+Space",
            "Ctrl",
            "Ctrl++A",
            "Alt+Alt+D",
            "Ctrl+AB",
            "Ctrl+F13",
            "Alt+F0",
            "Ctrl+A+B",
        ] {
            assert!(Chord::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Chord::parse(" "), Ok(None));
        for (raw, label) in [
            (" alt + ctrl + space ", DEFAULT),
            ("Ctrl+space", "Ctrl+Space"),
            ("alt+shift+f12", "Alt+Shift+F12"),
            ("ctrl+7", "Ctrl+7"),
        ] {
            assert_eq!(Chord::parse(raw).unwrap().unwrap().label(), label);
        }
    }
}
