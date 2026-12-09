# Writing a built-in Dwell widget

**Who this is for:** developers adding a widget to Dwell itself, in Rust and
Slint, compiled into `dwell.exe`. To make a widget without rebuilding Dwell
(a folder of text files anyone can install), read
[custom-widgets.md](custom-widgets.md) instead. Users: see the [guide](guide.md).

A widget is **a tile that is given a rectangle and data**. It owns its data
refresh, its slice of settings and its view-model. It knows nothing about the
window, the layout it sits in or the other tiles; what it may ask of the
host (a tray line, an alert) goes through the contract below. Five reference
implementations, one per built-in widget:

- **time + weather** (`src/widgets/time_weather/`, `ui/widgets/time_weather.slint`):
  display only, fills its tile (the clock variant scales its digits), a
  network fetch with an on-disk cache.
- **todos** (`src/widgets/todos/`, `ui/widgets/todos.slint`): fluid in its
  tile, interactive (clicks, a drag, text fields, a modal sheet), per-widget
  data files, a secret, providers behind a testable HTTP seam, incremental
  sync, and every loading / empty / error state. Start from this one for
  anything the user acts on.
- **pomodoro** (`src/widgets/pomodoro/`, `ui/widgets/pomodoro.slint`): keeps
  time while the dashboard is hidden (`background`), reacts to the user
  leaving (`Presence`, sleep), raises alerts, adds tray items, validates its
  settings slice, and survives a restart. Start from this one for anything
  that has to work while nobody looks at the dashboard.
- **calendar** (`src/widgets/calendar/`, `ui/widgets/calendar.slint`):
  read-only and fluid; a secret URL kept out of every message and file,
  parsing done off the UI thread, an on-disk cache keyed by a fingerprint
  of the secret, and time zones without a bundled tz database.

