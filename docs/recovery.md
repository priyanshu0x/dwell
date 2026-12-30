# Crash recovery

**Who this is for:** anyone who wants to know exactly what Dwell does after
a crash, and developers changing it. The short version for users is in the
guide: [If Dwell crashes](guide.md#if-dwell-crashes). The last section,
*Testing*, is for developers only.

Dwell runs all day. If something crashes it (a custom widget's UI that
breaks Slint's renderer with some live data, or a bug in Dwell), it comes
back by itself, works out what probably caused it, and stops whatever keeps
crashing it, without losing the pomodoro timer, settings or caches.

## How it works

A daemon launch (`dwell`, `--daemon`, `--show`, the start-at-login entry)
starts a small **supervisor**: the same exe, doing nothing but holding the
single-instance claim and waiting. It starts the real daemon as a child
process (`dwell --child`) and watches its exit code.

| Daemon exit | Supervisor does |
|---|---|
| 0 — tray **Quit** | stops. (Quit also flags itself in shared memory, so even a crash while quitting isn't restarted.) |
| 1 — Task Manager *End task*, `taskkill`; `0xFFFFFFFF` — PowerShell `Stop-Process`, .NET `Kill` | stops: someone meant it. |
| 10 — asked to restart ("Try again normally") | starts it again at once. |
| 11 — an update was installed | starts the new version on trial (see [updates](updates.md)). |
| Windows logoff / shutdown | stops. A hidden window hears `WM_QUERYENDSESSION`, and `SM_SHUTTINGDOWN` is checked before any restart. |
| anything else (a panic: `0xD3E10001`; an access violation; stack overflow; 3 = couldn't open its window or tray) | a crash: log it, apply the rules below, restart. |

**No crash dialogs.** A Windows "has stopped working" box or a
Just-In-Time debugger prompt (Visual Studio registers one) keeps the dead
process alive until someone clicks, so the supervisor would never see it
exit. Every Dwell process (supervisor, daemon, CLI, the custom-widget
preflight checker) therefore starts by setting its error mode
(`SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX`,
inherited by the processes it starts), asking WER for no UI, and installing
an unhandled-exception filter; and it never lets a panic reach Rust's
abort, which on Windows is a fail-fast that goes straight to WER and the
JIT debugger past any filter:

| What happens | How the process ends | Exit code |
|---|---|---|
| Rust panic (release builds) | the panic hook records message and location, then `TerminateProcess` | `0xD3E10001` |
| access violation, stack overflow, any exception raised by non-Rust code | the exception filter records the code, then `TerminateProcess` | the exception code (`0xC0000005`, `0xC00000FD`, ...) |
| a fail-fast raised by foreign code (can't be caught in-process) | the supervisor's watchdog: a daemon that stopped its once-a-second beat while a fault reporter (`WerFault.exe`, the JIT debugger) runs is ended, along with its own reporter | `0xD3E10002` |

Measured: a panic, a null-pointer write and a stack overflow each ended the
daemon within a second, with no dialog and no Windows Error Reporting
event, and it was back after the policy's delay.

If the supervisor itself is ended, the daemon notices and quits cleanly
(saving the pomodoro timer), so there is never a Dwell without a supervisor
or two dashboards.

**Why a supervisor process.** Windows' own restart support
(`RegisterApplicationRestart`) only acts after 60 s of uptime and only for
crashes Windows Error Reporting handles, which a Rust `panic = "abort"`
fail-fast mostly bypasses; a scheduled task or service is heavy and needs
rights. A second process of the same exe needs nothing to install or ship.
It loads no UI and reads no settings. Measured cost: see the README.

**A crash while the dashboard is up.** The process's windows go with it, so
nothing dead stays on screen. The new daemon starts hidden and treats the
idle stretch under way as already handled: the dashboard comes back only
when you ask for it, or after you have used the PC and gone idle again. A
silent notification says Dwell restarted, and the dashboard shows the same
note the next time it opens.

**What survives.** Everything Dwell already persists: settings, caches,
the pomodoro timer (saved every 30 s and on every change). As after any
restart, a running focus round comes back paused; breaks carry on.

**On Linux** the supervisor and the rules are the same; the signals differ.

| Daemon exit | Supervisor does |
|---|---|
| 0 | stops. |
| 1; 129, 130, 137, 143 (ended by SIGHUP, SIGINT, SIGKILL, SIGTERM: `kill`, a system monitor, the session ending) | stops: someone meant it. |
| 10, 11 | as on Windows. |
| 3 after the event loop became ready, with the Wayland socket missing or refusing connections | stops quietly. The display can disappear before SIGTERM arrives. No crash notice, restart, quarantine or update rollback. |
| logout / shutdown | the session sends SIGTERM to both processes. The daemon quits as from the tray (saving first); the supervisor passes the signal on, waits five seconds, and never restarts. |
| anything else (101: a panic; 139: SIGSEGV; 134: SIGABRT; 135, 132, 136; 3) | a crash: log it, apply the rules, restart. |

There are no crash dialogs to suppress. Fatal signals are caught on a
stack of their own (so a stack overflow is caught too), recorded in the
breadcrumb page, and end the process with 128 + the signal number. A
daemon whose beat stops for 30 seconds is ended as stuck (code 102). The
breadcrumb page is a file in `$XDG_RUNTIME_DIR/dwell/` mapped by both
processes. A widget's command runs in its own process group and is killed
as a group; it has no memory cap on Linux.

## The rules

| | |
|---|---|
| Restart delay | 1 s, 5 s, 15 s, 30 s, 60 s for the 1st, 2nd, ... crash within 10 minutes |
| Safe mode | 3 crashes within 10 minutes that no quarantine explains |
| Give up | 3 more crashes in safe mode within 10 minutes: the supervisor stops and shows one message box with the crash log's path |
| Quarantine | a custom widget with suspicion 2 within an hour (below) |

**Finding the culprit.** The daemon keeps a breadcrumb in a page of memory
shared with the supervisor: which custom widget is compiling its UI or
taking new data, which built-in widget is updating, drawing or running in
the background, whether the dashboard is up and which custom widgets are on
it, and when each last changed. A write is a few memory stores, no disk.
The page outlives the crash, and the panic hook adds the panic message and
location before `panic = "abort"` ends the process.

- A custom widget named by the breadcrumb: suspicion 2, quarantined at
  once.
- A crash with no breadcrumb while the dashboard was up happened while
  painting. The one custom widget whose tiles or data changed in the last
  3 s gets 2; every other custom widget on screen gets 1, so repeats add up.
- Built-in widgets are **never** quarantined. A built-in named by the
  breadcrumb is named in the notice ("it closed while the Calendar widget
  was updating"); in safe mode it is paused and its tile says so, while the
  others keep running.

A quarantine counts as the crash's explanation, so it doesn't count towards
safe mode: one bad widget costs one restart, not safe mode.

## What you see

- **A quarantined custom widget.** Its tile: "stocks crashed Dwell — it
  crashed Dwell twice, so it isn't loaded. The other widgets are fine."
  **Try again** loads it again (if it crashes again it is turned off again
  after one restart); **Open folder** to fix it.
- **Safe mode.** A tray notification, an amber line at the bottom of the
  dashboard ("Safe mode · Dwell crashed repeatedly (3 crashes in 10
  minutes; last: ...). Custom widgets are off.") with **Try again normally**
  and **Crash log**, the tray item *Safe mode · Try again normally* and a
  tooltip line. Custom tiles say "Off in safe mode"; paused built-ins say
  "Calendar is paused". If the crashes came while the dashboard was up and
  nothing explains them, safe mode also stops opening the dashboard on idle
  (it still opens from the hotkey or tray). Safe mode lasts until you choose
  Try again normally (which restarts Dwell) or a new version is installed.
- **Crash log.** `crash-log.txt` in the data directory, opened from the
  tray (*Open crash log*, shown once there is one). One entry per crash:
  time, version, exit code and its meaning, normal or safe mode, dashboard
  visible or hidden, uptime, the breadcrumb, the panic message and location
  (scrubbed: quoted values, URLs, long tokens and your profile path are
  removed), and what the supervisor did. Capped at 64 KB, oldest entries
  dropped first. Never sent anywhere.

recovery.json in the data directory holds the state between processes
(crash times, suspicion, quarantined widgets, safe mode). Deleting it
resets everything.

## Testing

Unit tests cover the rules (`src/recovery/policy.rs`), the breadcrumb page
(`crumb.rs`) and the log (`log.rs`). For a real crash, build with the
`test-hooks` feature (`cargo build --profile testhooks --features
test-hooks`; never part of a normal build) and write triggers to
`crash-test.txt` in a throwaway data directory, one per line (the file is
re-read every half second, so a test can change it while Dwell runs):

- `custom <id> <phase>` panics when that custom widget enters the phase
  (`compile`, `data`); `builtin <id> <phase>` the same for a built-in
  (`update`, `render`, `background`). The breadcrumb is set as in a real crash.
- `after <seconds> [panic|fault|overflow|hang|hang-reporter]` acts from the
  once-a-second tick, with no breadcrumb, once the daemon has run that long:
  a panic (the default), a write through a null pointer, a stack overflow.
  `hang` stops the tick and the heartbeat for good, as a daemon stuck behind
  a crash dialog would be; `hang-reporter` also starts a stand-in fault
  reporter as the daemon's child.
- `script <id>` panics on that custom widget's script thread while its data
  script runs (the crash log then names the widget, "running its script").
- `startup <version>` panics as that version starts.
- `invoke <action> [arg]` runs once and is removed from the file: the
  callbacks the tray and tiles use, so tests never send synthetic clicks.
  Actions: `quit`, `check-updates`, `update`, `leave-safe-mode`,
  `open-widgets-folder`, `open-crash-log`, `choose-layout`,
  `arrange-layout`, `show`, `hide`, `settings [widget id]`,
  `settings-tab <n>`, `settings-save`, `forget-idle`, `try-again <id>`,
  `covered <seconds>` (as if the dashboard had sat behind another window
  that long and still did; `covered 0` ends it), `state <file>` (writes
  what is open: visible, picker, editing, settings, the layout),
  `media-state <file>` (Now Playing status and app),
  `media-track <file>` (displayed track title),
  `media-art <file>` (loaded image width and height), and
  `tile-act <tile index> <action>` for a custom tile's button (action 1 is
  Retry, 3 is Allow).
- The dashboard itself is driven the same way, inside the process (Slint's
  `dispatch_event`), so nothing goes through Windows, no other program can
  receive it, and the window need not be in front or even uncovered:
  `invoke key <name or character> [shift] [ctrl]` (names: `esc`, `enter`,
  `tab`, `del`, `backspace`, `f1`, `left`, `right`, `up`, `down`, `space`),
  `invoke type <text>`, `invoke mouse down|move|up|click <x> <y>` (window
  pixels, as in a snapshot), `invoke sweep <x0> <y0> <x1> <y1> <period ms>
  <seconds>` (a held drag back and forth, for measuring what a drag costs)
  and `invoke snap <file.png>` (what the window draws, without reading the
  screen; `<file.png>.ms.txt` gets the time one full frame took),
  `invoke size <width> <height>` (the window's size in pixels). All the
  `invoke` lines found in one tick run in order, in that tick.

Environment variables read only by a `test-hooks` build:

- `DWELL_TEST_INCHES=<diagonal>` sets the monitor size for headless
  tests. Omit it to exercise the unknown-size fallback.
- `DWELL_TEST_HEADLESS=<width>x<height>`: every Slint window is an
  off-screen buffer of that size (`src/recovery/headless.rs`). Nothing is
  created in Windows, so a test can run while the screen is in use: it
  can't take the foreground or receive input. The daemon, the tray's
  callbacks, the tick and the partial repaints are the real ones. `invoke
  stats <file>` writes the frames drawn, the time spent drawing them and
  the pixels repainted since the last call. Window behaviour (foreground,
  topmost, Alt+Tab) is not covered: with no window, the dashboard is never
  "covered" unless `invoke covered` says so.

- `DWELL_TEST_FAULT_REPORTER`: the path of a harmless program whose file
  name the supervisor then treats as a fault reporter, so the watchdog for a
  daemon stuck in Windows' fault reporting can be tested with no crash
  dialog on screen. `DWELL_TEST_FAULT_REPORTER_ARGS` holds its arguments.
- `DWELL_TEST_MEDIA=<file.json>`: the now playing widget reads this file
  instead of asking the system (`src/widgets/media/fake.rs`), so no real
  player or volume is touched. Fields: `players` (each `key`, `app`,
  `title`, `artist`, `album`, `playing`, `position` and `length` in
  seconds, `can_seek`, `no_next`, `no_previous`, `stream_only` to simulate
  a player without playback controls, `cover`: an image file),
  `current` (index), `volume` (0..1, absent for none), `muted`,
  `unavailable` (the message of a system with no source), `refuse` (every
  command fails with this message) and `ignore` (commands are accepted and
  change nothing). The file is read again when it changes. Commands are
  appended to `<file>.log`, one per line (`<key> Seek(123.4)`). System
  volume and mute have no player key (`- Volume(0.5)`, `- Mute(true)`).
- `DWELL_TEST_LINK_LOG`: a file that gets each link a click would have
  opened. A `test-hooks` build never opens a browser, with or without it.
- `DWELL_TEST_RUNNING_EXE` (with `DWELL_TEST_INSTANCE`): the exe a launch
  with no arguments takes for the running, possibly older, Dwell, instead
  of looking through the process list, which would find the owner's real
  one. `DWELL_TEST_HANDOVER_LOG`: a file that gets the hand-over's messages
  instead of message boxes (docs/updates.md, A newer exe opened by hand).
- `DWELL_TEST_FOCUS_NO_ATTACH`: skips the middle step of taking the keyboard
  focus, so the last resort can be tested (see `focus_own_window` in
  `src/win.rs`).

See `src/recovery/testhooks.rs`.
