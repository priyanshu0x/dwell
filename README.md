# Dwell

A calm dashboard for the moments your computer is idle. Dwell sits in the
tray, opens a fullscreen dashboard after a period of inactivity (or on
`Ctrl+Alt+Space`), and gets out of the way on `Esc`.

This repository holds two implementations:

| Path | What | Status |
|---|---|---|
| `/` (this directory) | Rust + [Slint](https://slint.dev) | Active. One widget so far; Windows only. |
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
measures the port with one widget, so the gap will narrow somewhat as
widgets are added. The Kotlin CPU and paint times were not measured.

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
- One widget, time + weather, in four variants (Sidecar, Console, Clock,
  Weather), following `mockups/combined-widget-v2`.
- Reads `~/.screensaver/settings.json`, the same file the Kotlin app uses:
  city, 12/24-hour clock, date, idle timeout, tray icon, fullscreen
  suppression, right-click-to-hide and the widget variant. Edits are picked
  up within a few seconds. Only the widget variant is ever written back.
- Weather from [Open-Meteo](https://open-meteo.com) (no key), with
  wttr.in as the fallback when Open-Meteo fails; the Console variant's
  SOURCE cell names whichever answered. Refreshed every 10 minutes while the
  dashboard is open; Open-Meteo gives a five-day forecast, wttr.in three.
  `~/.screensaver/weather-cache-rs.json` keeps the last good reading (shown,
  marked stale, when both services are unreachable) and the city's
  geocoded coordinates, so the place search runs once per city.
- Tray menu: show, variant, start at login (its own `DwellRs` Run-key
  value, separate from the Kotlin build's), about, quit.

Keys while the dashboard is open: `Esc` hide, `V` next variant, `Ctrl+R`
refresh weather, `F1` or `?` help. Right-click also hides it.

## Not ported yet

Settings UI, the Cinematic / Ambient / Console modes, every other widget
(todos, expenses, calendar, pomodoro, idle counter), profiles, the
WeatherAPI.com provider, external widgets, light theme, Linux and macOS.

## Screen sizes

The widget is laid out in mockup pixels and scaled as a whole. The scale is
worked out in Windows effective pixels (physical pixels divided by the
monitor's display-scale setting), because that setting is Windows' own
measure of pixel density and viewing distance. In `src/stage.rs`:

- Fit the tallest variant (604x748) into the screen: up to 92% of the width
  and 86% of the height on screens 1000+ effective px tall, rising linearly
  to 96% of the height at 700 px and below, so small screens spend their
  height on text rather than margin.
- Cap the result at 1.4x. Beyond that, larger monitors get more margin, not
  a bigger widget.
- Multiply by the display scale to get the Slint scale factor.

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
cargo run -- --dev console    # start on a given variant
cargo run -- --show           # fullscreen dashboard + tray
cargo run --release           # tray daemon (same as `--daemon`)
cargo test
```

Launch arguments match the Kotlin app: `--show`, `--daemon`, `/s`, `/p`, `/c`.

Only one of the two apps can hold `Ctrl+Alt+Space`: whichever registers it
first keeps it. Stop the Kotlin daemon before testing the Rust one.

## Layout

```
src/main.rs       launch modes, daemon loop, idle watch, show/hide
src/settings.rs   settings.json reading and the one field written back
src/stage.rs      how large the widget is drawn on a given screen
src/weather.rs    provider fallback and on-disk cache
src/weather/      Open-Meteo and wttr.in clients
src/view.rs       pure formatting from data to what the UI displays
src/win.rs        Win32: idle time, hotkey, fullscreen check, Run key,
                  display scale, single instance
ui/app.slint      the whole UI
dwell-kt/         the Kotlin app, with its own README and AGENTS.md
mockups/          design references (not tracked)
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
