//! Small screens get a simpler layout, not a smaller one.
//!
//! The rule: when the chosen layout can't be drawn at `LEGIBLE` scale or
//! more on the screen the dashboard is on, Dwell shows the layout its
//! `"fallback"` names (following that layout's own fallback in turn) if one
//! fits, otherwise the chosen layout's first tile alone. The choice is made
//! afresh for every screen and window size and is never written to
//! settings: the chosen layout comes back as soon as it fits again.

use crate::layout::{Entry, Layout};
use crate::stage::{self, Canvas};

/// The smallest stage scale (in effective pixels) at which the smallest
/// design text, 9.5 px, still reads (~7 effective px).
pub const LEGIBLE: f32 = 0.75;

/// A screen (or dev window) in Windows effective pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub width: f32,
    pub height: f32,
    pub large_monitor: bool,
}

impl Screen {
    /// Recognise the dashboard by its two stacked columns, independent of
    /// its saved name, tile order and grid origin. Other variants keep
    /// their own presentation.
    pub fn wide_dashboard(self, layout: &Layout) -> bool {
        if !self.large_monitor || layout.tiles.len() != 4 {
            return false;
        }
        let find = |name: &str, variant: &str| layout.tiles.iter().find(|tile| {
            tile.widget == name && tile.variant_id().is_none_or(|id| id == variant)
        });
        let (Some(clock), Some(media), Some(todos), Some(timer)) =
            (find("time-weather", "sidecar"), find("media", "card"), find("todos", "list"), find("pomodoro", "timer"))
        else { return false };
        clock.col == media.col && clock.cols == media.cols && clock.row + clock.rows == media.row
            && todos.col == timer.col && todos.cols == timer.cols && todos.row + todos.rows == timer.row
            && clock.row == todos.row && clock.col + clock.cols == todos.col
            && media.row + media.rows == timer.row + timer.rows
    }
}

pub fn scale_on(layout: &Layout, screen: Screen) -> f32 {
    let rect = layout.canvas();
    stage::effective_scale(screen.width, screen.height, Canvas { width: rect.width, height: rect.height })
}

pub fn fits(layout: &Layout, screen: Screen) -> bool {
    // A hair of tolerance so a layout exactly at the floor isn't swapped
    // back and forth by rounding.
    // The desktop arrangement has its own larger type and compact metrics.
    screen.wide_dashboard(layout) || scale_on(layout, screen) >= LEGIBLE - 0.002
}

/// What to show instead of `chosen` on `screen`; `None` when it fits.
pub fn substitute(chosen: &Layout, catalog: &[Entry], screen: Screen) -> Option<Layout> {
    if chosen.tiles.len() <= 1 || fits(chosen, screen) {
        return None;
    }
    let mut seen = vec![chosen.id.as_str()];
    let mut next = chosen.fallback.as_deref();
    while let Some(id) = next {
        if seen.contains(&id) {
            break;
        }
        seen.push(id);
        let Some(entry) = catalog.iter().find(|entry| entry.layout.id == id) else {
            break;
        };
        if fits(&entry.layout, screen) {
            return Some(entry.layout.clone());
        }
        next = entry.layout.fallback.as_deref();
    }
    Some(first_tile(chosen))
}

/// The layout's first tile on its own, at the grid origin.
fn first_tile(layout: &Layout) -> Layout {
    let mut tile = layout.tiles[0].clone();
    tile.col = 0;
    tile.row = 0;
    Layout { id: layout.id.clone(), name: layout.name.clone(), tiles: vec![tile], fallback: None }
}

