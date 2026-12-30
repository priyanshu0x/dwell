# Decisions

**Who this is for:** the owner, contributors, and anyone (person or AI
assistant) about to propose a change. Each entry says what was decided, why,
what was rejected, and when. Before re-proposing something listed as
rejected, bring a fact that wasn't known then.

Dates are when the work landed (the Rust port ran from 2026-12-07 to
2026-12-08). Each entry was checked against the code or docs named in it.

## Platform and build

### Rewrite in Rust + Slint; keep the Kotlin app as the reference

- **Decision:** the active implementation is Rust with the Slint UI toolkit.
  The original Kotlin / Compose Multiplatform app stays in `dwell-kt/` as the
  behaviour reference, not as a product. (2026-12-07)
- **Why:** Dwell runs all day and is on screen for minutes. The JVM build
  held 472 MB while hidden in the tray; the Rust build holds 24-37 MB hidden
  and about 33 MB visible, with first paint about 0.2-0.3 s after the hotkey
  (README, *Why the port*).
- **Rejected:** tuning the JVM build; it pays for a runtime it doesn't need
  while hidden.

### Software renderer only; the window is kept and hidden between shows

- **Decision:** only Slint's software renderer is compiled in
  (`Cargo.toml`: `renderer-software`). The dashboard window is created on
  first show and afterwards only hidden (`finish_hide` in `src/main.rs`).
  (2026-12-07)
- **Why:** on the test machine an OpenGL context took about 1.5 s to create
  on every show and held about 100 MB more while visible; this UI doesn't
  need a GPU. Rebuilding the window cost about a quarter of a second of blank
  screen per show; keeping it costs about 13 MB while hidden.
- **Rejected:** GPU renderers (OpenGL, Skia). Don't re-enable one without
  measuring show latency and memory (CLAUDE.md).

### GNU toolchain; TLS through Windows (native-tls), not rustls/ring

- **Decision:** built with `stable-x86_64-pc-windows-gnu` plus MinGW (MSVC
  also works). HTTPS uses ureq with `native-tls` (Windows SChannel) and the
  Windows certificate store as the only trust decision (`src/net.rs`).
  (2026-12-07)
- **Why:** no C toolchain or bundled TLS stack needed in the binary
  (`Cargo.toml` comment); the Windows store already holds the roots the user
  and their company trust. ureq's default root list handed to SChannel as
  the only roots refused Google Calendar, which is why every client must be
  built from `net::agent_config()` (docs/widgets.md, *HTTPS*).
- **Rejected:** rustls with `ring` (needs a C compiler for `ring`, ships its
  own TLS and root list).

### One exe, no installer; Windows first

- **Decision:** one `dwell.exe`; data in a per-user folder; no installer.
  Linux followed on 2026-12-09 (see *Linux* below); macOS is planned, not
  built (docs/reference.md, *Not ported yet*). Custom widget scripts are
  portable so widgets don't need porting (see below).

## The product

### Layouts replace profiles

- **Decision:** what is on screen is a **layout** (a named grid of tiles).
  Seven are built in (`src/builtin_layouts.json`); any can be copied and
  edited in settings.json, and new ones added. Switching is by hand (tray,
  `V`) or by weekly time rules (`schedule`); a hand switch wins until the
  next rule boundary. (2026-12-07)
- **Why:** the Kotlin app had overlapping concepts (profiles, modes,
  variants, a console grid) that users had to combine; one concept covers
  them.
- **Rejected:** carrying profiles and modes over. The first-run import
  drops them (`src/settings/migrate.rs`; listed in `migration.txt`).

### Screens from 10 to 32 inches; small screens get a simpler layout

- **Decision:** the stage is scaled per screen in Windows effective pixels,
  capped at 1.4x; when a layout can't be drawn at 0.75x or more it is
  replaced by its `fallback` layout or its first tile, with a note, never
  by a smaller one (`src/stage.rs`, `src/fallback.rs`). Tests cover 13
  displays from a 10" tablet to a 32" 4K monitor. (2026-12-07)
- **Why:** shrinking past 0.75 makes text unreadable; Windows' display scale
  is its own measure of density and viewing distance.
- **Note:** the brief for this record said 10 to 30 inches; the code and
  tests go to 32 inches.

### Four built-in widgets; the rest of the Kotlin widgets are not ported

- **Decision:** time + weather, todos, pomodoro and calendar are built in.
  The Kotlin expenses and idle-counter widgets are not planned; the
  WeatherAPI.com weather provider is listed as not ported yet (its secret
  field is reserved). Everything else is meant to be a custom widget.
  (2026-12-07 to 2026-12-08)
- **Why:** each built-in widget is code the owner maintains forever; the
  four cover the idle-dashboard use, and custom widgets cover the long tail
  without rebuilding Dwell.

### Weather from Open-Meteo, wttr.in as stand-by, no default city

- **Decision:** Open-Meteo (no key) first, wttr.in when it fails; refreshed
  every 10 minutes while visible only. No city until the user sets one: the
  tile asks instead (`src/widgets/time_weather/`). (2026-12-07)
- **Why:** no account or key for the user to get; wttr.in is community-run
  and often slow, so it is the fallback. A default city showed someone
  else's weather as if it were yours.
- **Rejected:** WeatherAPI.com as the default (needs a key); a built-in
  default city.

### Settings in a file in %APPDATA%\Dwell; secrets in Credential Manager; one instance

- **Decision:** `%APPDATA%\Dwell\settings.json`, hot-reloaded, written
  atomically and only patched (key order and unknown fields kept); secrets
  (Todoist token, calendar link, custom-widget tokens) are moved into Windows
  Credential Manager on save and the file keeps a reference. One daemon per
  Windows session (a named mutex). (2026-12-07)
