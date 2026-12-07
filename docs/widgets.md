# Writing a Dwell widget

A widget is **a tile that is given a rectangle and data**. It owns its data
refresh, its slice of settings and its view-model. It knows nothing about the
window, the tray, the layout it sits in or the other tiles. The time + weather
widget (`src/widgets/time_weather/`, `ui/widgets/time_weather.slint`) is the
reference implementation.

## Where a widget lives

| Piece | File |
|---|---|
| Static facts (`WidgetSpec`) + behaviour (`impl Widget`) | `src/widgets/<name>.rs` or `src/widgets/<name>/mod.rs` |
| Registration | `SPECS` and `create_all()` in `src/widgets/mod.rs` |
| Slint tile + its global | `ui/widgets/<name>.slint` |
| Host hook | one `if tile.widget == "<id>": <Name>Tile { ... }` line in the stage of `ui/app.slint`, plus re-exporting the widget's global there so Rust can reach it |

Todos, Pomodoro and Calendar already have a `WidgetSpec` with
`available: false`, and the built-in layouts (`src/builtin_layouts.json`)
already contain tiles for them, drawn as placeholders. Porting one means:
move its spec next to the implementation, set `available: true`, give it real
variants and minimum sizes, add it to `create_all()`, and add the tile line in
`ui/app.slint`. Then adjust the built-in tiles if the minimums changed (the
`builtins_are_valid_and_unique` and `every_builtin_layout_fits_every_display`
tests will tell you).

## The Rust contract

```rust
pub trait Widget {
    fn spec(&self) -> &'static WidgetSpec;
    fn update(&mut self, env: &Env, tiles: &[TileUse], force: bool);
    fn render(&mut self, ui: &Dashboard, env: &Env, tiles: &[TileUse], full: bool);
}
```

- `update` runs on the UI thread once a second while the dashboard is visible
  **and** the active layout has at least one tile of this widget, and again
  after the widget calls `env.wake.wake()`. Start background work here and
  collect its results; never block. `force` is Ctrl+R.
- `render` runs right after `update`. Push strings and models into the
  widget's Slint global. Setting an unchanged value is free; replacing a model
  is not, so only replace models when their data changed or when `full` is
  set (new window or new layout).
- Background threads must not touch Slint or the widget. Put the result in an
  `Arc<Mutex<..>>` inbox the widget owns, then call `env.wake.wake()`; the
  host calls `update` (drain the inbox there) and `render`.
- Widget instances live for the whole process, so state survives layout
  switches and hide/show. Nothing is refreshed while the dashboard is hidden.
- `tiles` lists this widget's tiles in the active layout: each has the chosen
  `VariantSpec` and that tile's `options` object.

`Env` gives you:

| Field | Use |
|---|---|
| `settings` | Global settings: `location.city` (the one shared location), `clock` (12/24 h, seconds, date). Never keep your own city. |
| `options` | This widget's global slice, `widgets.<id>` in settings.json (things that are not per-tile, e.g. the todo provider). Empty object when absent. |
| `secrets` | The secret store. Read a secret field with `secrets::resolve(env.secrets, value)`. |
| `data_dir` | Dwell's data directory for caches and widget data; name files after your widget (`todos-*.json`). |
| `persist` | False in `--dev` runs: write nothing to disk or the secret store. |
| `wake` | `Send + Clone`; ask for another `update` + `render` from any thread. |

## Settings and secrets

- **Per tile**: `options` on the tile in a layout. `variant` is understood by
  the host (validated against your `VariantSpec` ids; the first is the
  default). Anything else is yours; document it in your module.
- **Global per widget**: `widgets.<id>` in settings.json.
- **Secrets** never sit in settings.json. List secret fields of your slice in
  `WidgetSpec::secret_fields`. In the file they look like
  `"apiToken": { "secret": "todos.apiToken" }`; the value is in Windows
  Credential Manager as `Dwell:todos.apiToken`. If the user types a plain
  string into one of those fields, Dwell moves it into Credential Manager on
  the next load and rewrites the field as a reference. Never log or render a
  secret value.
- The one-time Kotlin import (`src/settings/migrate.rs`) already filled
  `widgets.todos` (`provider`, `hideDone`, `sort`, `apiToken`),
  `widgets.calendar` (`provider`, `refreshInterval`, `heatmap`, `icsUrl`) and
  `widgets.pomodoro` (copied as-is) with the Kotlin names. Keep reading those
  names or migrate them in your module. Kotlin widget *data*
  (`~/.screensaver/widget-data/...`, e.g. local todos) was not imported.

## Size: the tile rectangle

Layouts place tiles on a square grid in design pixels: one step is 48 px and
neighbouring tiles are 20 px apart, so a tile `cols x rows` steps is
`(cols * 48 - 20) x (rows * 48 - 20)` px. The host scales the whole stage to
the screen (`src/stage.rs`; effective scale ~0.6 to 1.4), so a widget works in
design pixels only and never needs to know the screen.

Your tile component receives `width` and `height` equal to its tile
rectangle. The contract:

1. **Declare a minimum per variant** (`VariantSpec::min_cols/min_rows`). The
   host refuses layouts that give you less, with a message naming the tile, so
   you never have to render into a too-small box.
2. **Lay out inside the rectangle you are given.** Either:
   - **fluid** (recommended for lists, grids and calendars): use Slint layouts
     and `width`/`height`; show more rows or columns when bigger; or
   - **fixed natural size**: draw at one designed size and centre it in the
     tile, as time + weather does (604 x 748 / 670 / 580 / 640). Pick this
     only when the design is pixel-exact; the min size must cover it.
3. **Never scale with transforms** to fit (`transform-scale` on a subtree):
   the software renderer clips small text. Change the layout instead.
4. Keep text at 9.5 design px or larger; at the smallest stage scale that is
   still legible.

## The Slint contract

- Import only `ui/widget_api.slint`: theme tokens `T`, `Mono`, `PulseDot`,
  `Panel` (the standard card with outline and scope corner), `Topbar`
  (eyebrow, subtitle and the ⋮ button), `MenuButton`, and the `HostApi`
  global. Don't import from `app.slint`.
- Wrap your tile in `Panel` and start it with `Topbar` so every tile shares
  the same chrome. ⋮ calls `HostApi.menu()`, which switches to the next
  layout.
- Publish data through one global named `<Name>View`, filled by `render`.
  For data that differs per tile, publish arrays and index them with the
  tile's `slot` (0, 1, ... among tiles of the same widget), which the host
  passes in `TileData`.
- The variant reaches the tile as an `int`: the index in your `variants`.
- Colours come from `T` so a future light theme changes one place.

## External widgets (later)

Not built yet. The plan is a manifest + data script + a Slint file loaded at
run time. Because a widget only ever gets a rectangle and data, the host can
draw an external tile by rendering the interpreted component into an image
and showing it in a generic `image` tile; nothing in this contract ties a
widget to the window or to compile-time Slint.
