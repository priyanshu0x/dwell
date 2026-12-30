//! Layouts: a name plus a grid of widget tiles.
//!
//! Tiles are placed on a square grid in design pixels: one grid step is
//! `PITCH` (48 px) and neighbouring tiles are `GUTTER` (20 px) apart, so a
//! tile `n` steps wide is `n * 48 - 20` px. 13 x 16 steps is 604 x 748, the
//! mockup size of the time + weather widget. The whole layout is then scaled
//! to the screen by `stage`.
//!
//! Built-in layouts live in `builtin_layouts.json` (compiled in). A layout in
//! settings.json with a built-in's id replaces that built-in ("edited");
//! deleting it from the file restores the original.

use crate::widgets::{self, WidgetSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const PITCH: f32 = 48.0;
pub const GUTTER: f32 = 20.0;
/// Sanity bound for hand-edited files; far beyond any useful screen.
const MAX_STEPS: u32 = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tiles: Vec<Tile>,
    /// Shown instead on screens too small for this layout (see `fallback`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tile {
    pub widget: String,
    pub col: u32,
    pub row: u32,
    pub cols: u32,
    pub rows: u32,
    /// Per-tile options; `variant` is understood by every widget.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub options: Map<String, Value>,
}

impl Tile {
    pub fn variant_id(&self) -> Option<&str> {
        self.options.get("variant").and_then(Value::as_str)
    }