- **Why:** roaming AppData is Windows' home for per-user settings, outside
  Controlled Folder Access, and apart from where the Kotlin installer put its
  program. A settings file that never holds a secret can be shared and backed
  up. A second daemon would mean a second tray icon and two dashboards.
- **Rejected:** keeping secrets in the file. (A settings screen was added
  later on top of the file; see "A settings screen on the dashboard".)

### Todos: completed tasks are kept; Todoist synced every 15 s while visible

- **Decision:** completed local tasks are never pruned (the view shows the
  latest 20). Todoist is read with its Sync API: the full list once, then
  only changes, every 15 s while the dashboard is open and never while it is
  hidden (`src/widgets/todos/`). (2026-12-07)
- **Why:** completed tasks are the user's record. 15 s is 60 requests per 15
  minutes, 6% of Todoist's limit, and an unchanged answer is about 200 bytes.
- **Rejected:** a push channel. Todoist webhooks need a public HTTPS server
  and an OAuth app, and the `websocket_url` in its user object has no
  documented protocol (docs/reference.md, *Todos*).

### Todos: Markdown is drawn; links open the browser

- **Decision (2026-12-09, owner request):** task titles and notes show the
  Kotlin app's Markdown subset styled (bold, italic, strike, code, links).
  Links are inert in the tile and open from the task's sheet, in the
  default browser, after the dashboard hides. Only http, https and mailto.
- **How:** Slint's `StyledText` draws it. It parses full CommonMark, so
  Dwell parses the subset itself and hands Slint Markdown in which
  everything else is escaped (`markup.rs`); what Slint still refuses falls
  back to plain text. A row without markup stays a plain `Text`:
  `StyledText` can't elide and costs more.
