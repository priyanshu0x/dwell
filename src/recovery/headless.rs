//! A dashboard with no window, for tests that must not touch the screen
//! (someone may be using it). Compiled only with `test-hooks`.
//!
//! `DWELL_TEST_HEADLESS=<width>x<height>` makes every Slint window a
//! software-rendered buffer of that many pixels: nothing is created in
//! Windows, so nothing can take the foreground or receive input. The app
//! runs as usual otherwise (same UI code, same partial repaints), and is
//! driven with `invoke key|type|mouse|sweep|snap|size|stats` lines.

use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use slint::{EventLoopError, PhysicalSize, PlatformError};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const ENV: &str = "DWELL_TEST_HEADLESS";

/// A screen redraws at most this often, however fast the pointer moves.
const FRAME: Duration = Duration::from_millis(16);

enum Event {
    Quit,
    Invoke(Box<dyn FnOnce() + Send>),
}

struct Proxy(Mutex<Sender<Event>>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        self.send(Event::Quit)
    }

    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        self.send(Event::Invoke(event))
    }
}

impl Proxy {
    fn send(&self, event: Event) -> Result<(), EventLoopError> {
        let sender = self.0.lock().map_err(|_| EventLoopError::EventLoopTerminated)?;
        sender.send(event).map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

/// Frames drawn, time spent drawing them, and pixels repainted, since the
/// last `invoke stats`.
#[derive(Clone, Copy, Default)]
struct Drawn {
    frames: u32,
    micros: u128,
    pixels: u64,
    largest: u64,
}

thread_local! {
    static DRAWN: Cell<Drawn> = const { Cell::new(Drawn { frames: 0, micros: 0, pixels: 0, largest: 0 }) };
}

/// `invoke stats <file>`: writes the counters and starts them again.
pub fn take_stats(file: &str) {
    let drawn = DRAWN.replace(Drawn::default());
    let text = format!("frames {}\ndraw_ms {:.1}\npixels {}\nlargest_frame_pixels {}\n", drawn.frames, drawn.micros as f64 / 1000.0, drawn.pixels, drawn.largest);
    if !file.is_empty() {
        let _ = std::fs::write(file, text);
    }
}

type Buffer = Vec<PremultipliedRgbaColor>;

struct Headless {
    size: PhysicalSize,
    windows: RefCell<Vec<(Rc<MinimalSoftwareWindow>, Buffer)>>,
    sender: Sender<Event>,
    events: Receiver<Event>,
    started: Instant,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        // As a real window: the buffer keeps the last frame, so only what
        // changed is drawn again.
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        window.set_size(self.size);
        self.windows.borrow_mut().push((window.clone(), Buffer::new()));
        Ok(window)
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let mut last_frame = Instant::now() - FRAME;
        loop {
            slint::platform::update_timers_and_animations();
            while let Ok(event) = self.events.try_recv() {
                match event {
                    Event::Quit => return Ok(()),
                    Event::Invoke(run) => run(),
                }
            }
            let mut wait = slint::platform::duration_until_next_timer_update().unwrap_or(Duration::from_secs(1));
            let since = last_frame.elapsed();
            if since >= FRAME {
                if self.draw() {
                    last_frame = Instant::now();
                }
                if self.animating() {
                    wait = wait.min(FRAME);
                }
            } else {
                wait = wait.min(FRAME - since);
            }
            match self.events.recv_timeout(wait) {
                Ok(Event::Quit) => return Ok(()),
                Ok(Event::Invoke(run)) => run(),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy(Mutex::new(self.sender.clone()))))
    }

    fn duration_since_start(&self) -> Duration {
        self.started.elapsed()
    }
}

impl Headless {
    fn animating(&self) -> bool {
        self.windows.borrow().iter().any(|(window, _)| window.window().has_active_animations())
    }

    fn draw(&self) -> bool {
        // A draw can create a window (a popup): don't hold the list meanwhile.
        let count = self.windows.borrow().len();
        let mut any = false;
        for index in 0..count {
            let (window, mut buffer) = {
                let mut windows = self.windows.borrow_mut();
                (windows[index].0.clone(), std::mem::take(&mut windows[index].1))
            };
            let size = window.size();
            let wanted = (size.width * size.height) as usize;
            if buffer.len() != wanted {
                buffer = vec![PremultipliedRgbaColor::default(); wanted];
                window.request_redraw();
            }
            if wanted > 0 {
                any |= window.draw_if_needed(|renderer| {
                    let began = Instant::now();
                    let region = renderer.render(&mut buffer, size.width as usize);
                    let pixels: u64 = region.iter().map(|(_, size)| size.width as u64 * size.height as u64).sum();
                    let mut drawn = DRAWN.get();
                    drawn.frames += 1;
                    drawn.micros += began.elapsed().as_micros();
                    drawn.pixels += pixels;
                    drawn.largest = drawn.largest.max(pixels);
                    DRAWN.set(drawn);
                });
            }
            self.windows.borrow_mut()[index].1 = buffer;
        }
        any
    }
}

/// Before the first Slint window: makes them all off-screen when the
/// variable asks for it. `Err` when it is set but not `<width>x<height>`.
pub fn install_if_asked() -> Result<bool, String> {
    let Ok(asked) = std::env::var(ENV) else {
        return Ok(false);
    };
    let size = asked.split_once('x').and_then(|(width, height)| Some(PhysicalSize::new(width.trim().parse().ok()?, height.trim().parse().ok()?)));
    let Some(size) = size.filter(|size| size.width >= 64 && size.height >= 64) else {
        return Err(format!("{ENV} must be <width>x<height> in pixels, e.g. 1920x1080"));
    };
    let (sender, events) = channel();
    let platform = Headless { size, windows: RefCell::default(), sender, events, started: Instant::now() };
    slint::platform::set_platform(Box::new(platform)).map_err(|error| format!("couldn't set up the off-screen dashboard: {error}"))?;
    Ok(true)
}