    /// Position and size in design pixels, relative to the grid origin.
    pub fn rect(&self) -> Rect {
        Rect {
            x: self.col as f32 * PITCH,
            y: self.row as f32 * PITCH,
            width: self.cols as f32 * PITCH - GUTTER,
            height: self.rows as f32 * PITCH - GUTTER,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Layout {
    /// The tiles' bounding box in design pixels, as (origin x, origin y,
    /// width, height). Empty layouts get a single-widget-sized stage so the
    /// scale doesn't jump.
    pub fn canvas(&self) -> Rect {
        if self.tiles.is_empty() {
            return Rect { x: 0.0, y: 0.0, width: 13.0 * PITCH - GUTTER, height: 16.0 * PITCH - GUTTER };
        }
        let left = self.tiles.iter().map(|tile| tile.col).min().unwrap_or(0);
        let top = self.tiles.iter().map(|tile| tile.row).min().unwrap_or(0);
        let right = self.tiles.iter().map(|tile| tile.col + tile.cols).max().unwrap_or(0);
        let bottom = self.tiles.iter().map(|tile| tile.row + tile.rows).max().unwrap_or(0);
        Rect {
            x: left as f32 * PITCH,
            y: top as f32 * PITCH,
            width: (right - left) as f32 * PITCH - GUTTER,
            height: (bottom - top) as f32 * PITCH - GUTTER,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    BuiltIn,
    /// A built-in replaced by a same-id layout in settings.json.
    Edited,
    Custom,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub layout: Layout,
    pub origin: Origin,
}

pub fn builtins() -> Vec<Layout> {
    builtins_for(crate::STORE)
}

fn builtins_for(store: bool) -> Vec<Layout> {
    let mut layouts: Vec<Layout> = serde_json::from_str(include_str!("builtin_layouts.json")).expect("builtin_layouts.json is valid");
    if store {
        // A Store install has no examples directory to copy settings from.
        let example: crate::settings::Settings = serde_json::from_str(include_str!("../examples/desktop/settings.json")).expect("desktop example is valid");
        layouts.extend(example.layouts);
    }
    layouts
}

/// Built-ins first (edited ones in place), then the user's own, in file order.
pub fn catalog(user: &[Layout]) -> Vec<Entry> {
    let builtins = builtins();
    let mut entries: Vec<Entry> = builtins
        .iter()
        .map(|builtin| match user.iter().find(|layout| layout.id == builtin.id) {
            Some(edited) => Entry { layout: edited.clone(), origin: Origin::Edited },
            None => Entry { layout: builtin.clone(), origin: Origin::BuiltIn },
        })
        .collect();
    entries.extend(
        user.iter()
            .filter(|layout| !builtins.iter().any(|builtin| builtin.id == layout.id))
            .map(|layout| Entry { layout: layout.clone(), origin: Origin::Custom }),
    );
    entries
}

/// Problems with one layout, each phrased so the user can fix the file.
pub fn validate(layout: &Layout) -> Vec<String> {
    let mut problems = Vec::new();
    let name = if layout.id.is_empty() { "(no id)" } else { layout.id.as_str() };
    if layout.id.trim().is_empty() {
        problems.push("a layout has an empty \"id\"".to_string());
    }
    if layout.name.trim().is_empty() {
        problems.push(format!("layout \"{name}\" has an empty \"name\""));
    }
    for (index, tile) in layout.tiles.iter().enumerate() {
        let at = format!("layout \"{name}\", tile {} ({})", index + 1, tile.widget);
        // Custom widgets come and go with their folders, so whether one is
        // installed (and its variants and sizes) is checked against the
        // widgets folder without invalidating settings (custom::layout_problems).
        let custom = tile.widget.strip_prefix(crate::custom::PREFIX);
        let spec = widgets::spec(&tile.widget);
        if let Some(id) = custom {
            if !crate::custom::manifest::valid_id(id) {
                problems.push(format!("{at}: \"{id}\" is not a valid custom widget id (lowercase letters, digits and dashes)"));
                continue;
            }
        } else if spec.is_none() {
            let known: Vec<&str> = widgets::SPECS.iter().map(|spec| spec.id).collect();
            problems.push(format!("{at}: unknown widget; known widgets are {}, or \"custom:<id>\" for a custom widget", known.join(", ")));
            continue;
        }
        if tile.cols == 0 || tile.rows == 0 {
            problems.push(format!("{at}: \"cols\" and \"rows\" must be at least 1"));
            continue;
        }
        if tile.col + tile.cols > MAX_STEPS || tile.row + tile.rows > MAX_STEPS {
            problems.push(format!("{at}: reaches past the {MAX_STEPS}-step grid limit"));
            continue;
        }
        if let Some(spec) = spec {
            problems.extend(check_variant(spec, tile).map(|problem| format!("{at}: {problem}")));
        }
        for (other_index, other) in layout.tiles.iter().enumerate().skip(index + 1) {
            if overlaps(tile, other) {
                problems.push(format!("layout \"{name}\": tiles {} and {} overlap", index + 1, other_index + 1));
            }
        }
    }
    problems
}

fn check_variant(spec: &WidgetSpec, tile: &Tile) -> Option<String> {
    let raw = tile.options.get("variant");
    if raw.is_some_and(|value| !value.is_string()) {
        return Some("\"variant\" must be a string".to_string());
    }
    let Some((_, variant)) = spec.variant(tile.variant_id()) else {
        let known: Vec<&str> = spec.variants.iter().map(|variant| variant.id).collect();
        return Some(format!(
            "unknown variant \"{}\"; {} has {}",
            tile.variant_id().unwrap_or_default(),
            spec.name,
            known.join(", ")
        ));
    };
    (tile.cols < variant.min_cols || tile.rows < variant.min_rows).then(|| {
        format!(
            "{}x{} is smaller than the {}x{} minimum for the {} variant",
            tile.cols, tile.rows, variant.min_cols, variant.min_rows, variant.id
        )
    })
}

fn overlaps(a: &Tile, b: &Tile) -> bool {
    a.col < b.col + b.cols && b.col < a.col + a.cols && a.row < b.row + b.rows && b.row < a.row + a.rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tile(widget: &str, col: u32, row: u32, cols: u32, rows: u32, variant: Option<&str>) -> Tile {
        let mut options = Map::new();
        if let Some(variant) = variant {
            options.insert("variant".into(), json!(variant));
        }
        Tile { widget: widget.into(), col, row, cols, rows, options }
    }

    fn layout(tiles: Vec<Tile>) -> Layout {
        Layout { id: "test".into(), name: "Test".into(), tiles, fallback: None }
    }

    #[test]
    fn store_adds_the_four_tile_desk_without_changing_the_other_layouts() {
        let mut all = builtins_for(true);
        let desk = all.pop().unwrap();
        assert_eq!(desk.id, "desk");
        assert!(validate(&desk).is_empty());
        assert_eq!(all, builtins_for(false));
        let screen = crate::fallback::Screen { width: 2500., height: 1440., large_monitor: true };
        assert!(screen.wide_dashboard(&desk));
        assert!(!crate::fallback::Screen { large_monitor: false, ..screen }.wide_dashboard(&desk));
    }

    #[test]
    fn builtins_are_valid_and_unique() {
        let builtins = builtins();
        assert!(builtins.len() >= 7);
        for layout in &builtins {
            assert_eq!(validate(layout), Vec::<String>::new(), "{}", layout.id);
        }
        let mut ids: Vec<&str> = builtins.iter().map(|layout| layout.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), builtins.len());
    }

    #[test]
    fn single_widget_builtins_match_the_mockup_size() {
        for id in ["sidecar", "console", "clock", "weather"] {
            let layout = builtins().into_iter().find(|layout| layout.id == id).unwrap();
            let canvas = layout.canvas();
            assert_eq!((canvas.width, canvas.height), (604.0, 748.0), "{id}");
        }
    }

    #[test]
    fn tile_geometry_leaves_a_gutter() {
        let rect = tile("todos", 13, 9, 11, 7, None).rect();
        assert_eq!(rect, Rect { x: 624.0, y: 432.0, width: 508.0, height: 316.0 });
    }

    #[test]
    fn canvas_ignores_unused_space_before_the_first_tile() {
        let shifted = layout(vec![tile("time-weather", 2, 1, 13, 16, None)]);
        let canvas = shifted.canvas();
        assert_eq!((canvas.x, canvas.y, canvas.width, canvas.height), (96.0, 48.0, 604.0, 748.0));
    }

    #[test]
    fn edited_builtins_replace_in_place_and_custom_ones_follow() {
        let mut edited = builtins()[1].clone();
        edited.name = "My console".into();
        let custom = Layout { id: "night".into(), name: "Night".into(), tiles: vec![], fallback: None };
        let entries = catalog(&[custom.clone(), edited.clone()]);
        assert_eq!(entries[1], Entry { layout: edited, origin: Origin::Edited });
        assert_eq!(entries[0].origin, Origin::BuiltIn);
        assert_eq!(entries.last().unwrap(), &Entry { layout: custom, origin: Origin::Custom });
        assert_eq!(entries.len(), builtins().len() + 1);
    }

    #[test]
    fn validation_names_the_problem() {
        let problems = validate(&layout(vec![
            tile("time-weather", 0, 0, 13, 10, Some("sidecar")),
            tile("clock-face", 13, 0, 4, 4, None),
            tile("todos", 10, 0, 6, 5, None),
            tile("time-weather", 0, 10, 13, 16, Some("tall")),
        ]));
        assert!(problems.iter().any(|p| p.contains("13x10 is smaller than the 13x16 minimum")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("unknown widget; known widgets are time-weather")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("tiles 1 and 3 overlap")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("unknown variant \"tall\"")), "{problems:?}");
    }

    #[test]
    fn custom_tiles_only_need_a_valid_id_here() {
        let problems = validate(&layout(vec![tile("custom:github-prs", 0, 0, 3, 3, Some("anything")), tile("custom:Bad Id", 3, 0, 3, 3, None)]));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("not a valid custom widget id"));
    }

    #[test]
    fn zero_sized_tiles_are_rejected() {
        let problems = validate(&layout(vec![tile("todos", 0, 0, 0, 5, None)]));
        assert_eq!(problems.len(), 1);
    }
}
