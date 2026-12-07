# The widget's Slint file

Slint 1.19 language reference: https://slint.dev/releases/1.19.1/docs/slint/

## Shape

```slint
import { T, Tone, Dwell, ListRow, Meta, EmptyState } from "@dwell";

export struct Item {          // one struct per kind of array element
    text: string,
    meta: string,
    tone: int,
    url: string,
}

component Helper inherits Rectangle { /* ... */ }   // define helpers before use

export component Widget inherits Rectangle {        // the LAST exported component is the widget
    in property <string> subtitle;                   // shown in the tile header
    in property <[Item]> items;                      // one property per JSON key
    // ... children, positioned inside root.width x root.height
}
```

Dwell draws the panel, padding and header; the component gets the body
(the tile minus ~22 px padding and the 50 px header). Design pixels; never
inherit `Window`.

## `@dwell` exports (apiVersion 1)

| Name | Use |
|---|---|
| `T` | Colours `T.text`, `T.text-strong`, `T.muted`, `T.faint`, `T.mint` (good), `T.amber` (warning), `T.rose` (bad), `T.blue` (info), `T.panel`, `T.bg`, `T.stroke-line`, `T.stroke-soft`, `T.stroke`, `T.rain`, `T.rain2`. Fonts `T.sans`, `T.mono`. |
| `Tone.color(int)` | 0 muted · 1 mint · 2 amber · 3 rose · 4 blue |
| `Dwell.refresh()` | run the data source again |
| `Dwell.open-url(string)` | open an http(s) link (others refused) |
| `Dwell.run(string, string)` | run a manifest action with an argument |
| `Eyebrow` (Text) | section label: mono 10 px, letter-spaced, faint; upper-case the text yourself |
| `Title` (Text) | sans 19 px semibold, elided |
| `Body` (Text) | sans 13.5 px muted, wraps |
| `Label` (Text) | sans 15 px, elided, vertically centred |
| `Meta` (Text) | mono 11.5 px faint, elided |
| `BigValue` (Text) | mono 800, 64 px; set `font-size` to fit |
| `Mono` (Text) | mono 11 px muted |
| `Divider` | 1 px line; set `width` |
| `Card { tone }` | inset rounded card; children inside; set size |
| `Chip { text, tone }` | small tag, sizes itself |
| `Meter { value, tone }` | 6 px gauge, `value` 0..1; set `width` |
| `ListRow { lead, text, meta, tone, url, lead-width }` | 32 px list line; click opens `url`. `lead` sits in a column `lead-width` wide (default 56px) and the text starts at `x = lead-width` when there is a lead, so a "+N more" line under the rows uses `x: <lead-width>`. `tone` (0-4) colours the lead (bold) and the meta; 0 leaves them muted. |
| `Stat { label, value, tone, value-size }` | label over value |
| `EmptyState { title, body }` | centred message |
| `PillButton { text, primary, clicked => {} }` | text button |

## Patterns

Whole rows only, "+N more":

```slint
property <length> row-height: 32px;
property <int> fits: max(0, floor(root.height / root.row-height));
property <bool> overflow: root.items.length > root.fits;
property <int> shown: root.overflow ? max(0, root.fits - 1) : root.items.length;
for item[i] in root.items: ListRow {
    y: i * root.row-height;
    width: root.width;
    visible: i < root.shown;
    text: item.text;
}
if root.overflow && root.fits > 0: Meta {
    x: 0px; y: root.shown * root.row-height; height: root.row-height;
    text: "+" + (root.items.length - root.shown) + " more";
}
```

Grid of cells, as many columns as fit:

```slint
property <int> columns: max(1, floor(root.width / 150px));
for cell[i] in root.cells: Stat {
    x: Math.mod(i, root.columns) * (root.width / root.columns);
    y: floor(i / root.columns) * 72px;
    width: root.width / root.columns - 16px;
    visible: (floor(i / root.columns) + 1) * 72px <= root.height;
    label: cell.label; value: cell.value;
}
```

Clickable row: `TouchArea { mouse-cursor: pointer; clicked => { Dwell.open-url(item.url); } }`
Action: `clicked => { Dwell.run("hide", item.id); }` (declare `hide` in `actions`).

## Pitfalls (the compiler or the screenshot will show them)

- Leave the root component's `background` unset and put `border-radius`, `border-*`, `clip` or `drop-shadow-*` on a child, not the root: Dwell turns the root into a transparent layer over the tile's panel, which those properties prevent (`check` warns `ui.opaque-root`).

- Units: `width: 12;` is an error; `12px`. Number → length: `n * 1px`. Length → number: `w / 1px`.
- Text from numbers: `"\{n}"`, `n + " items"`, `n.to-fixed(1)`. Integer division: `floor(a / b)`.
- Text without `width` grows to its content and may overflow: give `width` and `overflow: elide`.
- Right-aligned text: give it a fixed `width` and `horizontal-alignment: right`. Never position an element from its own unset size (`x: parent.width - self.width` with no `width`, `y: parent.height - self.height` with no `height`) or size a sibling from it: on the dashboard that kept a CPU core 24% busy for as long as it was open. `check` warns about it (`ui.self-sized-position`); the screenshot can't show it.
- Every element exists even when hidden (`visible: false`), and the dashboard walks all of them each time it redraws (12.5 times a second while header dots breathe). Keep lists to what a large tile shows (about 20 rows: `"limit": 20` in the map, a page size in the URL); `check` warns above 40 items (`data.many-items`).
- Presentation logic belongs here, not in the data: colours or tones from values (`pr.draft ? 0 : 2`), thresholds (`points >= 300`), fallbacks (`url != "" ? url : ...`), text joins.
- An element without `x`/`y` is centred in its parent; set them when placing by hand.
- Inside `VerticalLayout`/`HorizontalLayout`, don't set `x`/`y` (use `alignment`, `spacing`, `padding`, stretch).
- `if`/`for` produce elements; `for` items can't be referenced by id from outside.
- Struct literal fields and properties are kebab-case or match the JSON; `-` = `_`.
- Use `T.sans` / `T.mono` only; other fonts aren't there.
- Don't use `std-widgets.slint` controls (they don't match Dwell's look), `Window`, `PopupWindow`, `transform-*` / `rotation-*` for sizing (the software renderer clips small text), `animation-tick()`, or endless animations (they keep the CPU busy while the dashboard is open).
- Keep text >= 10 px. Colours: from `T` and `Tone`; translucent white overlays like `#ffffff08` for subtle fills are fine.
- Don't name your own properties after built-in ones (`row`, `col`, `x`, `y`, `width`, `height`, `visible`, `opacity`, `background`): "Cannot override property". Use `row-height`, `item-count`, ...
- Binding loop errors: a size computed from children that is also given to them. Fix sizes explicitly.
