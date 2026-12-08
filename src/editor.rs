//! Grid editing: the rules for moving, resizing, adding and removing tiles
//! by hand, and for making new layouts. Pure logic; `layout_ui` drives it
//! from the dashboard.
//!
//! The Kotlin app let tiles overlap partly and marked them red. Here an
//! overlap makes settings.json invalid (`layout::validate`), so a drop that
//! would overlap is refused and says which tile is in the way.

use crate::layout::{Layout, Tile, PITCH};

/// Free grid steps shown around the tiles while editing, so there is room
/// to drag outwards; the canvas grows again after each drop at its edge.
pub const MARGIN: i64 = 2;
/// Same bound as `layout::validate`.
const MAX_STEPS: i64 = 64;
const UNDO_DEPTH: usize = 50;

/// Why a move or resize was not applied; `Display` is what the user reads.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    Overlap(String),
    TooSmall { cols: u32, rows: u32 },
    TooFar,
    NoSuchTile,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Overlap(other) => write!(out, "{other} is in the way: tiles can't overlap. Move or shrink it first."),
            Refusal::TooSmall { cols, rows } => write!(out, "This widget needs at least {cols} x {rows} grid steps."),
            Refusal::TooFar => write!(out, "That is past the {MAX_STEPS}-step grid limit."),
            Refusal::NoSuchTile => write!(out, "That tile is no longer in the layout."),
        }
    }
}

/// A tile's new place, in steps relative to where it is now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Change {
    pub col: i64,
    pub row: i64,
    pub cols: i64,
    pub rows: i64,
}

impl Change {
    pub fn is_none(&self) -> bool {
        *self == Change::default()
    }
}

/// The layout with one tile moved or resized, or why not. `min` is the
/// tile's smallest size (its widget variant's), `names` the display name of
/// every tile for the refusal text.
pub fn place(layout: &Layout, index: usize, change: Change, min: (u32, u32), names: &[String]) -> Result<Layout, Refusal> {
    let tile = layout.tiles.get(index).ok_or(Refusal::NoSuchTile)?;
    let cols = tile.cols as i64 + change.cols;
    let rows = tile.rows as i64 + change.rows;
    if cols < min.0 as i64 || rows < min.1 as i64 {
        return Err(Refusal::TooSmall { cols: min.0, rows: min.1 });
    }
    let col = tile.col as i64 + change.col;
    let row = tile.row as i64 + change.row;
    let rects: Vec<(i64, i64, i64, i64)> = layout
        .tiles
        .iter()
        .enumerate()
        .map(|(at, other)| if at == index { (col, row, cols, rows) } else { (other.col as i64, other.row as i64, other.cols as i64, other.rows as i64) })
        .collect();
    if let Some(other) = rects.iter().enumerate().position(|(at, rect)| at != index && overlap(*rect, rects[index])) {
        return Err(Refusal::Overlap(names.get(other).cloned().unwrap_or_else(|| layout.tiles[other].widget.clone())));
    }
    // A tile dragged left of or above the others moves the origin: the
    // stage only ever draws the tiles' bounding box.
    let left = rects.iter().map(|rect| rect.0).min().unwrap_or(0);
    let top = rects.iter().map(|rect| rect.1).min().unwrap_or(0);
    if rects.iter().any(|rect| rect.0 - left + rect.2 > MAX_STEPS || rect.1 - top + rect.3 > MAX_STEPS) {
        return Err(Refusal::TooFar);
    }
    let mut next = layout.clone();
    for (tile, rect) in next.tiles.iter_mut().zip(&rects) {
        tile.col = (rect.0 - left) as u32;
        tile.row = (rect.1 - top) as u32;
        tile.cols = rect.2 as u32;
        tile.rows = rect.3 as u32;
    }
    Ok(next)
}

