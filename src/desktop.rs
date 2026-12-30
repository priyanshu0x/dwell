//! Large-monitor presentation. The four widgets keep their live models,
//! actions and stored grid. Only the Playful backgrounds are illustrations.

use crate::{settings::DesktopStyle, Dashboard, Desktop};
use chrono::{Local, Timelike};
use resvg::{tiny_skia, usvg};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

pub fn apply(ui: &Dashboard, wide: bool, style: DesktopStyle) {
    let desktop = ui.global::<Desktop>();
    desktop.set_playful(wide && !style.is_classic());
    update_lighting(ui, style);
}

/// This also runs across sleep and clock changes, independently of
/// weather data and of whether the clock widget is in recovery.
pub fn update_lighting(ui: &Dashboard, style: DesktopStyle) {
    let desktop = ui.global::<Desktop>();
    if desktop.get_playful() {
        let night = style.night(Local::now().hour());
        if desktop.get_night() != night {
            desktop.set_night(night);
        }
    }
}

pub fn wire(ui: &Dashboard) {
    ui.global::<Desktop>()
        .on_artwork(|widget, day, width, height| {
            artwork(widget.as_str(), day, width, height).unwrap_or_default()
        });
}

// A Slint property holds the raster until the palette or display size changes.
// Paint at the resting size. Rebuilding the SVG on each animation frame or
// timer tick is expensive, and scaling a fixed-size bitmap loses thin strokes.
fn artwork(widget: &str, day: bool, width: i32, height: i32) -> Option<Image> {
    let svg: &[u8] = match (widget, day) {
        ("time-weather", true) => include_bytes!("../ui/playful/art/cabin-day.svg"),
        ("time-weather", false) => include_bytes!("../ui/playful/art/cabin-night.svg"),
        ("todos", true) => include_bytes!("../ui/playful/art/tasks-day.svg"),
        ("todos", false) => include_bytes!("../ui/playful/art/tasks-night.svg"),
        ("media", true) => include_bytes!("../ui/playful/art/music-day.svg"),
        ("media", false) => include_bytes!("../ui/playful/art/music-night.svg"),
        ("pomodoro", true) => include_bytes!("../ui/playful/art/timer-day.svg"),
        ("pomodoro", false) => include_bytes!("../ui/playful/art/timer-night.svg"),
        _ => return None,
    };
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let width = width.clamp(1, 4096) as u32;
    let height = height.clamp(1, 4096) as u32;
    let scale = tiny_skia::Transform::from_scale(
        width as f32 / tree.size().width(),
        height as f32 / tree.size().height(),
    );
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let mut pixmap = tiny_skia::PixmapMut::from_bytes(pixels.make_mut_bytes(), width, height)?;
    resvg::render(&tree, scale, &mut pixmap);
    Some(Image::from_rgba8_premultiplied(pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_desktop_panel_paints_at_its_allocated_size() {
        for widget in ["time-weather", "todos", "media", "pomodoro"] {
            for day in [true, false] {
                let image = artwork(widget, day, 401, 235).unwrap();
                let pixels = image.to_rgba8_premultiplied().unwrap();
                assert_eq!((pixels.width(), pixels.height()), (401, 235));
                assert_eq!(pixels.as_slice()[0].a, 0, "{widget} rounded corner");
                assert_eq!(
                    pixels.as_slice()[117 * 401 + 200].a,
                    255,
                    "{widget} surface"
                );
            }
        }
        assert!(artwork("recovery", true, 400, 220).is_none());
    }
}