/// The quiet line under the stage saying what happened.
pub fn note(chosen: &Layout, shown: &Layout) -> String {
    let text = if shown.id == chosen.id {
        format!("{} needs a larger screen · showing its first tile", chosen.name)
    } else {
        format!("{} needs a larger screen · showing {}", chosen.name, shown.name)
    };
    text.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{builtins, catalog, Tile};
    use crate::stage::tests::DISPLAYS;
    use serde_json::json;

    fn screen(width: f32, height: f32, scale: f32) -> Screen {
        Screen { width: width / scale, height: height / scale, large_monitor: false }
    }

    fn tile(widget: &str, col: u32, row: u32, cols: u32, rows: u32) -> Tile {
        Tile { widget: widget.into(), col, row, cols, rows, options: serde_json::Map::new() }
    }

    #[test]
    fn every_builtin_is_drawn_legibly_on_every_display() {
        let entries = catalog(&[]);
        let mut replaced = Vec::new();
        for layout in builtins() {
            for display in &DISPLAYS {
                let on = screen(display.width, display.height, display.scale);
                let drawn = substitute(&layout, &entries, on);
                let shown = drawn.as_ref().unwrap_or(&layout);
                let effective = scale_on(shown, on);
                assert!(effective >= LEGIBLE, "{} on {}: {effective}", layout.id, display.name);
                if drawn.is_some() {
                    replaced.push((layout.id.clone(), display.name));
                }
            }
        }
        // Only the 10" portrait tablet is too small for the three-tile layouts.
        let portrait = "10\" portrait 800x1280 @100%";
        assert_eq!(
            replaced,
            vec![("everyday".to_string(), portrait), ("focus".to_string(), portrait), ("developer".to_string(), portrait)]
        );
    }

    #[test]
    fn the_first_tile_stands_in_when_nothing_is_named() {
        let everyday = builtins().into_iter().find(|layout| layout.id == "everyday").unwrap();
        let tablet = screen(800.0, 1280.0, 1.0);
        let shown = substitute(&everyday, &catalog(&[]), tablet).unwrap();
        assert_eq!((shown.id.as_str(), shown.tiles.len()), ("everyday", 1));
        assert_eq!((shown.tiles[0].widget.as_str(), shown.tiles[0].col, shown.tiles[0].row), ("time-weather", 0, 0));
        assert_eq!(note(&everyday, &shown), "EVERYDAY NEEDS A LARGER SCREEN · SHOWING ITS FIRST TILE");
        // The same layout on a laptop is shown as chosen.
        assert_eq!(substitute(&everyday, &catalog(&[]), screen(1920.0, 1200.0, 1.25)), None);
    }

    #[test]
    fn a_named_fallback_chain_is_followed_until_one_fits() {
        let wide = |id: &str, fallback: Option<&str>| Layout {
            id: id.into(),
            name: id.into(),
            tiles: vec![tile("time-weather", 0, 0, 13, 16), tile("todos", 13, 0, 11, 16)],
            fallback: fallback.map(Into::into),
        };
        let todos_only = Layout {
            id: "tasks".into(),
            name: "Tasks".into(),
            tiles: vec![tile("todos", 0, 0, 11, 16)],
            fallback: None,
        };
        let user = vec![wide("desk", Some("also-wide")), wide("also-wide", Some("tasks")), todos_only.clone()];
        let entries = catalog(&user);
        let tablet = screen(800.0, 1280.0, 1.0);
        assert_eq!(substitute(&user[0], &entries, tablet), Some(todos_only.clone()));
        assert_eq!(note(&user[0], &todos_only), "DESK NEEDS A LARGER SCREEN · SHOWING TASKS");

        // A cycle or a missing name ends the chain at the first tile.
        let looped = vec![wide("a", Some("b")), wide("b", Some("a"))];
        assert_eq!(substitute(&looped[0], &catalog(&looped), tablet).unwrap().tiles.len(), 1);
        let dangling = wide("c", Some("nowhere"));
        assert_eq!(substitute(&dangling, &catalog(&[]), tablet).unwrap().tiles[0].widget, "time-weather");
    }

    #[test]
    fn fallback_is_read_from_settings_and_never_written_back_unless_set() {
        let layout: Layout = serde_json::from_value(json!({ "id": "x", "name": "X", "fallback": "clock", "tiles": [] })).unwrap();
        assert_eq!(layout.fallback.as_deref(), Some("clock"));
        let plain = builtins().remove(0);
        assert!(serde_json::to_value(&plain).unwrap().get("fallback").is_none());
    }
}
