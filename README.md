# Dwell

A calm dashboard for the moments your computer is idle. Dwell sits in the
tray, opens a fullscreen dashboard after a period of inactivity (or on
`Ctrl+Alt+Space`), and gets out of the way on `Esc`.

This repository holds two implementations:

| Path | What | Status |
|---|---|---|
| `/` (this directory) | Rust + [Slint](https://slint.dev) | Active. Three widgets so far (time + weather, todos, calendar), layouts ready for more; Windows only. |
| [`dwell-kt/`](dwell-kt/) | Kotlin / Compose Multiplatform (JVM) | The original, feature-complete app. Kept as the reference until the Rust version catches up. |

## Why the port

Dwell is a background daemon first: it runs all day and is on screen for a
few minutes. The JVM build paid for that the wrong way round. Measured on
the same Windows 11 laptop (1920x1200, release builds):

| | Kotlin (JVM) | Rust |
|---|---|---|
| Memory, hidden in the tray | 472 MB | 24-37 MB |
| Memory, dashboard visible | ~550 MB | 33 MB |
| CPU, hidden | — | under 1% of one core |
| Hotkey to first paint | — | ~0.2-0.3 s |
| Shipped size | bundled JVM runtime image | one 10.8 MB exe |

The Kotlin column measures the full app with every widget; the Rust column
was measured with the time + weather widget only, so the gap will narrow
somewhat as widgets are added. The Kotlin CPU and paint times were not measured.

What made the difference:

- No JVM or Compose runtime resident while hidden.
- Slint's software renderer instead of a GPU renderer. On the test machine
  an OpenGL context took ~1.5 s to create on every show and held ~100 MB
  more while visible; this UI does not need a GPU.
- The dashboard window is created on first show and then only hidden, so
  later shows skip window creation (costs ~13 MB while hidden).

## What the Rust version does today

- Tray daemon with idle auto-show; a fullscreen app in the foreground
  suppresses it, and the dashboard opens once that app goes away if the
  machine is still idle.
- `Ctrl+Alt+Space` or a tray click opens the dashboard at any time, on the
  monitor the pointer is on.
- One instance per Windows session. Launching it again while it runs does
  not start a second tray icon: `--show` asks the running copy to open its
  dashboard, a plain or `--daemon` launch just exits. `--dev` windows and
  screensaver (`/s`) sessions are exempt. (A named mutex detects the running
  copy; a named auto-reset event carries the "show" request, so no window or
  message hook is needed.)
- Sized for the screen it is on, from 10" tablets to 32" monitors (see
  [Screen sizes](#screen-sizes)).
- The dashboard shows a **layout**: a grid of widget tiles (see
  [Layouts](#layouts)). Three widgets are ported: time + weather, in four
  variants (Sidecar, Console, Clock, Weather) following
  `mockups/combined-widget-v2`, [todos](#todos) and [calendar](#calendar);
  tiles for widgets not ported yet draw as tidy placeholders.
- Layouts switch by hand (tray, `V`, the ⋮ button) or by a weekly
  [schedule](#schedule), also while the dashboard is on screen.
- Its own settings file, `%APPDATA%\Dwell\settings.json`, hot-reloaded when
  edited by hand. On first run it imports what applies from the Kotlin app's
  `~/.screensaver/settings.json` once (see [Settings](#settings)).
- Secrets (API tokens, private calendar URLs) live in Windows Credential
  Manager, never in the settings file.
- Weather from [Open-Meteo](https://open-meteo.com) (no key), with
  wttr.in as the fallback when Open-Meteo fails; the Console variant's
  SOURCE cell names whichever answered. Refreshed every 10 minutes while the
  dashboard is open; Open-Meteo gives a five-day forecast, wttr.in three.
  `weather-cache.json` in the data directory keeps the last good reading
  (shown, marked stale, when both services are unreachable) and the city's
  geocoded coordinates, so the place search runs once per city.
- Tray menu: show, a Layout submenu (every layout, the one on screen
  checked, plus "Edit layouts in settings.json…"), a warning item when
  settings.json has a problem (opens the file), start at login (its own
  `DwellRs` Run-key value, separate from the Kotlin build's), about, quit.
  The tooltip names the layout on screen and the next scheduled change.

Keys while the dashboard is open: `Esc` hide, `V` next layout, `Ctrl+R`
refresh widgets, `F1` or `?` help. Right-click also hides it. The ⋮ button
on a tile does the same as `V`. While a text field has focus (adding a
task) keys go to the field; `Esc` closes the field, the next `Esc` hides the
dashboard.

## Todos

A task list from a local file or Todoist, glanceable first: due dates group
the list (overdue, today, upcoming, no date), Todoist's priority colours mark
p1-p3, and the subtitle counts what's open and late.

- **Variants** (tile option `variant`): `list` (default; min 7 x 6), `focus`
  (the one task to do next, large, then a few more; min 7 x 6) and `matrix`
  (Eisenhower: important = p1/p2, urgent = due today or earlier; min 10 x 8).
  All are fluid: bigger tiles show more.
- **Complete** a task with its circle (or MARK DONE in focus). It stays struck
  through with UNDO for six seconds; in Todoist that is a close, and Undo a
  reopen.
- **Add** with `+`: type and press Enter or ADD. Todoist parses dates and
  `p1`..`p4` itself ("Call Sam tomorrow p2"); the local list understands
  `p1`..`p4` and a trailing `today` or `tomorrow`.
- Todoist tasks whose text starts with `* ` are notes in Todoist: shown
  without a circle, never counted or suggested. Subtasks roll up into a
  count on their parent.
- Every state says what to do: connect Todoist (where the token goes), token
  rejected, filter rejected, can't reach Todoist (Retry), a list file that
  doesn't read (left untouched until fixed), all clear. When Todoist is
  unreachable the last list stays up with its age in an amber footer.
- Todoist is read when the dashboard opens and every two minutes while it
  is open; nothing is fetched while it is hidden.

`widgets.todos` in settings.json:

| Field | Meaning |
|---|---|
| `provider` | `"local"` (default) or `"todoist"` |
| `apiToken` | Todoist token (Todoist > Settings > Integrations > Developer); moved into Credential Manager on save |
| `filter` | Optional Todoist filter query, e.g. `"today \| overdue \| p1"`; all active tasks when absent |
| `hideDone` | Hide completed local tasks (default `false`) |
| `sort` | Order of undated tasks: `"manual"` (default: your Todoist order), `"newest"`, `"oldest"`, `"alphabetical"` |

## Calendar

"What is next, and when", readable from across the room, from any ICS feed
(Google Calendar's "Secret address in iCal format", an Outlook published
calendar, `webcal://` links).

- **Variants** (tile option `variant`): `agenda` (default; min 7 x 6): a
  large card for the event running now (or the next one) with "NOW · 25 MIN
  LEFT" / "IN 12 MIN" / "TOMORROW · 09:00", then the rest grouped TODAY,
  TOMORROW and by day, whole rows only and "+N more"; `month` (min 7 x 8): the
  month with today ringed, dots per event and busy days tinted by booked
  hours, plus one line for what's next; `split` (min 14 x 7): both side by
  side. All fluid.
- Amber marks an event starting within 15 minutes; mint what is running.
  Today's timed events come before its all-day ones, so a short tile shows
  the meeting, not the holiday. The week starts on the day Windows is set to.
- The feed is read when the dashboard opens and every `refreshInterval`
  (15 minutes by default) while it is open, never while hidden.
  `calendar-cache.json` keeps the last good copy, so events show at once on
  the next launch and stay up offline with an amber "showing events from
  2 h ago" footer and Retry.
- Every state says what to do: connect a calendar, link refused (HTTP 401,
  403, 404, 410, or a page that isn't a calendar), can't reach the server,
  nothing coming up in the next 60 days.
- Times are right across time zones: UTC, floating and `TZID` times
  (resolved through the feed's own `VTIMEZONE`, then Windows' zone rules by
  IANA, Windows or display name), DST changes, events crossing midnight,
  all-day and multi-day events. Repeating events support `FREQ`
  DAILY/WEEKLY/MONTHLY/YEARLY with `INTERVAL`, `COUNT`, `UNTIL`, `BYDAY`
  (with ordinals like `2TU` or `-1FR` for monthly and yearly-by-month),
  `BYMONTHDAY`, `BYMONTH`, `BYSETPOS` and `WKST`, plus `RDATE`, `EXDATE`,
  moved or cancelled single instances (`RECURRENCE-ID`) and cancelled events.
  A rule using anything else (hourly repeats, `BYWEEKNO`, `BYYEARDAY`, ...) is
  shown on its first date only and the tile's footer says so; so are time
  zones Dwell can't place (shown as local time).

`widgets.calendar` in settings.json:

| Field | Meaning |
|---|---|
| `icsUrl` | The feed's address; it contains a private token, so Dwell moves it into Credential Manager on save and never writes it to logs, caches or messages |
| `provider` | `"ics"` (default) or `"none"` (no feed: the month variant draws a plain calendar) |
| `refreshInterval` | `"5m"`, `"15m"` (default), `"1h"`, or minutes as a number; at least 5 minutes |
| `heatmap` | Tint month days by booked hours (default `true`) |
| `weekStart` | `"monday"`, `"sunday"` or `"saturday"`; the Windows setting when absent |

## Not ported yet

Settings UI, pomodoro (next), expenses and the idle counter
(not planned), the WeatherAPI.com provider, editing or deleting tasks from
the dashboard, external widgets, light theme, Linux and macOS.

## Settings

Dwell keeps its files in `%APPDATA%\Dwell` (roaming AppData: the Windows home
for per-user settings, not guarded by Controlled Folder Access, and apart
from `%LOCALAPPDATA%\Dwell`, where the Kotlin installer puts its program).
`DWELL_DATA_DIR` points it elsewhere (tests, portable installs);
`DWELL_SECRET_NAMESPACE` renames the Credential Manager prefix (default
`Dwell`).

| File | What |
|---|---|
| `settings.json` | Settings, written atomically (temp file + rename). |
| `weather-cache.json` | Last good weather reading. |
| `todos-local.json` | The local task list (completed tasks are kept a week). |
| `todos-todoist.json` | The last Todoist list, shown at once on the next launch and while offline. |
| `calendar-cache.json` | The last good calendar feed, keyed by a fingerprint of its URL (never the URL). |
| `migration.txt` | What the first-run import took from the Kotlin app and what it left. |

```jsonc
{
  "version": 1,                         // files from newer builds are refused, not guessed at
  "location": { "city": "Springfield" },// the one place every widget uses
  "clock": { "hour24": true, "seconds": false, "date": true },
  "idle": { "timeoutSeconds": 300, "suppressWhenFullscreen": true },
  "trayIcon": true,
  "rightClickHides": true,
  "theme": "dark",                      // the only theme so far
  "activeLayout": "everyday",           // last chosen by hand
  "activeSince": "2026-12-07T09:41:00", // when; the schedule takes over at its next boundary
  "layouts": [ /* your own, or edited copies of built-ins */ ],
  "schedule": [ { "layout": "focus", "days": ["weekdays"], "from": "09:00", "to": "12:00" } ],
  "widgets": {                          // per-widget options that are not per tile
    "todos": { "provider": "todoist", "apiToken": { "secret": "todos.apiToken" } }
  }
}
```

Every field is optional; missing ones take the defaults and unknown ones are
ignored (and kept when Dwell writes the file). Dwell only writes the file to
record a layout switch, to copy a built-in layout for editing, and to replace
a secret typed in plain text with a `{"secret": ...}` reference after moving
the value into Credential Manager.

When the file doesn't parse or validate, Dwell keeps running on the last
valid settings and says so: an amber banner on the dashboard lists the
problems (with line and column for syntax errors), and the tray gets a
warning item and tooltip. It never writes over a broken file. Fix and save;
the change is picked up within a few seconds.

**First run.** With no `settings.json` yet, Dwell reads the Kotlin app's
`~/.screensaver/settings.json` once and never again. It imports the city,
clock format, idle timeout, fullscreen suppression, tray icon and
right-click preferences; the time + weather variant becomes the active
layout; the todos, calendar and pomodoro options become `widgets.*` slices;
the Todoist token and WeatherAPI.com key (from the Kotlin app's Credential
Manager entries) and the calendar ICS URL (plain text in the Kotlin file) go
into Credential Manager; the Kotlin app's local todo list (from
`~/.screensaver/widget-data`) becomes `todos-local.json`. It drops profiles, modes, variants, border styles,
the console grid, the expenses and idle-counter widgets and their keys,
backend sync settings and start-with-system. `migration.txt` lists exactly
what happened. `--dev` runs import into memory only and touch no secret
store.

## Layouts

A layout is a name and a list of tiles. Built-ins (in
`src/builtin_layouts.json`): **Sidecar, Console, Clock, Weather** (the time +
weather widget alone, in that variant) and **Everyday** (+ calendar, todos),
**Focus** (clock + pomodoro, todos in its focus variant) and **Developer**
(console + todos, calendar). Both calendar tiles use the agenda variant.
Pomodoro tiles show placeholders until that widget is ported.

```json
{ "id": "night", "name": "Night", "tiles": [
  { "widget": "time-weather", "col": 0, "row": 0, "cols": 13, "rows": 13, "options": { "variant": "clock" } }
] }
```

Tiles sit on a grid of 48 design-pixel steps with 20 px between tiles, so a
tile `cols x rows` steps is `cols*48-20` by `rows*48-20` px (13 x 16 is the
604 x 748 time + weather widget). Each widget variant has a minimum size;
overlapping tiles, unknown widgets or variants, and tiles below the minimum
are reported as problems. A layout in your file with a built-in's id replaces
that built-in; delete it to get the original back. Tray > Layout > "Edit
layouts in settings.json…" copies the layout on screen into the file (if it
is a built-in) and opens the file in your editor (Notepad when `.json` has no
association).

Writing a widget: see [docs/widgets.md](docs/widgets.md).

## Schedule

`schedule` rules switch layouts by time: `days` (`mon`..`sun`, `weekdays`,
`weekend`, `daily`; empty means every day), `from` and `to` as `HH:MM`. A
rule whose `to` is not after `from` runs past midnight, counted from the day
it starts (`"fri"` with `22:00`-`06:00` covers Friday night); equal times
mean 24 hours. When rules overlap the first listed wins. Outside every rule
the layout chosen by hand is shown. A switch by hand wins until the next
boundary (any rule starting or ending), then the schedule decides again.

## Screen sizes

The stage is the active layout's canvas (its tiles' bounding box, in design
pixels) and is scaled as a whole. The scale is worked out in Windows
effective pixels (physical pixels divided by the monitor's display-scale
setting), because that setting is Windows' own measure of pixel density and
viewing distance. In `src/stage.rs`:

- Fit the canvas into the screen: up to 92% of the width and 86% of the
  height on screens 1000+ effective px tall, rising linearly to 96% of the
  height at 700 px and below, so small screens spend their height on text
  rather than margin.
- Cap the result at 1.4x. Beyond that, larger monitors get more margin, not
  a bigger widget.
- Multiply by the display scale to get the Slint scale factor.

Single-widget layouts are all 604 x 748, so switching between them keeps the
scale steady; the table below is for them. The three-widget built-ins are
1132 x 748: the same on screens where height decides, a little smaller where
width does, and down to ~0.65 on a 10" portrait tablet, the one case where
text drops below the usual legibility floor.

| Display | Effective px | Stage scale | Stage height |
|---|---|---|---|
| 10" 1280x800 @100% | 1280x800 | 0.99 | 93% |
| 10.5" 1920x1200 @200% | 960x600 | 0.77 | 96% |
| 14" 1920x1200 @125% | 1536x960 | 1.12 | 87% |
| 24" 1920x1080 @100% | 1920x1080 | 1.24 | 86% |
| 27" 2560x1440 @100% | 2560x1440 | 1.40 (cap) | 73% |
| 32" 3840x2160 @150% | 2560x1440 | 1.40 (cap) | 73% |

## Run

```powershell
cargo run -- --dev            # resizable window, never writes settings
cargo run -- --dev everyday   # start on a given layout
cargo run -- --show           # fullscreen dashboard + tray
cargo run --release           # tray daemon (same as `--daemon`)
cargo test
```

Launch arguments match the Kotlin app: `--show`, `--daemon`, `/s`, `/p`, `/c`.

Only one of the two apps can hold `Ctrl+Alt+Space`: whichever registers it
first keeps it. Stop the Kotlin daemon before testing the Rust one.

## Layout

```
src/main.rs                 launch modes, daemon loop, idle watch, show/hide
src/host.rs                 settings lifecycle, which layout is shown, tiles,
                            driving the widgets
src/tray.rs                 tray menu
src/settings/mod.rs         settings model and validation
src/settings/store.rs       data directory, reading, atomic writes, patches
src/settings/migrate.rs     one-time import from the Kotlin app
src/secrets.rs              Credential Manager secret store
src/layout.rs               layouts, grid geometry, built-ins + user catalog
src/builtin_layouts.json    the built-in layouts, as data
src/schedule.rs             time-based layout rules
src/stage.rs                how large the stage is drawn on a given screen
src/widgets/mod.rs          the widget contract and registry
src/widgets/time_weather/   the time + weather widget: weather providers,
                            cache, formatting
src/widgets/todos/          the todos widget: local list, Todoist, ordering
                            rules, view-model
src/widgets/calendar/       the calendar widget: ICS parser, RRULE engine,
                            time zones, feed + cache, view-model
src/win.rs                  Win32: idle time, hotkey, fullscreen check, Run
                            key, display scale, single instance, open file
ui/app.slint                the host: window, stage, tray
ui/widget_api.slint         what widgets may use: theme, chrome, HostApi
ui/widgets/                 one Slint file per widget, plus the placeholder
docs/widgets.md             how to write a widget
dwell-kt/                   the Kotlin app, with its own README and AGENTS.md
mockups/                    design references (not tracked)
```

## Toolchain notes (Windows)

Built with the `stable-x86_64-pc-windows-gnu` toolchain plus a MinGW
distribution on `PATH` (the GNU target needs its `as` and `dlltool`); the
MSVC toolchain with the Visual Studio C++ build tools works too.

If Windows Defender's Controlled Folder Access is on, builds can fail with
"The system cannot find the file specified" while writing into `target/`.
Point Cargo at a directory outside the protected folders:

```powershell
$env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\dwell-rs\target"
```

Fonts: Inter Tight and JetBrains Mono, both under the SIL Open Font License.