- **Why not a web view for the link:** the Kotlin app never had one (it
  called the system's link handler), and embedded web views were rejected
  for their memory and CPU (see "Web-view (HTML/JS) widgets: rejected").
  The user's browser has their sessions, passwords and blockers.
- **Why the scheme list:** the text comes from Todoist, where a shared
  project lets other people write it; `file:` or a custom scheme handed to
  the shell would run things.

### Calendar: one feed, https only

- **Decision:** one ICS feed (`widgets.calendar.icsUrl`); `https://` or
  `webcal://` only, redirects included; a plain `http://` link is refused
  without a request. The link is a secret: never in messages, logs or cache
  names (`src/widgets/calendar/feed.rs`). (2026-12-07)
- **Why:** the link carries a private token; over http it would travel in
  clear. One feed keeps the agenda readable; services can merge calendars.
- **Rejected:** http links; several feeds (not built yet, not ruled out).

## Custom widgets

### Runtime-loaded Slint UI plus data, authored with an assistant skill

- **Decision:** a custom widget is a folder of plain text files: a manifest,
  a Slint UI compiled at run time, and a data source (a URL with a
  declarative `map`, a script, or a file). Authoring help is the
  `skills/dwell-widget/` skill for AI assistants plus the `dwell widget`
  command line with JSON output. (2026-12-08)
- **Why:** anyone can add a widget without rebuilding Dwell; text files can
  be read before they are allowed. A skill needs nothing installed; the CLI's
  JSON output keeps an MCP server possible as a thin wrapper later
  (docs/custom-widgets.md).
- **Rejected:** an MCP server as the first authoring tool; compiled code in
  widget folders.

### Approval only for commands and for sending secrets

- **Decision:** UI-only widgets, file and URL sources without a secret, and
  sandboxed scripts without a secret run without approval. A command, or a
  URL or script that sends a secret, waits for **ALLOW** on its tile, keyed
  to a fingerprint of every file; any change asks again. Nothing on the
  command line can approve. (2026-12-08)
- **Why:** the first group can't reach anything beyond the declared hosts;
  the second can run code as the user or hand a secret to a server.

### Widget logic is portable: sandboxed Rhai scripts; commands are an escape hatch

- **Decision:** logic goes in Rhai scripts run inside Dwell with one host
  API (web requests to declared hosts, options, time, formatting, a small
  store, read-only machine facts), the same on every system. A command (for
  example PowerShell) is allowed only for what the API can't do; `check`
  warns about it as Windows-only. Rhai is pinned, with `no_module` and never
  `unchecked`. (2026-12-08)
- **Why:** widgets must not need porting when Dwell reaches Linux and macOS,
  and a sandbox needs no approval.
- **Rejected:** PowerShell (or any shell) as the standard way to get data.

### Install from a git repository

- **Decision:** `dwell widget install <https address>`: GitHub and GitLab
  are downloaded as an archive without git; other https hosts through
  `git` with its configuration switched off. Size, file-type and path
  checks run before anything is written; only a widget that passes
  `check --no-run` is installed; installing never approves
  (`src/custom/repo.rs`). (2026-12-08)
- **Why:** sharing a widget should be sharing a link.

### Web-view (HTML/JS) widgets: rejected

- **Decision:** no widgets rendered by a web view. Rejected by the owner on
  2026-12-08.
- **Why:** cost. A spike measured one trivial web tile at about 156 MB of
  private memory against Dwell's about 7 MB; three heavy tiles at about
  441 MB and about 85% of one CPU core. Containing their network access
  would need a local proxy and an undocumented WebView2 entry point.
- **Do not re-propose** without new facts about those costs. (This entry
  comes from the owner's record of the spike; no web-view code was kept.)

### No sample or dummy widgets in the repository

- **Decision:** `examples/widgets/` holds only widgets that are useful as
  they are (Hacker News, GitHub pull requests, disk space). (2026-12-08)
- **Why:** examples are copied; a dummy teaches nothing and ends up on
  someone's dashboard.

## Running all day

### Crash recovery: a supervisor, quarantine, safe mode; no crash dialogs

- **Decision:** a daemon launch is a small supervisor process plus the real
  daemon. A crash restarts it with back-off (1 s, 5 s, 15 s, 30 s, 60 s); a
  custom widget that caused it is turned off; three unexplained crashes in
  ten minutes mean safe mode; three more in safe mode, and the supervisor
  gives up with one message. Every Dwell process suppresses Windows fault
  dialogs. (2026-12-08; docs/recovery.md)
- **Why:** a crash dialog keeps the dead process alive until someone clicks,
  so nothing could restart it. Windows' own restart support acts only after
  60 s and for crashes Windows Error Reporting handles; a service or
  scheduled task needs rights.
- **Rejected:** `RegisterApplicationRestart`, a Windows service, a
  scheduled task.

### Self-update from GitHub Releases, signed, with a trial and rollback

- **Decision:** a daily check of `priyanshu0x/dwell` releases; each release
  carries an Ed25519-signed statement of version, size and SHA-256, checked
  against keys compiled into the build. The new exe runs on trial and is
  rolled back if it doesn't start. The signing key lives outside the
  repository (`scripts/release.ps1` refuses a path inside it); the owner's
  public key was added on 2026-12-08. Installs never happen while the
  dashboard is up, a focus round runs or a full-screen app is in front.
  They first waited for a click; since the same day they don't (see
  "Updates install by themselves" below). (2026-12-08; docs/updates.md)
- **Why:** an update is code from the internet; the signature protects
  against a compromised release page or network, not only TLS.
- **Rejected:** trusting TLS alone.

## Making it easy to start (2026-12-08, user-experience review)

### Settings are one click away

- **Decision:** a tray item **Open settings.json…**, a first-run
  notification and dashboard note saying where Dwell went and where settings
  are, the settings path in **About**, and a user guide with copy-paste
  snippets (docs/guide.md).
- **Why:** small and safe first steps. The settings screen below followed
  the same day, once the owner asked for it.

### A settings screen on the dashboard; the file stays the source of truth

- **Decision:** a settings sheet on the dashboard (`S`, the corner label,
  tray **Settings…**, `/c`) for what people set first: city, units, idle
  time, layout, start at login, Todoist, the calendar link, update options.
  It reads the current settings, patches only the changed fields into
  settings.json and takes them in through the same reload as a hand edit.
  Widget rows come from the widget contract (`WidgetSpec::settings`).
  Secrets go to Credential Manager and are only ever shown as saved or not
  set. Save is never disabled; problems are written next to their field.
  (2026-12-08)
- **Why:** every setting being a JSON edit was the biggest hurdle for
  people who are not developers. Keeping the file as the one store means
  hand edits, backups and the documented snippets keep working, the two
  ways can't disagree, and the screen needs no migration of its own. Rows
  from the contract mean a new widget gets its settings on the screen by
  declaring them.
- **Rejected:** a separate settings window (a second window to place, focus
  and theme; the dashboard already has sheets); a layout editor and a
  schedule editor in this version (the screen links to the file and the
  guide instead); showing or pre-filling a stored secret; options of custom
  widgets on the screen (their own tiles already ask for their secrets).

### Units: one setting, converted when drawn

- **Decision:** `units` is `"metric"` (default; °C, km/h) or `"imperial"`
  (°F, mph, miles), one setting for the whole dashboard. Weather is fetched
  and cached in metric and converted at display time. (2026-12-08)
- **Why:** one switch is what people expect; converting at the edge keeps
  the two weather services and the cache identical whatever is chosen, and
  switching redraws without a request.
- **Rejected:** separate temperature and wind settings; asking the services
  for imperial values (two code paths, and a cache tied to the setting);
  guessing units from the Windows region.

### Opening dwell.exe again opens the dashboard

- **Decision:** a launch with no arguments while Dwell runs asks the running
  copy to show the dashboard; `--daemon` (start at login) still exits
  quietly (`Launch::when_already_running` in `src/main.rs`).
- **Why:** someone who double-clicks the exe a second time is looking for
  Dwell; before, nothing happened.

### A newer exe opened by hand makes the running Dwell update itself

- **Decision (2026-12-09, owner request):** a launch with no arguments from
  a newer exe, while an older Dwell runs, starts that Dwell's own
  `update install` and says so in a message box, instead of only showing
  the dashboard (`src/update/handover.rs`).
- **Why:** the owner downloaded a release, double-clicked it and got the old
  dashboard; nothing said the file was not an installer.
- **Not chosen:** copying the downloaded file over the installed one. It
  carries no signature, and "whatever exe the user ran" would then be a way
  around the signed-release check.

### Unknown options are refused; `--help` prints help

- **Decision:** `dwell --help` (also `-h`, `/?`, `help`) prints the options;
  an unknown `--option` prints an error and exits with code 2.
- **Why:** before, any unknown argument (including `--help`) started the
  tray daemon in silence. Bare words and `/x` screen-saver arguments are
  still accepted as before, for the Kotlin launcher.

### A taken hotkey is said, not silent

- **Decision:** if another program holds `Ctrl+Alt+Space`, Dwell says so
  once per start in a notification and the tray item drops the shortcut
  from its label.
- **Why:** the shortcut doing nothing, with no explanation, was the most
  likely first-day frustration while the old app ran beside the new one.

## After the first day of use (2026-12-08, owner decisions)

### Other apps can come in front of the dashboard

- **Decision:** the dashboard is topmost only while it is the foreground
  window. When another window takes the foreground it drops behind it; it
  is topmost again when activated or shown. Left behind an app on the same
  monitor for a minute it hides (not with its settings open); idle brings a
  dashboard that is not in front to the front. (Owner: "alt+tab must allow
  the other apps to come on top.")
- **Why:** an always-on-top fullscreen window kept covering the app the
  user had just switched to. Hiding a covered dashboard matters because a
  shown dashboard polls its widgets and holds back updates; a minute is
  long enough to look something up and come back.
- **Rejected:** hiding at once on losing the foreground (a glance at
  another app would close the dashboard and its half-typed fields); never
  topmost (the taskbar and other topmost windows would draw over it).

### A dashboard on top always has the keyboard

- **Decision:** every show is followed by up to four checks in the first
  second that the dashboard is the foreground window with the keyboard
  focus, each asking again if not. While the machine is idle past the
  timeout, a shown dashboard that lost the foreground takes it back on the
  next tick. Together with the rule above, a dashboard is either in front
  with the keyboard or visibly behind the window that has it.
- **Why:** the owner found the dashboard covering VS Code after an idle
  show while the keys went to VS Code ("I tried pressing vvvvvvv but
  nothing happened … the vvvvvvv was written in vs code"). In that case
  test windows opened by an assistant had taken the foreground from the
  shown dashboard and then closed, which handed it to VS Code; any window
  that opens by itself can do the same.
- **Rejected:** a keyboard hook that swallows the first key (it would see
  every key typed anywhere); taking the foreground back whenever it is
  lost (that is the Alt+Tab problem again).

### Updates install by themselves

- **Decision:** `updates.autoInstall` defaults to `true`, also for files
  that don't have the field. A new version is downloaded, verified,
  installed and started with no click and no "available" notification; one
  "Updated to vX" note follows. Checks run 2–5 minutes after start and then
  about every six hours. Every safety rule stays: signature, trial run,
  rollback, never while the dashboard is up, a focus round runs or a
  fullscreen app is in front, and a version that was rolled back is not
  fetched again. The setting stays for those who want the click. (Owner:
  "it must autoupdate totally, without a single click.")
- **Why:** the owner does not want to tend the app. The signature and the
  rollback are what make that safe.
- **Rejected:** asking once ("install automatically from now on?"); a
  notification per stage.

### Tile headers: a gear instead of ⋮, and a dot that doesn't breathe

- **Decision:** the ⋮ button (next layout, the same as `V`) is gone from
  every tile. In its place a tile with settings has a gear that opens the
  settings screen on that widget's section. The header dot no longer
  pulses. (Owner: "remove the 3 dot menu from each widget, I think it's
  useless"; "if the blinking dot uses cpu, remove it.")
- **Why:** the pulse repainted 12.5 times a second for as long as the
  dashboard was up. Measured on a release build over 30 s (percent of one
  core, layouts everyday / clock / focus): 1.35 / 1.30 / 1.67 with the
  pulse, 0.05 / 0.00 / 0.10 without. A button on every tile that changed
  the whole dashboard was misleading.

### The settings screen has tabs, and each widget its own section

- **Decision:** four tabs (General, Widgets, Layout, Updates) instead of one
  long page. The Widgets tab has a section per widget, from
  `WidgetSpec::settings`, plus one per custom widget that declares secrets.
  A tile's gear and its OPEN SETTINGS button open that section,
  highlighted. A problem marks its tab. City, units and the clock's format
  moved into the time-and-weather section; the pomodoro's lengths and
  switches are on the screen now. (Owner: "make tabs instead of scrolling
  the page. give a tab to widgets setting … clicking on a widget setting
  icon should take it to it's own setting (highlighted)".)
- **Why:** widget options were crowding out the few general ones, and a
  tile that needed a token sent the user to the top of a long page.
- **Rejected:** a separate sheet per widget (the same fields in two
  places); custom widgets' free-form options on the screen (manifests don't
  declare them; only their secrets are known).

## Layouts by hand (2026-12-08)

### The Kotlin grid's editing, on the Rust grid

- **Decision:** tiles can be moved, resized, added and removed on the
  dashboard (`E`), with the Kotlin editor's behaviour: drag a tile to move
  it, drag from its bottom right (here also the right and bottom edges) to
  resize, an outline that snaps to the grid, the size shown in steps, a
  minimum size per widget, every change saved at once.
- **Kept from the Rust version:** the grid itself. The Kotlin grid was 12
  columns by 6 rows stretched over the whole screen, so a tile's shape
  depended on the monitor. The Rust widgets are drawn in fixed design
  pixels on 48 px steps and scaled as a whole (what keeps text readable
  from 10 to 32 inches, and what the small-screen fallback measures), and
  every existing layout and settings file is written in those steps. The
  editor adds room instead: two free steps around the tiles, growing after
  each drop at the edge.
- **Changed on purpose:** the Kotlin editor allowed tiles to overlap partly
  and marked them red. Here overlapping tiles make settings.json invalid,
  so a drop onto another tile is refused with the reason. During a drag
  only the outline and the tile's name plate move, not the widget.
- **A drag shows the grid alone.** From the first grid step until the drop
  the widgets and the background glows are not drawn. The outline is as
  large as the tile, so every step repaints a tile-sized area, and the
  software renderer redraws everything under it: 32 ms a step for the
  largest tile at 1920x1200, three quarters of it the widgets' text and the
  two radial gradients. Without them a step takes 7 ms. A click that only
  selects a tile hides nothing. Rejected: the whole tile following the
  pointer (a tile-sized repaint on every frame, 20% of a core even with
  the widgets hidden; the name plate follows instead), and an outline made
  of four thin edges (Slint keeps at most three dirty rectangles, so the
  four edges merge back into the tile's box).
- **Rejected:** pushing other tiles out of the way on a drop. The Kotlin
  app didn't, and a push the user didn't ask for is hard to predict on a
  free-form grid.

### Layouts are chosen by looking, not by name

- **Decision:** `L` opens a strip of layout cards under the dashboard;
  selecting a card shows that layout live, with the real widgets, and
  `Enter` keeps it. `1`-`9` jump to a layout; `V` still cycles.
- **Why:** nobody can tell "Sidecar" from "Console" by the name (owner,
  2026-12-08).
- **Rejected:** rendering every layout's real widgets small inside the
  cards. It would create every widget once per layout (seven layouts, up
  to three widgets each) on a software renderer to show text too small to
  read; the dashboard behind the strip is the true view, and the cards are
  block diagrams with the widget names.

### One thing has the keyboard

- **Decision:** the settings screen, a task sheet, the layout picker and
  the grid editor never share the dashboard. Opening the picker or the
  editor (from the tray, at any moment) closes a settings screen or task
  sheet; opening settings ends the picker or the editing. The list of keys
  (`F1`) takes every key but its own.
- **Why:** each of them owns the keys while it is open, and the dashboard's
  own keys are off meanwhile. Two at once left one drawn on top of the
  other with the keyboard in the one underneath, or nowhere.
- **A covered dashboard stays while the picker or the editor is open**, as
  it does with settings open: hiding ends them, and with them the undo
  steps and the way back from a deleted layout. Rejected: hiding anyway
  and saying so on the next show; nothing is lost by waiting, and the
  cost (a shown dashboard polls and holds back updates) is the one already
  accepted for settings.

### Tests drive a dashboard that has no window

- **Decision:** a `test-hooks` build can run with every Slint window as an
  off-screen buffer (`DWELL_TEST_HEADLESS`, `src/recovery/headless.rs`),
  and keys, pointer and snapshots are delivered inside the process.
- **Why:** the machine it is tested on is in use, often with the owner's
  own dashboard on screen. A test window takes the foreground from it, and
  synthetic input can land in another program. Off screen, the same UI
  code and the same partial repaints run, frame times and repainted pixels
  can be counted exactly, and nothing in Windows changes.
- **What it can't show:** anything about real windows (foreground, Alt+Tab,
  topmost, show latency). Those still need a real run.

## Linux (2026-12-09)

What works where, for users: docs/guide.md, *Dwell on Linux*. The table of
mechanisms: docs/reference.md, *Platforms*.

### One platform file per system behind the same names

- **Decision:** everything that asks the operating system for something
  lives in `src/win.rs` (Windows) or `src/unix/` (Linux), which export the
  same functions; `main.rs` loads one of them as `platform` and the call
  sites keep saying `win::`. The handful of other places with their own
  system code (the breadcrumb page, the fault handlers, the supervisor's
  wait, the command jail, SHA-256, random bytes, TLS) have an `os` module
  per system inside the file. A capability Linux can't offer returns the
  harmless answer (`foreground_is_fullscreen` false, `raise_own_window`
  nothing), so no caller asks which system it is on.
- **Why:** the daemon's logic (when to show, what covered means, what an
  exit code means) is the product and must not fork. macOS can be a third
  file; the names say what is wanted, not how Windows does it.
- **Rejected:** `cfg` at each call site; a trait object (nothing is chosen
  at run time).

### Linux adds no crates of its own except the TLS stack

- **Decision:** D-Bus through `zbus`, X11 through `x11rb`, Wayland through
  `wayland-client`: all three are already in the binary, through Slint's
  tray (`ksni`) and winit. New to the tree are `rustls` with `ring` (and
  `sha2`, `libc`, which were already there indirectly). `fontique`'s
  `fontconfig-dlopen` feature is turned on so a build needs no fontconfig
  headers or pkg-config: Dwell builds on a stock Linux with Rust and a C
  compiler only.
- **Why:** the Windows build's rule (no bundled TLS, no C toolchain) can't
  hold here: there is no system TLS that is the same everywhere, and
  native-tls would need OpenSSL's headers at build time and its exact
  version at run time. The system's certificate store is still the only
  trust decision (`rustls-platform-verifier`).
- **Rejected:** `keyring`, `notify-rust`, `global-hotkey`, `auto-launch`,
  `single-instance`, `user-idle` (each is a thin layer over zbus/x11rb
  calls that are a page of code here, and several pull GTK or a second
  D-Bus library); aws-lc-rs (needs CMake).

### The window: the compositor's fullscreen, closed when hidden, never on top

- **Decision:** on Linux the dashboard asks the window manager for
  fullscreen (`set_fullscreen`) instead of sizing itself to the monitor, is
  closed through Slint when hidden and opened again on the next show, and
  never asks to be above other windows. X11 or Wayland is winit's choice
  (Wayland when the session offers it). Software renderer only, as on
  Windows.
- **Why:** a window sized by hand sits under panels and docks, and Wayland
  gives a program no position to set. Wayland has no hidden state for a
  window, and a newly opened window is what compositors give the keyboard
  to, which a re-shown one can't ask for. "Always on top" doesn't exist for
  Wayland programs; a fullscreen window is stacked above the rest anyway.
  Slint forgets the fullscreen request with the window it closes but not
  the flag that says it was made, so each show clears the flag first;
  without that every second show was an ordinary window.
- **Cost:** each show builds the native window again (on Windows that cost
  a quarter second of blank screen with the GPU renderer; not measured on
  Linux hardware). The dashboard opens on the screen the compositor picks,
  not the one under the pointer.
- **Rejected:** layer-shell (not in GNOME, and winit doesn't offer it);
  XWayland forced by default (blurry on fractional scaling, and the session
  can lack it).

### The other screens go dark (Linux)

- **Decision:** while the dashboard is open, every other monitor shows a
  plain dark fullscreen window (`src/unix/curtain.rs`). `Esc` and the right
  mouse button work there too. Windows doesn't do this yet.
- **Why:** one lit screen beside the dashboard defeats a calm one (owner
  request, 2026-12-25). A second dashboard would mean two of everything the
  host drives: focus, editors, drag state.
- **How:** curtains open on all screens first, the dashboard last, then the
  curtain under it goes. The compositor gives the keyboard to the newest
  window and chooses the dashboard's screen, and a Wayland program can
  change neither. Open the dashboard after the curtains' first redraw,
  with an 80 ms fallback. GNOME can defer reporting which screen a
  curtain is on until another window opens. Waiting for every such
  notification previously delayed the dashboard by half a second.
- **Cost:** with several screens the dashboard opens a few frames later,
  and each dark screen holds its own pixel buffers while shown.

### "Covered" on Linux: lost the keyboard on a single screen

- **Decision:** nothing tells a Linux program which window is above which.
  The dashboard counts as behind another app when it had the keyboard, lost
  it, and there is only one monitor; then the same 60 seconds apply. A
  dashboard that never got the keyboard is left alone.
- **Why:** hiding a dashboard that is in plain view on a second screen is
  worse than leaving a covered one polling; a compositor may refuse the
  keyboard to a window that opened by itself, and that window is on top,
  not covered.

### Idle time: ext-idle-notify, then GNOME, then XScreenSaver; none means never

- **Decision:** the first that answers, for the whole run: Wayland's
  ext-idle-notify-v1 (its own connection, a one-second notice turned into
  a running count); `org.gnome.Mutter.IdleMonitor` over D-Bus;
  the XScreenSaver extension, in an X11 session only. With none, idle time
  reads as zero: the dashboard never opens by itself, a note says so on
  the first start and the About box keeps saying it.
- **Why:** there is no one call. XWayland's XScreenSaver counts input to
  X11 apps only, so under Wayland it would call someone typing in a native
  app idle; a wrong "idle" covers the screen of a person at work, a missing
  one only loses a convenience.
- **Rejected:** reading `/dev/input` (needs the `input` group, and is a
  keylogger's access); the KDE-only `GetSessionIdleTime` (KDE has
  ext-idle-notify).

### Fullscreen apps: detected on X11, left to idle inhibitors on Wayland

- **Decision:** on X11 the active window's `_NET_WM_STATE_FULLSCREEN` is
  read, as the foreground window's size is on Windows. On Wayland the
  answer is always "no": Dwell relies on ext-idle-notify not reporting
  idle while a player holds an idle inhibitor.
- **Why:** Wayland shows no program another program's windows. With the
  GNOME D-Bus fallback (GNOME before 48) inhibitors don't apply, and the
  guide says so.

### Dashboard shortcut registration

- Dwell reads `showShortcut` at startup and replaces the registration when
  the preference changes. The default is `Ctrl+Alt+Space`. Windows uses
  RegisterHotKey and X11 grabs the key with Caps Lock and Num Lock variants.
- The Linux installer provides `dwell.desktop`. Wayland sessions use that
  identity with the GlobalShortcuts portal and display the desktop's grant.
  Each binding has a dedicated connection so changing or clearing the key
  retires the previous session. Late callbacks from older sessions are ignored.
- The desktop controls approval. On systems without portal support the
  user can assign `dwell show` in desktop settings.
- GNOME can approve identical bindings for multiple apps. Check actual
  accelerator arrays when Settings opens. Only a fresh install records
  pre-existing app conflicts. After a matching grant, consume that record
  once and confirm before replacing any keys. Preserve other shortcuts,
  skip system/custom keys and roll back failed live rebinds.

### The tray is the desktop's StatusNotifierItem; Dwell is usable without one

- **Decision:** the tray icon is Slint's (`ksni`, StatusNotifierItem).
  Where no tray host runs (GNOME without the AppIndicator extension), Dwell
  starts and runs without an icon; `dwell --show` opens the dashboard and
  `S` there opens the settings. The icon is shown once a host answers,
  however late: Dwell asks every second for the first minute, then every 15.
- **Why:** it is the one tray protocol all current desktops but stock
  GNOME implement. The old XEmbed tray is X11-only and gone from most
  panels. The wait is there because GNOME starts login apps before its
  extensions, and Slint registers an icon once and never tries again.

### Secrets in the Secret Service; no keyring means no secret, never a file

- **Decision:** `CredentialStore` on Linux talks to
  `org.freedesktop.secrets` (GNOME Keyring, KWallet, KeePassXC) with zbus:
  items in the default collection, found by attributes (`application`,
  `namespace`, `id`), labelled `Dwell:<id>` as in Credential Manager. The
  Kotlin app's entries (`secret-tool`'s `application ScreenSaverApp`) are
  read for migration. When no service owns the name, or the keyring is
  locked, `set` and `get` fail with a sentence that says which, and what to
  do; a locked keyring is asked to show its own unlock prompt, and Dwell
  does not wait for it.
- **Why:** it is the Credential Manager of the Linux desktop. Falling back
  to a file would put a token in plain text in exactly the place
  `{"secret": ...}` exists to keep clean, and the user would never know.
- **Plain session:** values cross the session bus unencrypted. The bus is
  a socket only the user's processes can open, and any of those can ask
  the keyring for the value anyway; the encrypted session would add
  big-number and AES crates to hide it from nobody.
- **Rejected:** the `keyring` crate (a second D-Bus stack or libsecret);
  `secret-tool` (not installed everywhere, and the value would pass
  through a pipe to another program); an encrypted file with a key in the
  same folder (theatre).

### One instance by a file lock; launches talk over a socket

- **Decision:** `$XDG_RUNTIME_DIR/dwell/` (mode 0700; `/tmp/dwell-<uid>`,
  checked to be ours, when there is no runtime directory) holds
  `instance.lock`, held with `flock` by the supervisor, the datagram
  socket `control.sock` the daemon listens on for `show` and `update`,
  and the breadcrumb page `crumbs.<pid>` (a file mapped by supervisor and
  daemon). A sender retries for four seconds, because the supervisor holds
  the lock before its child listens.
- **Why:** the kernel drops a lock when its process ends, however it ends,
  as Windows does a mutex; a PID file doesn't. The runtime directory is
  per user, private, and emptied at logout.
- **Rejected:** a D-Bus name (no session bus, no single instance); abstract
  sockets (no file permissions, shared across the network namespace).

### Session end and crashes: signals instead of window messages and SEH

- **Decision:** SIGTERM, SIGHUP and SIGINT mean "quit as from the tray":
  the daemon saves and exits 0 (or is ended with code 1 after the grace
  period), and the supervisor, which gets the same signal from the session,
  passes it on and never restarts. SIGSEGV, SIGBUS, SIGILL, SIGFPE and
  SIGABRT are caught on an alternate stack, recorded in the breadcrumb
  page and end the process with 128 + the signal number; the supervisor
  reads a child killed by a signal the same way. A panic exits with 101
  and a daemon ended as stuck with 102, because Unix exit codes are 8 bits.
  129, 130, 137 and 143 (HUP, INT, KILL, TERM) count as "someone meant it".
  A widget's command runs in its own process group, which is killed as a
  whole; there is no memory cap on it (Windows uses a job object).
- **Why:** these are what a Linux session sends and what a shell reports.
  There is no crash dialog to suppress and no fault reporter to wait out.
- **Not done:** a memory limit for commands (cgroups need systemd's
  cooperation; `setrlimit` limits address space, which breaks runtimes that
  reserve a lot of it).

### Start at login: an XDG autostart file

- **Decision:** **Start at login** writes or removes
  `~/.config/autostart/dwell.desktop` (`Exec="<path>" --daemon`), rewritten
  at each start like the Run key in case the file moved.
- **Why:** every desktop environment reads it. Dwell needs the graphical
  session, which a systemd user unit only gets with per-desktop wiring.

### Updates on Linux: same signature, assets named per system

- **Decision:** a build looks for `dwell-<version>-linux-x64` (or
  `-linux-arm64`) plus `.sig`, as Windows looks for
  `-windows-x64.exe`; a system with no asset is never offered an update.
  The signature scheme, key, trial and rollback are unchanged. The swap is
  the same renames (`dwell.previous`, `dwell.new`, no `.exe`), which Linux
  allows on a running program. The release workflow builds a Linux binary
  into the same unsigned draft; nothing signs it yet, so no Linux user is
  offered anything until the owner signs one.
- **Why:** one release, one key, one page; an asset a system can't run
  must not be offered to it.
- **Owner's step, not done:** `scripts/release.ps1` signs the Windows exe
  only. Signing the Linux file needs the same `dwell update sign` run on
  it with the private key, and the `.sig` uploaded beside it.

## Now playing (2026-12-09)

For users: docs/guide.md, *Now playing*. How it works: docs/reference.md,
*Now playing*. The pattern for the next widget of this kind:
docs/widgets.md, *Controls that act on something else*.

### The music controller is built in, not a custom widget

- **Decision:** widget `media` is compiled into Dwell. (Owner, asked
  "external widget or direct internal?": "built in".)
- **Why:** it was first built as a custom widget, and that showed the
  limits. A custom widget gets its data from a script or a command; the
  only way to reach Windows' media sessions from there is PowerShell, and
  one run cost about 2.3 s (starting PowerShell, loading WinRT, compiling
  the volume interface). So the tile polled every 10 s, was up to 10 s
  behind, and every press of play or a slider took another 2.3 s to
  happen. It also had to be approved (ALLOW) because it ran a command, and
  it wrote covers to a cache folder. Built in, Windows calls Dwell when
  something changes, a press takes effect at once, there is nothing to
  approve, and nothing is written.
- **An exception to** *Four built-in widgets* above ("everything else is
  meant to be a custom widget"): this one needs the system to call it
  back, which a custom widget cannot have.
- **Not done:** the custom-widget API gained nothing for this. Giving
  scripts a media API would have meant designing a second, public,
  never-to-be-removed surface for one widget.

### WinRT through the `windows` crate that was already there

- **Decision:** the Windows source uses the `windows` crate (0.62) for the
  media sessions (`Media.Control`), the cover stream (`Storage.Streams`)
  and Core Audio. No new crate: `windows` was already compiled for Slint's
  font code, and `image` (the cover decoder) for Slint's images; both are
  now direct dependencies with more features on.
- **Why not `windows-sys`:** it has no WinRT at all, and WinRT by hand
  means writing the vtables, `HSTRING`s and async completion handlers
  ourselves. The `windows` crate's wrappers are safe functions, and its
  blocking `join()` is all the async this needs.
- **GNU toolchain:** works as is (`windows` links through import
  libraries it brings along; nothing from the MSVC SDK).
- **Cost, measured:** see the numbers under *What it costs* below.
- **Never:** shelling out to PowerShell, here or as a fallback. A Windows
  too old for the API (before 10 1809) gets a tile that says so.

### One worker thread; the UI thread never asks the system anything

- **Decision:** a thread named `media` owns the source. Windows' and
  D-Bus's callbacks only tell it "something changed"; it re-reads and wakes
  the UI. Commands queue to it.
- **Why:** every one of these calls can block on another program (a player
  that hangs holds its answer). On the UI thread that is a frozen
  dashboard.
- **While no tile is on screen it reads nothing.** Changes are remembered
  as one flag and read at the next show. A track changing every three
  minutes while the dashboard is hidden all day would otherwise decode a
  cover each time for nobody.

### A press is shown before the player confirms it

- **Decision:** play / pause, seek, volume and mute change the tile at
  once; the player's next report replaces the guess, and a guess nobody
  confirms in 2.5 s is dropped. A refusal or failure is said in the tile
  for 6 s.
- **Why:** players take from 50 ms to over a second to report back. A
  button that reacts a second late gets pressed twice, which undoes it.
- **Dimmed, not disabled:** a button the player doesn't offer right now
  can still be pressed, and the answer is shown (the house rule for
  forms, applied to transport buttons). What players report as "enabled"
  is not always true either.

### The volume: polled once a second, only while a tile is visible

- **Decision:** the volume and mute are read once a second while a tile
  is on screen, and right after each command.
- **Why:** being told of a change needs a COM callback object
  (`IAudioEndpointVolumeCallback`, and `IMMNotificationClient` for a
  change of device), which means the `windows` crate's `implement` macro
  and its proc-macro crate, for something a one-second look covers. The
  look costs nothing measurable.
- **Dragging updates system volume immediately.** On Linux the owner
  chose the same scope as Windows, the current default output. A player
  switch changes the transport controls only. The worker uses the Rust
  `pulseaudio` protocol crate with the local PulseAudio or PipeWire socket.
  It resolves the current device for each operation and preserves the
  channel balance. This also works with Chromium's fixed MPRIS volume.
  A private PipeWire test switches between two virtual outputs and reads
  the mixer while dragging, checking that the application's own level
  stays unchanged.

### Linux players without MPRIS

mpv can publish a title through its PipeWire playback stream while
only paused browsers appear on the session bus. Now Playing reads that
metadata on the visible tile's volume tick. It keeps a single entry
when the player also offers MPRIS and retains the player interface for
controls. An audio stream can only report status and metadata. Dwell
keeps the volume controls available and sends no playback commands
for that entry. This requires no changes to mpv or its sandbox.

### Not in any built-in layout, and no settings

- **Decision:** the widget is offered in the grid editor's list only, and
  has no settings section and no gear.
- **Why:** the built-in layouts are full and each has a purpose; a music
  tile belongs where its user wants it. Nothing about it needed choosing:
  which player is a button on the tile, not a setting.

### Linux covers from the web are fetched

- **Decision:** when a player's `mpris:artUrl` is an `https://` address
  (Spotify's is), Dwell downloads that picture: once per track, at most
  4 MB, on a thread of its own, never saved. `http://` and other schemes
  are ignored; `file://` covers are read from disk.
- **Why:** without it the most used Linux player has no cover. The
  address comes from the player the user is running and points at the
  picture that player is already showing.
- **To confirm:** this is the one place the widget makes a network request
  on its own. See Open questions.

### What it costs

Measured on the development PC, optimised builds, off screen
(`DWELL_TEST_HEADLESS=1920x1200`), 60 s each, CPU as a share of one core.

- **Dependencies:** no new crate. `windows` 0.62 gains nine features and
  `image` becomes a direct dependency with `png` and `jpeg` (both were
  being compiled already).
- **Exe:** 22,186,496 bytes (v0.1.3) to 22,434,304: +248 KB, 1.1 %.
- **Compile time:** the `windows` crate alone, built by itself, takes 88 s
  instead of 63 s with the extra features (opt-level "s", one codegen
  unit). It compiles beside other crates, so a clean release build is not
  25 s longer; that build took 14 min 20 s.
- **On screen, a track playing:** one repaint a second of about 2,200
  pixels (the bar and the time), 0.5 to 1 ms each. CPU 0.44 % against
  0.31 % for a layout without the tile in the same run; the difference is
  near the noise of the measurement (other runs of the same states spread
  by 0.1 to 0.2 %).
- **On screen, paused or nothing playing:** no repaints. CPU 0.16 to
  0.21 %, not distinguishable from a layout without the tile.
- **Dashboard hidden:** no repaints, and the worker thread is blocked on
  its queue. CPU 0.08 to 0.10 % with the tile in the layout, 0.03 to
  0.10 % without: the same.
- **A full frame** of a layout with one card: 75 ms (the software
  renderer's cost for 1920 x 1200; the tile adds nothing to speak of).
- **The system calls** (real Windows source, read only): opening the
  session manager 28 ms once; a read with no sessions 0.2 ms; the first
  volume read 8 ms.

### Tested against stand-ins, not yet against real players

- **What was run:** the tile, its model and the worker against a scripted
  source (every state, every button and both sliders, a refusal, a command
  nobody confirms, a volume change from outside, a track change, two
  players). The Linux source against two stand-in MPRIS players on a
  private session bus, end to end. The Windows source for real, but read
  only, and at a moment when nothing was playing.
- **What was not:** a real Windows player. The tests may not start, stop
  or seek the owner's music or move the PC's volume, so the Windows
  commands (play / pause, skip, seek, volume, mute), the cover stream and
  the timeline of a real session have compiled and been read through, not
  been seen working. Real Linux players (Spotify, browsers) likewise.

## Open questions

Defaults in the code that the owner has not confirmed:

1. **Safe mode survives a reboot.** It is stored in `recovery.json` and lasts
   until **Try again normally** or a new version. Should a restart of the PC
   (or a day passing) end it?
2. **Installs are held back during a focus round.** An update waits until a
   pomodoro focus round ends, because a restart would bring the round back
   paused. Is that the wanted trade-off for long rounds?
3. **Release signing tools ship inside every exe.** `dwell update keygen`,
   `sign` and `verify` are in the normal build. Move them to a separate
   tool or a build feature?
4. **One global counting allocator for the 128 MB script cap.** The whole
   process's allocations go through a counting allocator (in
   `src/custom/script.rs`) so a script's thread can be capped. Acceptable,
   or limit the cap to a separate allocator or process?
5. **Any declared secret may go to any declared host.** A widget's secrets
   are not tied to particular hosts in its `network` list. Should the
   manifest pair each secret with its hosts?
6. **No keyless URL-only example.** The examples are a script, a URL source
   that needs a token, and a script; there is no example of the simplest
   case, a public JSON API with only a `map`.
7. **Releases.** The guide and README point to the GitHub releases page,
    which has no release yet (`dwell update check` answers "no published
    release found (HTTP 404)").
8. **Now playing downloads Linux covers.** A player's `https://` cover
   address (Spotify) is fetched once per track (docs above, *Linux covers
   from the web are fetched*). Keep, or show no cover for such players?
9. **Now playing is in no built-in layout.** It is only in the grid
    editor's list. Should Everyday or Focus carry it?