- **now playing** (`src/widgets/media/`, `ui/widgets/media.slint`): data
  that the operating system pushes instead of data that is fetched. One
  worker thread owns the OS objects behind a small trait (`Source`), so
  there is a Windows, a Linux and a scripted test implementation; OS
  callbacks wake it, it wakes the UI. Start from this one for anything
  that controls something outside Dwell: see
  [Controls that act on something else](#controls-that-act-on-something-else).

## Where a widget lives

| Piece | File |
|---|---|
| Static facts (`WidgetSpec`) + behaviour (`impl Widget`) | `src/widgets/<name>.rs` or `src/widgets/<name>/mod.rs` |
| Registration | `SPECS` and `create_all()` in `src/widgets/mod.rs` |
| Slint tile + its global | `ui/widgets/<name>.slint` |
| Host hook | one `if tile.widget == "<id>": <Name>Tile { ... }` line in the stage of `ui/app.slint`, plus re-exporting the widget's global (and its structs) there so Rust can reach them |
| Sheet hook (optional) | one `if <Name>View.sheet-open: <Name>Sheet { width: root.width; height: root.height; }` line after the stage in `ui/app.slint`, for a widget with a modal sheet (see [Sheets](#sheets)) |

A widget that is not ported yet can have a `WidgetSpec` with
`available: false`: layouts may place it, and its tiles are drawn as
placeholders. Porting it means: move its spec next to the implementation,
set `available: true`, give it real variants and minimum sizes, add it to
`create_all()`, and add the tile line in `ui/app.slint`. Then adjust the
built-in tiles if the minimums changed (the
`builtins_are_valid_and_unique` and `every_builtin_layout_fits_every_display`
tests will tell you).

## The Rust contract

```rust
pub trait Widget {
    fn spec(&self) -> &'static WidgetSpec;
    fn attach(&mut self, ui: &Dashboard, wake: &Wake) {}                   // optional
    fn background(&mut self, env: &Env, beat: &Beat, out: &mut Outbox) {}  // optional
    fn tray(&self) -> Option<TrayPart> { None }                            // optional
    fn tray_action(&mut self, id: &str, env: &Env) {}                      // optional
    fn update(&mut self, env: &Env, tiles: &[TileUse], force: bool);
    fn render(&mut self, ui: &Dashboard, env: &Env, tiles: &[TileUse], full: bool);
}
```

- `attach` runs once per dashboard window (the window is created on first
  show and then kept), before the first `update`. Connect your global's
  callbacks here; see [Interaction](#interaction). Display-only widgets
  leave it out.
- `update` runs on the UI thread once a second while the dashboard is visible
  **and** the active layout has at least one tile of this widget, and again
  after the widget calls `env.wake.wake()`. Start background work here and
  collect its results; never block. `force` is Ctrl+R.
- `render` runs right after `update`. Push strings and models into the
  widget's Slint global. Setting an unchanged value is free; replacing a model
  is not, so only replace models when their data changed or when `full` is
  set (new window, new layout, and every time the dashboard is shown).
- Background threads must not touch Slint or the widget. Put the result in an
  `Arc<Mutex<..>>` inbox the widget owns, then call `env.wake.wake()`; the
  host calls `update` (drain the inbox there) and `render`.
- Widget instances live for the whole process, so state survives layout
  switches and hide/show. `update` and `render` don't run while the
  dashboard is hidden; anything that must keep going then belongs in
  `background`. Data that is only shown (a forecast, a task list) should not
  be fetched while hidden.
- `tiles` lists this widget's tiles in the active layout: each has the chosen
  `VariantSpec` and that tile's `options` object.

### Running while the dashboard is hidden

Dwell's dashboard is usually hidden while the user works and on screen when
they are away. A widget that keeps time or must react to the user leaving
does that in `background`, which runs once a second for the life of the
process: hidden or not, whatever layout is active, before `update`. It must
not touch Slint (the window may not exist, and drawing a hidden window wastes
CPU) and must be cheap.

`Beat` says what happened since the last call:

| Field | Meaning |
|---|---|
| `awake`, `asleep` | Time since the previous beat with the machine running, and asleep or hibernating. From monotonic clocks, so a wall-clock change moves neither. Add them up instead of reading `Instant` / `SystemTime` yourself. Keep the wall clock for records (when a session ended). |
| `presence` | `Here`, `Idle` (the dashboard is on screen and nobody has touched the machine for the idle timeout: it auto-opened, or was opened and left) or `Locked` (workstation locked or session disconnected). |
| `dashboard_visible` | Whether the dashboard is on screen. |

The first beat comes right after start-up with zero durations: load saved
state there.

### Alerts

`background` can put an `Alert` in `out`: a title and body, an optional
`Chime` (`Finish`, a falling bell; `Begin`, a rising one), a Windows
notification from the tray icon (`toast`), whether to bring up the dashboard,
and when it stops mattering (`expires`). The host decides when it is
delivered:

- only the tray daemon delivers alerts (`--dev` windows and `/s` sessions
  that run beside it don't);
- while the workstation is locked they are dropped: say what happened once
  the user is back (the pomodoro "Focus is paused" notice);
- while a fullscreen app has the screen (if `idle.suppressWhenFullscreen` is
  on), or Windows is in presentation mode or quiet hours, they wait, and are
  dropped at `expires`;
- a newer alert from the same widget replaces one still waiting;
- with the dashboard on screen there is no notification (the tile says it),
  only the chime.

Respect the user's switches in your slice (the pomodoro has `enableSound`,
`enableNotifications`, `showDashboardOnBreak`) and leave out what they
turned off. Notifications need the tray icon (`trayIcon: true`).

### The tray

`tray()` returns a `TrayPart`: a tooltip line (`status`; minutes, never
seconds, so it changes rarely), a `Badge` for the icon (`Active`: something
runs; `Attention`: something waits for the user; the strongest across widgets
wins) and menu items. A chosen item calls `tray_action(id, env)`. The host
reads `tray()` after every beat and after an action and only rebuilds the
menu when it changed. Offer only actions that are safe without the tile in
view: there is no Undo in a menu.

`Env` gives you:

| Field | Use |
|---|---|
| `settings` | Global settings: `location.city` (the one shared location; empty until the user sets it, and then the tile says so and offers `HostApi.settings()` instead of guessing a place), `units` (metric or imperial: fetch and cache in metric, convert when you draw), `clock` (12/24 h, seconds, date). Never keep your own city or units. |
| `options` | This widget's global slice, `widgets.<id>` in settings.json (things that are not per-tile, e.g. the todo provider). Empty object when absent. |
| `secrets` | The secret store. Read a secret field with `secrets::resolve(env.secrets, value)`. |
| `data_dir` | Dwell's data directory for caches and widget data; name files after your widget (`todos-*.json`). |
| `persist` | False in `--dev` runs: write nothing to disk or the secret store (reading is fine). |
| `daemon` | True in the tray daemon. A `--dev` window or `/s` screensaver session can run beside it with the same data directory, so state only one process may own (a running timer) is written only when this is true. |
| `wake` | `Send + Clone`; ask for another `update` + `render` from any thread. |

## Settings and secrets

- **Per tile**: `options` on the tile in a layout. `variant` is understood by
  the host (validated against your `VariantSpec` ids; the first is the
  default). Anything else is yours; document it in your module.
- **Global per widget**: `widgets.<id>` in settings.json. Set
  `WidgetSpec::validate` to refuse values you can't use (a length of 0, a
  word where a number belongs); each problem names the field, the allowed
  range and the default. They show in the settings banner like any other
  mistake in the file, and the last valid settings stay in use. Widgets with
  nothing to refuse use `accept_any`.
- **On the settings screen**: list the fields of your slice that a person
  should be able to set without the file in `WidgetSpec::settings`
  (`SettingField`: `key`, `label`, `kind`, `placeholder`, `help`, `check`).
  The screen builds one row per field under your widget's name; you write no
  UI. `FieldKind::Text` is a line of text (empty removes the field),
  `Choice` a short list of `(value, label)` pairs, `Secret` a field that is
  only ever shown as SAVED or NOT SET and must also be in `secret_fields`.
  `check` runs when Save is pressed, before anything is written: return what
  is wrong and what to type instead (`any_text` when there is nothing to
  check). Keep it to the few things people set once; rarely changed options
  stay file-only. Widgets with none use `settings: &[]`.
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
  names or migrate them in your module. Of the Kotlin widget *data*
  (`~/.screensaver/widget-data/...`) the local todo list
  (`migrate::import_local_todos`) and the pomodoro history
  (`migrate::import_pomodoro_log`) are imported. If your widget needs Kotlin
  data, add a function like them, called from `host::first_run`; never read
  `~/.screensaver` anywhere else.
- A secret that can't be resolved is a state of the tile, not an error in
  settings.json: explain where it goes (`--dev` runs have an empty secret
  store, so say that too) and offer `HostApi.settings()`.
- A secret can change while settings.json stays the same (replaced on the
  settings screen under the same reference). The host then calls
  `Widget::secrets_changed`; if you remember what you last resolved, forget
  it there so the next `update` reads the store again. The default does
  nothing.
- A secret URL (the calendar's ICS link) is a secret in every message too:
  describe failures in fixed words, never with the URL or an HTTP library's
  error text (which may quote it), and key caches by a one-way fingerprint.

## HTTPS

Build every HTTP client from `crate::net::agent_config()`, then add your
timeouts and options (`.timeout_global(..)`, `.http_status_as_error(false)`)
and `.build()`. It uses ureq with `TlsProvider::NativeTls` (SChannel) and
`RootCerts::PlatformVerifier`, so the Windows certificate store decides.
Don't call `ureq::Agent::config_builder()` yourself: ureq's default root
list (`RootCerts::WebPki`) is handed to SChannel as the *only* trusted roots
and refuses some major hosts (Google Calendar fails with "unable to find any
user-specified roots in the final cert chain"). All built-in widgets use it.
A URL that carries a secret must be `https://` only, redirects included
(`.https_only(true)`, as the calendar does).

## Your own files

- Name them after the widget (`todos-local.json`, `todos-todoist.json`) in
  `env.data_dir`, and write them with `settings::store::write_atomic` so a
  crash never leaves half a file.
- Write nothing when `env.persist` is false; keep changes in memory.
- State that should survive a restart (a running timer) is saved on every
  change, every half minute while it runs, and when the widget is dropped at
  quit; on load, decide what the time the app was gone means (the pomodoro
  pauses a focus phase it can't vouch for and lets a break catch up).
- A file you can't parse is the user's data: report it in the tile and never
  write over it until it reads again (the todos widget drops its write
  target entirely while its list file is broken).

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
     and `width`/`height`; show more rows or columns when bigger. Show whole
     rows only: the todos list gives every line one height and snaps its
     scroll viewport to a whole number of them; its quadrants show the rows
     that fit plus "+N more". Fades over the panel don't work (the panel is
     a gradient); or
   - **fixed natural size**: draw at one designed size and centre it in the
     tile. Avoid it: tiles are resized by hand, and a widget that stays
     small inside a bigger tile looks broken (time + weather did this until
     0.1.2; its designed sizes are now only its minimums).
3. **Never scale with transforms** to fit (`transform-scale` on a subtree):
   the software renderer clips small text. Change the layout instead.
4. Keep text at 9.5 design px or larger; at the smallest stage scale that is
   still legible.

## The Slint contract

- Import only `ui/widget_api.slint`: theme tokens `T`, `Mono`, `PulseDot`,
  `Panel` (the standard card with outline and scope corner), `Topbar`
  (eyebrow, subtitle and, with `settings-id` set, the settings gear),
  `ToolButton` (a small `+` / `×` button for the widget's own action, placed
  at
  `x: parent.width - 68px` in the Topbar row), `PillButton` (text button),
  `Field` (one-line text input, see below), and the `HostApi` global. Don't
  import from `app.slint`.
- Wrap your tile in `Panel` and start it with `Topbar` so every tile shares
  the same chrome. Give the Topbar `settings-id: "<widget id>";` when the
  widget declares `settings` in its spec: the gear then opens the settings
  screen on the widget's section (`HostApi.widget-settings(id)`; call the
  same from an "open settings" button in the tile).
- Nothing on a tile animates forever. The header dots used to breathe; that
  repainted 12.5 times a second for as long as the dashboard was up and was
  removed. A dashboard at rest should repaint only when the clock changes.
- Publish data through one global named `<Name>View`, filled by `render`.
  For data that differs per tile, publish arrays and index them with the
  tile's `slot` (0, 1, ... among tiles of the same widget), which the host
  passes in `TileData`.
- The variant reaches the tile as an `int`: the index in your `variants`.
- Colours come from `T` so a future light theme changes one place. `T.rose`
  marks lateness and top priority; `T.amber` warnings; `T.mint` live/OK.

## Interaction

Mouse first: every action must work with clicks alone; keys are extras.

- **Callbacks.** Declare them on your `<Name>View` global
  (`callback complete(string);`). In `attach`, connect each to a closure that
  only pushes an action onto a queue the widget owns
  (`Rc<RefCell<Vec<Action>>>`) and calls `wake.wake()`. The next `update`
  drains the queue and acts. Never borrow the widget from a callback: the
  host may be inside `update`/`render` of another widget.
- **Per-tile UI state** (which tile has a form open) lives in the widget and
  is published as a value the tiles compare with their `slot`
  (`TodosView.adding-slot == root.slot`).
- **Network writes** go to a background thread like reads; show the change at
  once (or, in a form, keep the form open with SAVING… until confirmed), and
  roll it back with a message if the request fails. A list fetched before a
  write must not undo it: the todos widget bumps an epoch when a write starts
  and when it ends, drops any fetch begun under an older epoch (without
  adopting its sync token), and starts no fetch while a write is in flight.
- **Destructive or real-account actions** get a short undo instead of a
  confirmation dialog (todos: a completed task stays struck through with
  UNDO for six seconds). When the service can't undo (Todoist has no
  undelete), don't send the request until the undo window has passed, and
  run that wait on its own timer thread: `update` stops while the dashboard
  is hidden. Decide what quitting inside the window means and document it
  (todos: the delete is cancelled; the data stays).
- **Drag** with a `TouchArea`'s `moved` and `pointer-event` (press, a few
  pixels of travel, release), tracking the pointer in the widget's own
  coordinates and drawing the ghost in the tile; the todos matrix does this.
  Slint 1.19's `DragArea`/`DropArea` need a payload built in Rust and a
  bitmap drag image, which a drag inside one tile doesn't need. Every drag
  needs a click alternative.
- **Text input.** Use `Field`. While it has focus, keys go to the field, so
  the window keys (Esc, V, F1, Ctrl+R) stand down by themselves. Esc in the
  field calls `cancelled`: remove the field and call `HostApi.return-focus()`
  so Esc hides the dashboard again. Focus it on appear
  (`init => { field.focus-input(); }`). Close open fields on a `full`
  render, so each show starts calm.
- **Form UX.** Never disable a submit button because the input is invalid.
  Let the press through, then show what's wrong and the fix next to the
  field; keep the typed text when a submit fails.
- **Sheets.** A form too big for the tile (todos: the task detail) is a
  `<Name>Sheet` component the host mounts over the whole stage while
  `<Name>View.sheet-open` is true (see the sheet hook above), so it is the
  same size whatever tile opened it. It draws its own dimmed backdrop (a
  click there closes it), holds a `FocusScope` that takes focus on `init`
  and closes the sheet on `Esc`, and points every `Field`'s `cancelled` at
  that scope, so `Esc` leaves a field first, then closes the sheet, and only
  then hides the dashboard. While the sheet holds focus, window keys other
  than `Esc` do nothing. Closing it from Slint calls
  `HostApi.return-focus()`; when Rust closes it (a save went through, the
  dashboard was shown again) call
  `ui.global::<HostApi>().invoke_return_focus()`. Push the form's values once
  when it opens and read them when a button is pressed; never overwrite
  what the user is typing.
- **"Fix it in settings".** `HostApi.settings()` opens the settings screen
  on the dashboard; use it when the missing thing is one of your
  `WidgetSpec::settings` fields or a general setting on the screen (the
  city). `HostApi.open-settings()` hides the dashboard and opens
  settings.json in the user's editor (the `--dev` window stays); use it for
  what only the file has. Either way the change comes back through the
  normal reload.

## Controls that act on something else

For a tile whose buttons act on another program or the system (the now
playing widget is the reference: `src/widgets/media/`):

- **The system pushes, one worker listens.** Put the OS objects behind a
  small trait (`Source`: read the state, run a command) owned by one worker
  thread (`source.rs`). OS callbacks run on the system's threads: they only
  send "stale" to the worker, which re-reads and calls `wake`. Commands go
  to the same worker, so they run in order and a call that hangs holds only
  that thread. Start the worker in the first `update`, not in `new`: every
  process creates every widget, and most never show this one.
- **Sleep when nobody looks.** `update` runs each second while a tile is on
  screen and `background` runs each second always, before it: a flag set in
  `update` and cleared in `background` tells you a tile is on screen. Tell
  the worker when that changes; while it is false, note changes and read
  nothing.
- **Show the press, then the truth.** Keep "what the user just asked for"
  apart from "what the system last said" (`model.rs`): the view is the
  system's state with the unconfirmed presses on top. Drop a press when the
  system confirms it, when it reports something newer, when the command
  fails (say why in the tile, in plain words, for a few seconds), and in
  any case after a couple of seconds, so the tile cannot stay wrong.
- **Moving values without animating.** For something that moves by itself
  (a track's position), store the value, when it was true and its rate, and
  work out "now" in `render` on the once-a-second tick. No Slint animation,
  no timer.
- **Sliders.** Keep the drag in Slint (`pointer-event` and `moved` on a
  `TouchArea`), report only the release, and keep showing the released
  place until the host has taken it into the bound value: the widget bumps
  a counter (`settle`) in the `update` that handles the release, and the
  slider forgets its own place when the counter changes. Without that the
  bar jumps back to the old value for a frame.
- **A test source.** Give the trait a scripted implementation under
  `test-hooks` (`fake.rs`: state from a JSON file, commands appended to a
  log), so the tile can be driven and photographed off screen without
  touching anything real.

## States

Every tile that loads data needs these, each with words that say what to do:
loading (skeleton, no fake data), empty ("All clear"), unconfigured (what to
add, where), credentials rejected, offline with nothing cached (Retry), and
offline with an older copy (keep showing it, amber footer with its age and
Retry). Problems that block the tile replace its body; problems with an
older copy go in the footer.

## Custom widgets

Widgets that aren't compiled into Dwell (a manifest, a Slint file compiled
at run time and a data script) are described in
[custom-widgets.md](custom-widgets.md). They follow the same tile contract
from the outside: the host draws their panel and header in
`ui/widgets/custom.slint` and embeds their component in the body through
Slint's `ComponentContainer`. Their public Slint API is
`ui/custom_api.slint`, which builds on this file: when you add something
here that custom widgets should have, export it there too, and never rename
or remove what that file exports.
