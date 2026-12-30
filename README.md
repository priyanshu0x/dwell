# Dwell

A calm dashboard for the moments your PC is idle. Dwell sits in the
Windows tray and, when you step away, fills the screen with a large clock,
the weather, your tasks, a focus timer and what's next in your calendar.
Press `Esc` and it gets out of the way.

![The Everyday layout: clock and weather, calendar, and todos](docs/images/dashboard-everyday.png)

## Install and first run

**Microsoft Store edition.** Launch **Dwell Interactive Screensaver** from
Start. Press `Esc` to hide it, `S` for settings or `V` to switch layouts.
Windows manages installation and updates. Start at login is optional.

**Standalone Windows build**

1. Download `dwell.exe` from the
   [releases page](https://github.com/priyanshu0x/dwell/releases) (or build it, see [For developers](#for-developers)) and put it
   in a folder of your own, such as `%LOCALAPPDATA%\Programs\Dwell` (not
   `Program Files`: Dwell updates itself in place).
2. Double-click it. Dwell has no window: it goes to the tray, by the clock,
   and a notification says so.
3. Press `Ctrl+Alt+Space` or click the tray icon to open the dashboard;
   `Esc` hides it. It also opens by itself after 5 minutes without mouse or
   keyboard.
4. Right-click the tray icon > **Start at login** to have it start with
   Windows.

On Linux, run the following from the Rust checkout with Rust and a C
compiler installed.

```sh
cargo setup
```

This builds a release, installs it in `~/.local/bin`, enables login startup
and starts the tray app. Run `dwell show` to open the dashboard or
`dwell config` to open Settings. After editing the source, run
`dwell install` to rebuild and refresh the app. Change login startup with
`dwell autostart on` or `dwell autostart off`.
Set **Settings → General → Show shortcut** to change `Ctrl+Alt+Space`.
On Wayland, confirm the shortcut if your desktop asks.
See [Dwell on Linux](docs/guide.md#dwell-on-linux) and
[all commands](docs/guide.md#command-line).

If you used the old Java-based app, stop it first. Dwell imports its settings
once. See [Moving from the old Dwell app](docs/guide.md#moving-from-the-old-dwell-app).

## The five things people do first

The first four are on the settings screen: press `S` on the dashboard, or
right-click the tray icon > **Settings…**. Change what you want and press
**SAVE**; the dashboard changes straight away.

1. **Show the weather:** type your city into **City** (and pick °C or °F
   under **Units**). ([guide](docs/guide.md#time-and-weather))
2. **Show your tasks:** the todo list works on its own (press **+**); for
   Todoist, choose **TODOIST** and paste your API token.
   ([guide](docs/guide.md#todos))
3. **Show your calendar:** paste your calendar's private iCal link into
   **Calendar link**. ([guide](docs/guide.md#calendar))
4. **Pick a layout:** under **Layout**, or press `V` on the dashboard.
   **Everyday** has clock, calendar and todos; **Focus** has the pomodoro
   timer. ([guide](docs/guide.md#layouts))
5. **Switch layouts by time of day**, for example Focus on weekday
   mornings. This one is set in the settings file.
   ([guide](docs/guide.md#schedules))

Tokens and calendar links go to Windows Credential Manager, never into a
file, and the settings screen never shows them again.

Everything on the screen, and more (clock format, your own layouts,
schedules), is in one text file, `settings.json`: tray icon > **Open
settings.json…**, change a value, save. Dwell picks it up within seconds; a
mistake shows as an amber banner that names the line.
([guide](docs/guide.md#the-settings-file))

## Where to go next

| You want to | Read |
|---|---|
| Use Dwell: every setting, key, widget, and what to do when something is off | [docs/guide.md](docs/guide.md) |
| Add a widget someone shared, or write your own | [docs/guide.md](docs/guide.md#widgets-made-by-others), then [docs/custom-widgets.md](docs/custom-widgets.md) |
| Know exactly how something behaves (edge cases, sync, sizing) | [docs/reference.md](docs/reference.md) |
| Understand updates and their signatures | [docs/updates.md](docs/updates.md) |
| Prepare a Microsoft Store package | [Windows Store release instructions](packaging/microsoft-store/README.md) |
| Review data use and deletion options | [Privacy policy](PRIVACY.md) |
| Understand what happens after a crash | [docs/recovery.md](docs/recovery.md) |
| Know why Dwell is built the way it is | [docs/decisions.md](docs/decisions.md) |
| Build Dwell or a built-in widget | [For developers](#for-developers) below, [docs/widgets.md](docs/widgets.md) |

`dwell --help` lists the command-line options.

---

## For developers

This repository holds two implementations:

| Path | What | Status |
|---|---|---|
| `/` (this directory) | Rust + [Slint](https://slint.dev) | Active. Five widgets so far (time + weather, todos, pomodoro, calendar, now playing), layouts ready for more; Windows and Linux. |
| [`dwell-kt/`](dwell-kt/) | Kotlin / Compose Multiplatform (JVM) | The original app. Kept as the behaviour reference; its other widgets are deliberately not ported (see [decisions](docs/decisions.md)). |

Behaviour of every feature, in detail: [docs/reference.md](docs/reference.md). Design decisions and what was rejected: [docs/decisions.md](docs/decisions.md).

### Build and run

```powershell
cargo run -- --dev            # resizable window, never writes settings
cargo run -- --dev everyday   # start on a given layout
cargo run -- --show           # fullscreen dashboard + tray
cargo run --release           # tray daemon (same as `--daemon`)
cargo test
dwell update check --json     # see docs/updates.md
dwell version
```

A daemon launch runs as two processes: the supervisor (holds the
single-instance claim, restarts the daemon after a crash) and the daemon it
starts with `--child`. Ending either one stops Dwell: the daemon quits when
its supervisor goes, and an exit with code 1 (Task Manager, `taskkill`) is
not restarted.

`cargo build --profile testhooks --features test-hooks` builds the crash
triggers and update test overrides into `target\testhooks\dwell.exe`,
never into a normal build (docs/recovery.md, docs/updates.md). With
`DWELL_TEST_HEADLESS=1920x1200` that build runs with no window at all and
is driven and photographed from a file, so the UI can be tested while the
screen is in use.

Launch arguments match the Kotlin app: `--show`, `--daemon`, `/s`, `/p`, `/c`
(`/c` opens the dashboard with the settings screen; `dwell --help` lists
them all; an unknown `--option` is refused with exit
code 2 instead of starting the daemon).

Only one of the two apps can hold `Ctrl+Alt+Space`: whichever registers it
first keeps it. Stop the Kotlin daemon before testing the Rust one.

The README screenshot comes from a `--dev everyday` run on a throwaway
`DWELL_DATA_DIR` holding a made-up todo list, a generic city and a public
holiday calendar; never take one from real settings.

### Linux

```sh
cargo build --locked --release   # target/release/dwell
cargo test --locked
cargo test --locked --features test-hooks --test desktop_cli
```

Rust and a C compiler (`build-essential`) are all a build needs: no `-dev`
packages and no pkg-config. fontconfig is loaded at run time, TLS is rustls,
and X11, Wayland and D-Bus are spoken by Rust crates that Slint already
brings. At run time Dwell uses what the desktop has (docs/reference.md,
*Platforms*): a tray host, a keyring, `xdg-open`, and for message boxes
and the chime whichever of `zenity`/`kdialog`/`xmessage` and
`pw-play`/`paplay`/`aplay` is installed.

The system code is `src/unix/` (window, idle, hotkey, autostart, signals:
`mod.rs`; `idle.rs`; `x11.rs`; `dbus.rs`; the keyring: `secret_service.rs`),
with the same function names as `src/win.rs`.

### Toolchain notes (Windows)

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

### Source map

```
src/main.rs                 launch modes, daemon loop, idle watch, show/hide,
                            the once-a-second beat (sleep, lock, presence)
src/host.rs                 settings lifecycle, which layout is shown, tiles,
                            driving the widgets, delivering their alerts
src/alerts.rs               when widget alerts are delivered; the chimes
src/tray.rs                 tray menu
src/settings/mod.rs         settings model and validation
src/settings/store.rs       data directory, reading, atomic writes, patches
src/settings/migrate.rs     one-time import from the Kotlin app
src/secrets.rs              Credential Manager secret store
src/net.rs                  the shared HTTPS client setup (Windows cert store)
src/layout.rs               layouts, grid geometry, built-ins + user catalog
src/builtin_layouts.json    the built-in layouts, as data
src/editor.rs               rules for moving, resizing, adding and removing
                            tiles on the grid; undo
src/layout_ui.rs            the layout picker and the edit mode: preview,
                            saving layouts, duplicate / new / delete
src/schedule.rs             time-based layout rules
src/stage.rs                how large the stage is drawn on a given screen
src/fallback.rs             the simpler layout shown on screens too small
src/widgets/mod.rs          the widget contract and registry
src/widgets/time_weather/   the time + weather widget: weather providers,
                            cache, formatting
src/widgets/todos/          the todos widget: local list, Todoist, ordering
                            rules, view-model
src/widgets/pomodoro/       the pomodoro widget: timer rules (engine), the
                            session log, wording
src/widgets/calendar/       the calendar widget: ICS parser, RRULE engine,
                            time zones, feed + cache, view-model
src/widgets/media/          the now playing widget: the worker thread and the
                            OS seam (source), Windows media sessions and
                            volume, Linux MPRIS, the optimistic view-model
src/recovery/               crash recovery: the supervisor process, restart /
                            safe-mode / quarantine rules, breadcrumbs in
                            shared memory, the crash log
src/update/                 self-update: GitHub releases, Ed25519 signed
                            statements, download + verify, exe swap and
                            rollback, `dwell update` CLI
scripts/release.ps1         release build + signing (key stays outside the repo)
.github/workflows/          unsigned draft-release build
src/win.rs                  Win32: idle time, hotkey, fullscreen check, Run
                            key, display scale, single instance, open file,
                            lock state, sleep-aware clocks, sound, tray
                            notifications
ui/app.slint                the host: window, stage, tray
ui/layouts.slint            the layout picker strip and the edit overlay
src/custom/                 custom widgets: manifest, fingerprint, runner (job
                            objects, limits), URL source (http.rs), the
                            manifest's map (extract.rs), widget scripts
                            (script.rs: Rhai sandbox and host API;
                            sysinfo.rs), JSON mapping, the
                            runtime Slint compiler (slint_rt.rs: all
                            experimental API), tiles on the dashboard,
                            repository installs (repo.rs), `dwell widget` CLI
ui/widget_api.slint         what widgets may use: theme, chrome, HostApi
ui/custom_api.slint         the public `@dwell` API for custom widgets
ui/widgets/                 one Slint file per widget, plus the placeholder
docs/guide.md               the user guide
docs/reference.md           detailed behaviour of every feature
docs/decisions.md           design decisions, what was rejected, open questions
docs/images/                screenshots for the docs
docs/widgets.md             how to write a built-in widget
docs/custom-widgets.md      custom widgets: format, API, safety, CLI
docs/recovery.md            crash recovery, safe mode, crash log
docs/updates.md             updates: checks, signatures, install, releasing
skills/dwell-widget/        the authoring skill for AI assistants
examples/widgets/           example custom widgets
dwell-kt/                   the Kotlin app, with its own README and AGENTS.md
mockups/                    design references (not tracked)
```


### Why the port

Dwell is a background daemon first: it runs all day and is on screen for a
few minutes. The JVM build paid for that the wrong way round. Measured on
the same Windows 11 laptop (1920x1200, release builds):

| | Kotlin (JVM) | Rust |
|---|---|---|
| Memory, hidden in the tray | 472 MB | supervisor + daemon: 5.4 MB private, 38 MB working set (most of it the exe's pages, shared by the two); after the first show 16 MB private, 53 MB working set (the window is kept) |
| Memory, dashboard visible | ~550 MB | supervisor + daemon: 16.5 MB private, 53 MB working set |
| CPU, hidden | — | under 1% of one core |
| Hotkey to first paint | — | ~0.2-0.3 s |
| Shipped size | bundled JVM runtime image | one exe (20.4 MB with the runtime Slint compiler and the Rhai script engine for custom widgets; 12.4 MB without either) |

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