fn overlap(a: (i64, i64, i64, i64), b: (i64, i64, i64, i64)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// Where a new `cols` x `rows` tile goes: the first gap inside the tiles'
/// bounding box, reading left to right, top to bottom; with no gap, to the
/// right of everything, at the top.
pub fn free_spot(layout: &Layout, cols: u32, rows: u32) -> (u32, u32) {
    let right = layout.tiles.iter().map(|tile| tile.col + tile.cols).max().unwrap_or(0);
    let bottom = layout.tiles.iter().map(|tile| tile.row + tile.rows).max().unwrap_or(0);
    let taken = |col: u32, row: u32| {
        layout.tiles.iter().any(|tile| overlap((col as i64, row as i64, cols as i64, rows as i64), (tile.col as i64, tile.row as i64, tile.cols as i64, tile.rows as i64)))
    };
    for row in 0..=bottom.saturating_sub(rows) {
        for col in 0..=right.saturating_sub(cols) {
            if col + cols <= right && row + rows <= bottom && !taken(col, row) {
                return (col, row);
            }
        }
    }
    (right, 0)
}

/// Adds a tile at the first free spot. Refused only at the grid limit.
pub fn add(layout: &Layout, widget: &str, variant: Option<&str>, cols: u32, rows: u32) -> Result<Layout, Refusal> {
    let (col, row) = free_spot(layout, cols, rows);
    if (col + cols) as i64 > MAX_STEPS || (row + rows) as i64 > MAX_STEPS {
        return Err(Refusal::TooFar);
    }
    let mut options = serde_json::Map::new();
    if let Some(variant) = variant {
        options.insert("variant".into(), variant.into());
    }
    let mut next = layout.clone();
    next.tiles.push(Tile { widget: widget.to_string(), col, row, cols, rows, options });
    Ok(next)
}

/// Removes a tile and moves the rest back to the origin.
pub fn remove(layout: &Layout, index: usize) -> Result<Layout, Refusal> {
    if index >= layout.tiles.len() {
        return Err(Refusal::NoSuchTile);
    }
    let mut next = layout.clone();
    next.tiles.remove(index);
    let left = next.tiles.iter().map(|tile| tile.col).min().unwrap_or(0);
    let top = next.tiles.iter().map(|tile| tile.row).min().unwrap_or(0);
    for tile in &mut next.tiles {
        tile.col -= left;
        tile.row -= top;
    }
    Ok(next)
}

/// The grid shown while editing: the tiles' bounding box plus `MARGIN`
/// steps on every side, as (first column, first row, columns, rows). The
/// first column and row are negative: they lie before the layout's origin.
pub fn edit_grid(layout: &Layout) -> (i64, i64, i64, i64) {
    let left = layout.tiles.iter().map(|tile| tile.col as i64).min().unwrap_or(0);
    let top = layout.tiles.iter().map(|tile| tile.row as i64).min().unwrap_or(0);
    // An empty layout still needs somewhere to drop the first widget.
    let right = layout.tiles.iter().map(|tile| (tile.col + tile.cols) as i64).max().unwrap_or(13);
    let bottom = layout.tiles.iter().map(|tile| (tile.row + tile.rows) as i64).max().unwrap_or(16);
    (left - MARGIN, top - MARGIN, right - left + 2 * MARGIN, bottom - top + 2 * MARGIN)
}

/// Design-pixel size of the editing grid (a gutter narrower than its steps,
/// like any tile).
pub fn edit_canvas(layout: &Layout) -> (f32, f32) {
    let (_, _, cols, rows) = edit_grid(layout);
    (cols as f32 * PITCH - crate::layout::GUTTER, rows as f32 * PITCH - crate::layout::GUTTER)
}

/// `base`, or `base-2`, `base-3`, ... : the first id no layout has yet.
pub fn unique_id(base: &str, taken: &[&str]) -> String {
    if !taken.contains(&base) {
        return base.to_string();
    }
    (2..).map(|n| format!("{base}-{n}")).find(|id| !taken.contains(&id.as_str())).unwrap_or_else(|| base.to_string())
}

/// A copy the user owns, named after its source.
pub fn duplicate(source: &Layout, taken: &[&str]) -> Layout {
    Layout { id: unique_id(&format!("{}-copy", source.id), taken), name: format!("{} copy", source.name), tiles: source.tiles.clone(), fallback: source.fallback.clone() }
}

/// A new layout with nothing on it yet.
pub fn empty(taken: &[&str]) -> Layout {
    let id = unique_id("my-layout", taken);
    let name = match id.strip_prefix("my-layout-") {
        Some(n) => format!("My layout {n}"),
        None => "My layout".to_string(),
    };
    Layout { id, name, tiles: Vec::new(), fallback: None }
}

/// One editing session: the layout as it is now, as it was when editing
/// began, and the steps in between.
#[derive(Clone, Debug)]
pub struct Draft {
    pub layout: Layout,
    original: Layout,
    undo: Vec<Layout>,
}

impl Draft {
    pub fn new(layout: Layout) -> Draft {
        Draft { original: layout.clone(), layout, undo: Vec::new() }
    }

    pub fn apply(&mut self, next: Layout) {
        if next == self.layout {
            return;
        }
        if self.undo.len() == UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.undo.push(std::mem::replace(&mut self.layout, next));
    }

    /// Takes back the last change. False with nothing to take back.
    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(previous) => {
                self.layout = previous;
                true
            }
            None => false,
        }
    }

    /// Back to how the layout was when editing began. Undo can return.
    pub fn revert(&mut self) -> bool {
        if self.layout == self.original {
            return false;
        }
        let original = self.original.clone();
        self.apply(original);
        true
    }

    pub fn changed(&self) -> bool {
        self.layout != self.original
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(widget: &str, col: u32, row: u32, cols: u32, rows: u32) -> Tile {
        Tile { widget: widget.into(), col, row, cols, rows, options: Default::default() }
    }

    fn layout(tiles: Vec<Tile>) -> Layout {
        Layout { id: "test".into(), name: "Test".into(), tiles, fallback: None }
    }

    fn names(layout: &Layout) -> Vec<String> {
        layout.tiles.iter().map(|tile| tile.widget.clone()).collect()
    }

    fn two() -> Layout {
        layout(vec![tile("time-weather", 0, 0, 13, 16), tile("todos", 13, 0, 7, 6)])
    }

    #[test]
    fn a_move_lands_on_whole_steps_and_keeps_the_size() {
        let before = two();
        let after = place(&before, 1, Change { row: 6, ..Change::default() }, (7, 6), &names(&before)).unwrap();
        assert_eq!((after.tiles[1].col, after.tiles[1].row, after.tiles[1].cols, after.tiles[1].rows), (13, 6, 7, 6));
        assert_eq!(after.tiles[0], before.tiles[0]);
        assert_eq!(crate::layout::validate(&after), Vec::<String>::new());
    }

    #[test]
    fn a_drop_onto_another_tile_is_refused_and_names_it() {
        let before = two();
        let refusal = place(&before, 1, Change { col: -3, ..Change::default() }, (7, 6), &["Time + weather".into(), "Todos".into()]).unwrap_err();
        assert_eq!(refusal, Refusal::Overlap("Time + weather".into()));
        assert!(refusal.to_string().contains("Time + weather is in the way"));
    }

    #[test]
    fn a_resize_stops_at_the_variant_minimum() {
        let before = two();
        let refusal = place(&before, 1, Change { cols: -1, ..Change::default() }, (7, 6), &names(&before)).unwrap_err();
        assert_eq!(refusal, Refusal::TooSmall { cols: 7, rows: 6 });
        let grown = place(&before, 1, Change { cols: 4, rows: 10, ..Change::default() }, (7, 6), &names(&before)).unwrap();
        assert_eq!((grown.tiles[1].cols, grown.tiles[1].rows), (11, 16));
    }

    #[test]
    fn moving_left_of_the_origin_shifts_the_others_instead() {
        let before = two();
        let after = place(&before, 1, Change { col: -20, ..Change::default() }, (7, 6), &names(&before)).unwrap();
        assert_eq!((after.tiles[1].col, after.tiles[0].col), (0, 7));
        assert_eq!(crate::layout::validate(&after), Vec::<String>::new());
    }

    #[test]
    fn the_grid_limit_is_a_refusal_not_an_invalid_file() {
        let before = two();
        assert_eq!(place(&before, 1, Change { col: 60, ..Change::default() }, (7, 6), &names(&before)), Err(Refusal::TooFar));
        assert_eq!(place(&before, 5, Change::default(), (1, 1), &names(&before)), Err(Refusal::NoSuchTile));
    }

    #[test]
    fn a_new_tile_fills_a_gap_before_it_widens_the_layout() {
        let gap = layout(vec![tile("time-weather", 0, 0, 13, 16), tile("todos", 13, 0, 7, 6)]);
        assert_eq!(free_spot(&gap, 7, 6), (13, 6));
        assert_eq!(free_spot(&gap, 8, 6), (20, 0));
        assert_eq!(free_spot(&layout(vec![]), 7, 6), (0, 0));
        let added = add(&gap, "pomodoro", Some("timer"), 6, 6).unwrap();
        assert_eq!((added.tiles[2].col, added.tiles[2].row), (13, 6));
        assert_eq!(added.tiles[2].variant_id(), Some("timer"));
        assert_eq!(crate::layout::validate(&added), Vec::<String>::new());
    }

    #[test]
    fn removing_a_tile_moves_the_rest_to_the_origin() {
        let after = remove(&two(), 0).unwrap();
        assert_eq!(after.tiles.len(), 1);
        assert_eq!((after.tiles[0].col, after.tiles[0].row), (0, 0));
        assert_eq!(remove(&two(), 2), Err(Refusal::NoSuchTile));
    }

    #[test]
    fn the_editing_grid_leaves_a_margin_all_round() {
        assert_eq!(edit_grid(&two()), (-2, -2, 24, 20));
        assert_eq!(edit_canvas(&two()), (24.0 * 48.0 - 20.0, 20.0 * 48.0 - 20.0));
        // Somewhere to put the first widget of an empty layout.
        assert_eq!(edit_grid(&layout(vec![])), (-2, -2, 17, 20));
    }

    #[test]
    fn copies_and_new_layouts_get_ids_nobody_has() {
        let taken = ["everyday", "everyday-copy", "my-layout"];
        assert_eq!(unique_id("focus", &taken), "focus");
        let copy = duplicate(&Layout { id: "everyday".into(), name: "Everyday".into(), tiles: two().tiles, fallback: Some("clock".into()) }, &taken);
        assert_eq!((copy.id.as_str(), copy.name.as_str()), ("everyday-copy-2", "Everyday copy"));
        assert_eq!(copy.fallback.as_deref(), Some("clock"));
        let new = empty(&taken);
        assert_eq!((new.id.as_str(), new.name.as_str()), ("my-layout-2", "My layout 2"));
        assert_eq!(crate::layout::validate(&new), Vec::<String>::new());
    }

    #[test]
    fn undo_steps_back_and_revert_returns_to_the_start() {
        let start = two();
        let mut draft = Draft::new(start.clone());
        assert!(!draft.undo() && !draft.revert() && !draft.changed());
        let moved = place(&start, 1, Change { row: 6, ..Change::default() }, (7, 6), &names(&start)).unwrap();
        draft.apply(moved.clone());
        let removed = remove(&moved, 0).unwrap();
        draft.apply(removed);
        assert!(draft.changed());
        assert!(draft.undo());
        assert_eq!(draft.layout, moved);
        assert!(draft.revert());
        assert_eq!(draft.layout, start);
        // Revert is a step like any other.
        assert!(draft.undo());
        assert_eq!(draft.layout, moved);
    }
}
