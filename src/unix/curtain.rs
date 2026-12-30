//! Plain dark windows on the screens the dashboard is not on.
//!
//! A compositor gives the keyboard to the window opened last and a Wayland
//! program can't ask for it back, so the order matters: a curtain on every
//! screen, then the dashboard, then the curtain under the dashboard goes.

use super::{headless, with_native};
use crate::Curtain;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::event_loop::ActiveEventLoop;
use slint::winit_030::winit::monitor::MonitorHandle;
use slint::winit_030::winit::window::{Fullscreen, Window, WindowId};
use slint::winit_030::{CustomApplicationHandler, EventResult};
use slint::{CloseRequestResponse, ComponentHandle, Timer};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const LOOK_EVERY: Duration = Duration::from_millis(10);
/// Bound discovery of the monitors and removal of the underlying curtain.
const LOOKS: u32 = 50;
/// A disconnected screen may never redraw. Give it at most 80 ms.
const PAINT_LOOKS: u32 = 8;

struct Backdrop {
    screen: MonitorHandle,
    curtain: Curtain,
    painted: bool,
}

thread_local! {
    /// None until the event loop has run once, or for good without winit.
    static MONITORS: RefCell<Option<Vec<MonitorHandle>>> = const { RefCell::new(None) };
    /// The screen the window being created goes to.
    static NEXT_SCREEN: RefCell<Option<MonitorHandle>> = const { RefCell::new(None) };
    static CURTAINS: RefCell<Vec<Backdrop>> = const { RefCell::new(Vec::new()) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    /// Bumped by every show and hide, so a wait from an earlier one stops.
    static ROUND: Cell<u32> = const { Cell::new(0) };
}

struct MonitorWatch;

impl CustomApplicationHandler for MonitorWatch {
    fn window_event(
        &mut self,
        _: &ActiveEventLoop,
        _: WindowId,
        _: Option<&Window>,
        ui: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        if let (Some(ui), WindowEvent::RedrawRequested) = (ui, event) {
            CURTAINS.with(|slot| {
                for backdrop in slot.borrow_mut().iter_mut() {
                    if std::ptr::eq(ui, backdrop.curtain.window()) {
                        backdrop.painted = true;
                    }
                }
            });
        }
        EventResult::Propagate
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) -> EventResult {
        MONITORS.with(|slot| *slot.borrow_mut() = Some(event_loop.available_monitors().collect()));
        EventResult::Propagate
    }
}

/// Call before the first Slint window: only the event loop knows the screens
/// before a window exists, and only its creation can place one unseen.
pub fn watch_screens() {
    if headless() {
        return;
    }
    let selected = slint::BackendSelector::new()
        .with_winit_custom_application_handler(MonitorWatch)
        .with_winit_window_attributes_hook(|attributes| match NEXT_SCREEN.with(|slot| slot.borrow().clone()) {
            Some(screen) => attributes.with_fullscreen(Some(Fullscreen::Borderless(Some(screen)))),
            None => attributes,
        })
        .select();
    WATCHING.set(selected.is_ok());
}

/// Darkens the screens, then calls `open`, which shows the dashboard. With
/// one screen that is straight away.
pub fn darken_other_screens(right_click_hides: bool, on_dismiss: impl Fn() + 'static, open: impl FnOnce() + 'static) {
    clear();
    if !WATCHING.get() {
        return open();
    }
    wait_for_screens(ROUND.get(), LOOKS, right_click_hides, Rc::new(on_dismiss), Box::new(open));
}

/// Takes every curtain away.
pub fn clear() {
    ROUND.set(ROUND.get().wrapping_add(1));
    let curtains = CURTAINS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    for backdrop in curtains {
        let _ = backdrop.curtain.hide();
    }
}

/// `dwell --show` asks for the dashboard before the event loop has started.
fn wait_for_screens(round: u32, looks: u32, right_click_hides: bool, on_dismiss: Rc<dyn Fn()>, open: Box<dyn FnOnce()>) {
    let screens = MONITORS.with(|slot| slot.borrow().clone());
    match screens {
        None if looks > 0 => later(round, move || wait_for_screens(round, looks - 1, right_click_hides, on_dismiss, open)),
        Some(screens) if screens.len() > 1 => {
            let curtains = screens.into_iter().filter_map(|screen| curtain(screen, right_click_hides, on_dismiss.clone())).collect();
            CURTAINS.with(|slot| *slot.borrow_mut() = curtains);
            after_paint(round, PAINT_LOOKS, open);
        }
        _ => open(),
    }
}

fn curtain(screen: MonitorHandle, right_click_hides: bool, on_dismiss: Rc<dyn Fn()>) -> Option<Backdrop> {
    NEXT_SCREEN.with(|slot| *slot.borrow_mut() = Some(screen.clone()));
    let made = Curtain::new().and_then(|curtain| {
        curtain.set_right_click_hides(right_click_hides);
        curtain.on_dismissed({
            let on_dismiss = on_dismiss.clone();
            move || on_dismiss()
        });
        curtain.window().on_close_requested(move || {
            on_dismiss();
            CloseRequestResponse::KeepWindowShown
        });
        curtain.show().map(|()| curtain)
    });
    NEXT_SCREEN.with(|slot| slot.borrow_mut().take());
    made.ok().map(|curtain| Backdrop { screen, curtain, painted: false })
}

// Slint paints after RedrawRequested propagates, before the next timer.
// GNOME can defer reporting the output until another window maps, so
// waiting for that notification here could stall the opening.
fn after_paint(round: u32, looks: u32, open: Box<dyn FnOnce()>) {
    if looks > 0 && CURTAINS.with(|slot| slot.borrow().iter().any(|c| !c.painted)) {
        return later(round, move || after_paint(round, looks - 1, open));
    }
    open();
    uncover_dashboard(round, LOOKS);
}

fn uncover_dashboard(round: u32, looks: u32) {
    match with_native(|window| window.current_monitor()).flatten() {
        Some(here) => {
            let under = CURTAINS.with(|slot| {
                let mut curtains = slot.borrow_mut();
                curtains.iter().position(|c| c.screen == here).map(|at| curtains.remove(at))
            });
            if let Some(backdrop) = under {
                let _ = backdrop.curtain.hide();
            }
        }
        None if looks > 0 => later(round, move || uncover_dashboard(round, looks - 1)),
        None => {}
    }
}

fn later(round: u32, act: impl FnOnce() + 'static) {
    Timer::single_shot(LOOK_EVERY, move || {
        if ROUND.get() == round {
            act();
        }
    });
}
