# Dwell behaviour reference

**Who this is for:** people who want the exact behaviour behind the
[user guide](guide.md): every setting and its edge cases, how Todoist and
calendar feeds are kept in step, how the stage is sized per screen, what
the first-run import takes. Developers changing Dwell start here too. If
you just want to use Dwell, the [user guide](guide.md) is shorter.

Links to #sections point within this page; docs/... paths are relative
to the repository root.
## Overview

- Tray daemon with idle auto-show; a fullscreen app in the foreground
  suppresses it, and the dashboard opens once that app goes away if the
  machine is still idle.
- Before an automatic show, a worker checks for video holding the display
  awake. Windows reports display requests through `SystemExecutionState`.
  GNOME reports per-application idle inhibitors, including Chromium's
  `Video Wake Lock`. On other Wayland desktops the compositor handles
  inhibition. The check applies even when Now Playing is absent and does
  not inspect browser tabs. A manual show always works.
- The dashboard is topmost only while it is the foreground window
  (`win::spawn_foreground_watch`, an `EVENT_SYSTEM_FOREGROUND` hook): when
  another window takes the foreground (Alt+Tab, the Windows key, a click on
  another monitor, a notification) it drops behind that window, and it is
  topmost again when it is activated or shown. It stays in Alt+Tab. Left
  behind an app on its own monitor for 60 s it hides (not while the
  settings screen, the layout picker or the grid editor is open, not when
  the app in front is on another monitor); an idle timeout brings a dashboard that is not in front to the
  front. The `--dev` window is an ordinary window and is left alone.
- **On top means it has the keyboard.** After every show the host checks at
  120, 300, 600 and 1000 ms that the dashboard is the foreground window and
  holds the keyboard focus of its thread (`win::own_window_has_keyboard`),
  and asks again if not (`confirm_front`); it stops at the first check that
  passes, so a later switch away is the user's. While nobody is at the
  machine (idle past the timeout) a shown dashboard that is not in front is
  brought to the front on every one-second tick, so a window that opened by
  itself meanwhile doesn't get the first keys of whoever comes back.
- The configured shortcut (default `Ctrl+Alt+Space`) or a tray click opens the dashboard at any time, on the
  monitor the pointer is on. If another program holds the shortcut, a
  notification says so once per start (not after a crash restart) and the
  tray item drops the shortcut from its label.
- When the dashboard opens, it renders its own fitted widgets once and
  fades in that frame over 240 ms. The temporary image stays in memory
  and is released after the transition. A surface above 9,437,184 pixels
  or an unavailable snapshot opens directly to the live scene.
  On Wayland, Dwell waits up to 160 ms for the compositor to report
  the fullscreen output and for Slint to adopt its pixel dimensions.
  This keeps the temporary window size out of the opening animation.
- The first start (the one that creates settings.json) says where Dwell
  went: a tray notification ("Dwell is running in the tray", how to open
  the dashboard, the idle time) and a welcome note on the dashboard with
  the main keys and where settings are.
- One instance per Windows session. Launching it again while it runs does
  not start a second tray icon: `--show`, or a launch with no arguments at
  all (double-clicking `dwell.exe` again), asks the running copy to open its
  dashboard; `--daemon` (what start at login uses) just exits. `--dev` windows and
  screensaver (`/s`) sessions are exempt. (A named mutex detects the running
  copy; a named auto-reset event carries the "show" request, so no window or
  message hook is needed.)
- Sized for the screen it is on, from 10" tablets to 32" monitors (see
  [Screen sizes](#screen-sizes)).
- The dashboard shows a **layout**: a grid of widget tiles (see
  [Layouts](#layouts)). Five widgets are built in: time + weather, in four
  variants (Sidecar, Console, Clock, Weather) following
  `mockups/combined-widget-v2`, [todos](#todos), [pomodoro](#pomodoro),
  [calendar](#calendar) and [now playing](#now-playing) (in no built-in
  layout; added in the grid editor);
  tiles for widgets not ported yet draw as tidy placeholders.
- Layouts switch by hand (tray, `V`, the settings screen) or by a weekly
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
  geocoded coordinates, so the place search runs once per city. With no
  `location.city` set nothing is fetched: the clock runs and the weather part
  says "Set your location" with a button that opens the settings screen.
- Units: `units` is `"metric"` (default; °C, km/h, visibility in km) or
  `"imperial"` (°F, mph, miles). Readings are fetched and cached in metric
  and converted when drawn, so both weather services agree and switching
  needs no new request.
- Restarts itself after a crash, within a second or two, through a small
  supervisor process of the same exe; a custom widget that crashes it is
  turned off (its tile says so, with Try again), and repeated crashes lead
  to a safe mode instead of a crash loop. `crash-log.txt` records each crash.
  See [docs/recovery.md](recovery.md).
- Updates itself from GitHub releases when you click *Update to vX…* in the
  tray: downloads, checks an Ed25519 signature, swaps the exe, restarts,
  and rolls back if the new version doesn't start. Builds trust the owner's
  release signing key (`TRUSTED_KEYS`); a build with none says updates are
  not configured. See
  [docs/updates.md](updates.md).
- Tray menu: show, a warning item when settings.json has a problem (opens
  the file), the pomodoro's next step (start, pause, resume, skip a break), a
  Layout submenu (every layout, the one on screen checked, plus "Choose with
  a live view…", "Move and resize tiles…", "Edit layouts in settings.json…"
  and "Open widgets folder"), "Settings…" (shows the
  dashboard with the settings screen open), "Open settings.json…"
  (writes the defaults first if the file was deleted), start at login (its
  own `DwellRs` Run-key value, separate from the Kotlin build's), check for
  updates (and the update itself when there is one), safe mode's Try again
  normally, the crash log once there is one, about (version, how to open the
  dashboard, the settings path), quit. The tooltip names the
  layout on screen, the next scheduled change and a running pomodoro; a dot
  on the icon marks a running timer (white) or one waiting for you (amber).

Keys while the dashboard is open: `Esc` hide, `V` next layout (`Shift+V` previous), `S` or
`Ctrl+,` settings, `Ctrl+R`
refresh widgets, `Ctrl+X` / `Ctrl+Q` hide, `F1` or `?` help. Right-click also hides it. While a text field has focus (adding or
editing a task) keys go to the field. `Esc` closes the innermost thing first:
the field, then an open task sheet, the settings screen, the layout picker
or the grid editor, and only then the dashboard. While the list of keys
(`F1`) is up, only `Esc`, `F1` and `?` do anything.

## Settings screen

A sheet on the dashboard (`ui/settings.slint`, `src/settings_ui.rs`,
`src/settings/form.rs`). It is a second way to edit settings.json, not a
second store: it opens from the file's current settings, saves by patching
the file and then takes the change in through the same reload as a hand
edit.

- **Opens** with `S` or `Ctrl+,`, the **SETTINGS** label in the top right
  corner, the tray item **Settings…** (shows the dashboard first), and the
  screen-saver argument `/c`: on the General tab. The gear in a tile's
  header and a tile's **OPEN SETTINGS** button
  (`HostApi.widget-settings(id)`) open it on the Widgets tab, scrolled to
  that widget's section, which is tinted. Only tiles with a section have a
  gear: the built-ins that have settings (all but now playing), and a
  custom widget whose manifest declares secrets. Hiding the dashboard
  closes the screen without saving.
- **Tabs.** GENERAL, WIDGETS, LAYOUT, UPDATES (`form::TABS`). A click,
  `Ctrl+Tab` / `Ctrl+Shift+Tab` from anywhere on the screen, or Left/Right
  while no control has the keyboard. Rust keeps every row's entry and
  problem and hands Slint one tab's rows, so what was typed survives a tab
  switch. The card has one height for every tab.
- **Rows.** General: Open after (`idle.timeoutSeconds`, typed in minutes;
  `90s` and `0,5` are understood), Start at login, and the links open
  settings.json and open the guide. Widgets: one section per widget from
  `WidgetSpec::settings` (time-weather: City `location.city`, Units `units`,
  `clock.hour24`, `clock.seconds`, `clock.date`; calendar: `provider`,
  `icsUrl`; todos: `provider`, `apiToken`, `filter`; pomodoro: the four
  lengths and its five switches), then one section per installed custom
  widget that declares secrets, with a row for each. A field is text, a
  choice, a secret, a number with a range (`FieldKind::Number`) or a switch
  (`FieldKind::Switch`). Layout: Layout (`activeLayout`, every layout by
  name), **Choose layout…** (`host::open_layout_picker`), **Move and resize
  tiles…** (the grid editor on the layout on screen) and **Edit in
  settings.json** (same as the tray item). The first two close the settings
  screen: they draw on the dashboard. Updates: **Check for updates** now
  (the answer replaces the row's help, the screen stays open),
  `updates.autoCheck`, `updates.autoInstall`. A value in the file that the screen has no choice
  for (a provider written by hand) is shown as it is and kept unless another
  one is picked. A custom widget's free-form options
  (`widgets["custom:<id>"]`) are not on the screen: manifests don't declare
  them.
- **Secrets.** A secret field shows only SAVED or NOT SET, never the value.
  Typing replaces it; REMOVE deletes the Credential Manager entry and the
  field in the file on save (KEEP undoes that before saving). A typed secret
  goes to Credential Manager and the file gets `{"secret": "<widget>.<field>"}`
  (or keeps the reference id already there).
- **Save** (the button or `Enter`) is never disabled. It checks every row
  first: the idle range, each widget field's own `check` (the calendar link
  must be https or webcal), then the whole result against the same
  validation as the file. Any problem is written under its field with what
  to type instead, its tab gets an amber dot, the screen moves to the first
  tab with a problem if the one on screen has none, and nothing is
  written. A changed city is then looked up at Open-Meteo off the UI thread
  (the button reads CHECKING…); "no place called …" is shown under the
  field and nothing is written; when the lookup can't be made (offline) the
  city is saved and the weather tile reports the connection.
- **What is written.** Only the fields that changed, through the same
  patching writer as a layout switch: key order, unknown fields and
  everything not on the screen stay. An untouched screen writes nothing.
  Picking a layout also sets `activeSince`, like `V` does.
- **Start at login** writes the real Run-key value (`DwellRs`), only when
  the choice changed, and never in a `--dev` run.
- **A file with a mistake.** The screen opens on the last valid settings and
  says the file has to be fixed first; Save refuses to write over it.
- `--dev` runs apply a save in memory only: no file, no Credential Manager.
- `Tab` and `Shift+Tab` walk the fields in order and the list scrolls to the
  focused one; Left/Right or Space change a choice; `Esc` in a text field
  leaves the field, the next `Esc` closes the screen, the one after hides
  the dashboard. The sheet is at most 620 px wide and 580 px high; a tab
  longer than that scrolls inside it, so it fits the smallest supported
  screen.

## Todos

A task list from a local file or Todoist, glanceable first: due dates group
the list (overdue, today, upcoming, no date), Todoist's priority colours mark
p1-p3, and the subtitle counts what's open and late. Managing tasks happens
on demand, in a sheet over the dashboard; the resting tile only lists.

- **Variants** (tile option `variant`): `list` (default; min 7 x 6), `focus`
  (the one task to do next, large, then a few more; min 7 x 6) and `matrix`
  (Eisenhower: important = p1/p2, urgent = due today or earlier; min 10 x 8).
  All are fluid: bigger tiles show more.
- **Complete** a task with its circle (or MARK DONE in focus). It stays struck
  through with UNDO for six seconds; in Todoist that is a close, and Undo a
  reopen.
- **Open** a task by clicking its title: a sheet with the title, priority
  (P1-P4), due date and time (typed, or TODAY / TOMORROW / +1 WEEK / NO
  DATE), notes, its subtasks (each can be completed), MARK DONE and DELETE.
  SAVE sends only what changed. A wrong date or time is explained under the
  form after SAVE; the typing stays. A repeating Todoist task keeps its date
  (rewriting it would end the repetition): change its schedule in Todoist.
- **Markdown** in titles and notes (`src/widgets/todos/markup.rs`): the
  Kotlin app's subset, `[text](url)`, `**bold**`, `__bold__`, `*italic*`,
  `` `code` ``, `~~strike~~`; everything else is literal ("1. call Ann" is
  not a list). Rows, sub-task rows and the focus title draw it with links
  inert (a click opens the task); a row with nothing to draw keeps its
  plain `Text`. In the sheet the fields hold the raw text, and under each
  the stored text is drawn (`d-title-styled`, `d-notes-styled`) while the
  field still equals what is stored; there links open, bare `http(s)://`
  addresses included. `HostApi.open-link` > `host::open_link`: http, https
  and mailto only, the dashboard hides first. Places with room for words
  only (tray, alerts, the drag ghost) use `model::plain_title`.
- **Delete** from the sheet. The row stays struck through with UNDO DELETE for
  eight seconds. The local list writes the task out of its file at once (Undo
  writes it back). Todoist can't undelete, so the delete is only sent when the
  eight seconds have passed, whether or not the dashboard is still open;
  quitting Dwell within them cancels it and the task stays. Deleting a
  Todoist task deletes its subtasks too (the sheet says so).
- **Reclassify** in the matrix by dragging a task to another quadrant, as the
  Kotlin widget did: the priority only crosses the p2 line when it has to (to
  p1 when made important, to p4 when not), so a priority-only move applies at
  once. A move that changes urgency opens the sheet with a date suggested
  (today for DO / DELEGATE, tomorrow otherwise) for you to check and save.
  Without dragging: open the task and use the sheet's QUADRANT chips, or set
  priority and date directly.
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
- Todoist is kept current with its Sync API: the whole list once (then kept
  in `todos-todoist.json` with its sync token), after that only what changed,
  asked every 15 seconds while the dashboard is open and never while it is
  hidden. With nothing changed the answer is about 200 bytes; 15 seconds is
  60 requests per 15 minutes, 6% of the 1000 Todoist allows. With a `filter`,
  the filtered list is fetched again only when something changed, the day
  turned, or it is 10 minutes old. Todoist documents no push channel a
  desktop app can use: webhooks need a public HTTPS server and an OAuth app,
  and the `websocket_url` its user object lists has no documented protocol.
- Overdue tasks say "N days late" for two weeks; after that, the date.
- Completed local tasks are kept for good; the DONE section shows the latest
  20 and counts the rest.

`widgets.todos` in settings.json:

| Field | Meaning |
|---|---|
| `provider` | `"local"` (default) or `"todoist"` |
| `apiToken` | Todoist token (Todoist > Settings > Integrations > Developer); moved into Credential Manager on save |
| `filter` | Optional Todoist filter query, e.g. `"today \| overdue \| p1"`; all active tasks when absent |
| `hideDone` | Hide completed local tasks (default `false`) |
| `sort` | Order of undated tasks, after priority: `"manual"` (default: Todoist's sidebar order of projects, then your order within each; the local list's order of adding), `"newest"`, `"oldest"`, `"alphabetical"` |

Undated tasks follow your own order by default because it is the order you
already know from Todoist, so a glance finds things where you left them;
"newest" would push a long-standing task down every time something new is
added.

## Pomodoro

Focus and break rounds that keep time in the tray daemon, so they run on
while the dashboard is hidden, which is most of the time you are working.

- **Cycle**: focus, short break, focus, ... and a long break after every
  `cyclesUntilLongBreak` rounds. A break starts by itself when focus ends;
  the next focus waits for you unless `autoStartWork` is on.
- **Controls**: START / PAUSE / RESUME, SKIP and RESET on the tile (Skip and
  Reset can be undone for six seconds), or from the tray menu without opening
  the dashboard (start, pause, resume, skip a break).
- **Away means paused**: focus pauses when the workstation locks, when the
  idle dashboard is up (it opened, or stays open, while nobody touches the
  machine) and when the PC sleeps, and it never resumes by itself. Breaks
  keep running through all of that. Back at the PC, a notification says focus
  is paused (or that the break ended while you were away).
- **When a round ends** with the dashboard hidden: a soft two-note chime
  (falling: break; rising: back to focus) and a Windows notification from the
  tray icon. Both wait while a fullscreen app has the screen (with
  `idle.suppressWhenFullscreen`) or Windows is in presentation mode or quiet
  hours, and are dropped while the workstation is locked.
  `showDashboardOnBreak` also brings up the dashboard as a break screen.
- **Counts**: completed rounds today, focus minutes, and the last seven days.
  Only rounds that run out count; skipped ones don't.
- **Survives restarts**: the timer is saved every 30 s and on every change. A
  break carries on through a restart; a focus round comes back paused, since
  Dwell can't know whether you kept working. Times are measured with
  monotonic clocks, so changing the system clock doesn't move them.
- **Tile**: one fluid variant, `timer` (min 6 x 6). The remaining time is
  sized to the tile; taller tiles (from about 7 rows) add the day's count and
  the week.

`widgets.pomodoro` in settings.json (the Kotlin names; minutes may have
decimals, `0.5` is 30 s):

| Field | Default | Meaning |
|---|---|---|
| `workMinutes` | 25 | Focus length, 0.1 to 180 |
| `shortBreakMinutes` | 5 | 0.1 to 60 |
| `longBreakMinutes` | 15 | 0.1 to 120 |
| `cyclesUntilLongBreak` | 4 | Focus rounds before a long break, 2 to 12 |
| `autoStartBreaks` | `true` | A break starts when focus ends |
| `autoStartWork` | `false` | Focus starts when a break ends (only if you are at the PC) |
| `enableSound` | `true` | Chime when a round ends |
| `enableNotifications` | `true` | Windows notification when a round ends or a paused focus waits for you (needs the tray icon) |
| `showDashboardOnBreak` | `false` | Bring up the dashboard when a break starts |
| `trayMenu` | `true` | Pomodoro items in the tray menu |

Values out of range are reported like any other settings mistake.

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
  403, 404, 410, or a page that isn't a calendar), a plain `http://` link
  (refused without a request, since the link's token would travel
  unencrypted: use its `https://` address), can't reach the server,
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
| `icsUrl` | The feed's `https://` or `webcal://` address (plain `http://` is refused); it contains a private token, so Dwell moves it into Credential Manager on save and never writes it to logs, caches or messages |
| `provider` | `"ics"` (default) or `"none"` (no feed: the month variant draws a plain calendar) |
| `refreshInterval` | `"5m"`, `"15m"` (default), `"1h"`, or minutes as a number; at least 5 minutes |
| `heatmap` | Tint month days by booked hours (default `true`) |
| `weekStart` | `"monday"`, `"sunday"` or `"saturday"`; the Windows setting when absent |

## Now playing

Widget id `media`: what a player or browser tab reports to the system, with
play / pause, previous, next, a position bar to drag, and the volume.
Variants `card` (default, at least 11 x 6) and `strip` (9 x 4); both fluid.
It is in no built-in layout: add it in the grid editor. No settings, no
files, nothing in the tray.

- **Source, Windows** (`src/widgets/media/windows.rs`):
  `GlobalSystemMediaTransportControlsSessionManager`, the sessions behind
  Windows' own media flyout (Windows 10 1809 or later). Dwell registers for
  the manager's `SessionsChanged` / `CurrentSessionChanged` and each
  session's `MediaPropertiesChanged`, `PlaybackInfoChanged` and
  `TimelinePropertiesChanged`; nothing is polled. The volume is the default
  output device's (`IAudioEndpointVolume`, multimedia role), looked up anew
  for every read so a change of device is followed.
- **Source, Linux** (`src/widgets/media/mpris.rs`): every
  `org.mpris.MediaPlayer2.*` name on the session bus; signals from
  `/org/mpris/MediaPlayer2` and `NameOwnerChanged` trigger a re-read.
  A visible tile checks again after five seconds without a fresh read
  to catch missed signals. Showing a hidden tile refreshes it immediately.
  The worker also checks playback streams on its existing one-second
  wakeup (`src/widgets/media/system_audio.rs`). An mpv stream or a
  stream with media tags can supply the title, artist and pause state.
  A matching MPRIS player takes precedence. A stream alone provides
  no transport commands, artwork or timeline, so the tile hides those
  controls. Calls, alerts and unclassified desktop sounds are excluded.
  Volume and mute follow the system's default output through the local
  PulseAudio socket, including PipeWire's PulseAudio service. Dwell
  resolves the current output for every read and write, preserving
  channel balance and leaving application volume settings alone.
- **Threads:** one worker owns the source. The system's callbacks only mark
  the state stale; the worker re-reads and wakes the UI. Commands are sent
  to the worker and run in order, so a player that is slow to answer never
  holds the UI.
- **While a tile is on screen** the worker also reads the volume once a
  second (that is how a change made elsewhere shows up; Windows and MPRIS
  would need a callback object to tell us), and the once-a-second tick
  moves the position bar on from the player's last report (position + time
  since × playback rate, kept inside the track). A player that pauses
  without a new report is held where it had got to when the tile saw the
  pause. There is no animation and no timer of the widget's own. **While none is** (dashboard hidden, or a
  layout without the widget) the worker sleeps: changes are noted as
  "stale" and read at the next show.
- **A press shows at once:** play / pause flips, the bar jumps, the volume
  moves, then the command goes out. The player's next report replaces the
  guess; a guess nobody confirms within 2.5 s is dropped. A command the
  player refuses, or that fails, is shown in the tile for 6 s. Buttons a
  player doesn't offer are dimmed, not disabled.
- **Which player** follows Windows' current session or the Linux player
  most recently observed starting playback. A playing session takes priority
  over paused ones. If all pause, Linux remembers the most recent start.
  PLAYER n/m cycles through a stable list and overrides automatic selection
  until the chosen player goes away.
- **Cover:** the session's thumbnail stream (Windows) or `mpris:artUrl`
  (Linux: a local file, or an `https://` address fetched once per track with
  a 4 MB cap), decoded in memory and never written to disk. A missing
  local file is retried on refresh. Changes to its size or modification
  time invalidate the decoded image even if its URL stays the same.
  The media worker resamples the long edge to between 512 and 768 pixels.
  Video covers keep their aspect ratio, with rounded corners on the image
  itself. Square album art keeps its sleeve.
- **Local media on Linux.** A local `xesam:url` provides a filename when
  the player omits the title. Dwell drops the directory, extension and
  a trailing bracketed download ID. When a playing or paused player
  reports a seekable track with duration but neither URI nor artwork,
  Dwell checks the bus owner's open files for one unambiguous media file.
  A supplied title or artist remains intact and does not prevent this
  lookup. For static artwork, Dwell checks the freedesktop thumbnail cache against the URI
  and file modification time. It prefers large previews of at least 512
  pixels, then tries a local FFmpeg with `fd:` input, then smaller cached
  previews. One background job at a time reads a frame 10% into the video
  (at most 30 seconds) or an embedded album cover. Output is limited to
  768 pixels on the long side, 4 MiB and a five-second decoding budget.
  If exact seeking times out at one second, the worker retries using a
  nearby keyframe and remembers that choice for the current local file.
  Live mode also requests frames at the selected video's playback position
  every five seconds while playing and visible. Only the Live/Still choice
  persists across restarts. Generated thumbnails remain in memory.
- **Tests:** a `test-hooks` build with `DWELL_TEST_MEDIA=<file.json>` uses a
  scripted source instead of the system (docs/recovery.md, Testing).
  On Linux with `pipewire`, `pipewire-pulse`, WirePlumber 0.5 or newer,
  `pacat` and `pactl` installed,
  run the live drag test with
  `cargo test --locked --features test-hooks --test desktop_cli system_volume_is_live -- --ignored`.
  It uses two virtual outputs to check a held drag, mute, unmute and
  output switching. With mpv installed, run
  `cargo test --locked --features test-hooks --test desktop_cli mpv_without_mpris -- --ignored`
  to test a silent mpv stream alongside a simulated browser. Both tests
  use private audio servers and session buses. With FFmpeg and libvpx,
  `cargo test --locked --features test-hooks --test desktop_cli vlc_local_video -- --ignored`
  tests an untagged WebM on a private MPRIS session.

## Custom widgets

Widgets anyone can add without rebuilding Dwell: a folder in
`%APPDATA%\Dwell\widgets` (or a folder you choose, such as a git checkout or
OneDrive) with a `widget.json` manifest and a Slint UI file compiled at run
time. Data usually comes from a URL that Dwell fetches itself (only from the
hosts in the manifest), reshaped by a declarative `map` in the manifest;
anything with logic (combining requests, filtering, state, facts about the
machine) is a small [Rhai](https://rhai.rs) script that Dwell runs in a
sandbox, the same on every system. A command (such as a PowerShell script)
remains as a Windows-only escape hatch. They use the built-in widgets'
design tokens and controls and sit in layout tiles as `"custom:<id>"`. A
widget that runs a command or sends a secret does nothing until you press
ALLOW on its tile (again after any edit). Secrets go to Credential Manager,
never the folder, and scripts never see them.

`dwell widget new | check | preview --shot | list | install | update | secret`
is the toolchain (`install` also takes a GitHub or GitLab repository
address); [`skills/dwell-widget/`](../skills/dwell-widget/SKILL.md) teaches an
AI assistant to go from "make a Dwell widget that shows ..." to a checked
widget and a screenshot. Examples in [`examples/widgets/`](../examples/widgets/).
Format, data mapping, the `@dwell` Slint API and the safety model (and its
limits): [docs/custom-widgets.md](custom-widgets.md).

## Not ported yet

Expenses and the idle counter (not planned), the
WeatherAPI.com provider, an app-wide light theme, macOS. Linux: see
[Platforms](#platforms) for what differs and what is missing.

## Platforms

Dwell is one program on Windows and Linux. What differs is how it asks the
system for things; that code is `src/win.rs` on Windows and `src/unix/` on
Linux, behind the same function names (docs/decisions.md, *Linux*, has the
reasons). For users: [guide, Dwell on Linux](guide.md#dwell-on-linux).

| | Windows | Linux |
|---|---|---|
| Data directory | `%APPDATA%\Dwell` | `$XDG_CONFIG_HOME/dwell`, else `~/.config/dwell` |
| Run-time files (lock, socket, breadcrumb page) | named kernel objects, nothing on disk | `$XDG_RUNTIME_DIR/dwell/` (mode 0700): `instance.lock`, `control.sock`, `crumbs.<pid>`, `chime.wav`; `/tmp/dwell-<uid>` without a runtime directory |
| Secrets | Credential Manager, `Dwell:<id>` | Secret Service (`org.freedesktop.secrets`), default collection, label `Dwell:<id>`, attributes `application=dwell`, `namespace=Dwell`, `id=<id>`. No service or a locked keyring is an error that says so; never a file. |
| Window | sized to the monitor under the pointer, hidden natively, topmost while in front | compositor fullscreen (Wayland when offered, else X11), closed on hide, never topmost |
| Other monitors | left as they are | a dark fullscreen window on each while the dashboard is open |
| Idle time | `GetLastInputInfo` | ext-idle-notify-v1, else `org.gnome.Mutter.IdleMonitor`, else XScreenSaver (X11 session); none: never idle |
| Fullscreen app in front | foreground window covers its monitor | X11: `_NET_WM_STATE_FULLSCREEN` on the active window. Wayland: not known; idle inhibitors hold idle back instead |
| Presentation mode, quiet hours | `SHQueryUserNotificationState` | not asked; the notification service applies its own do-not-disturb |
| Hotkey | `RegisterHotKey` with `showShortcut` | X11: key grab on the root window. Wayland: GlobalShortcuts portal with desktop approval |
| Tray | notification area | StatusNotifierItem, shown once a tray host answers; runs without one |
| Notifications | from the tray icon | `org.freedesktop.Notifications` |
| Message boxes | `MessageBoxW` | `zenity`, `kdialog`, `xmessage`, else a notification; always also on stderr |
| Chime | `PlaySound` from memory | `pw-play`, `paplay` or `aplay` on a file in the runtime directory |
| Single instance | named mutex | `flock` on `instance.lock` |
| Show / update signals | named events | datagrams `show` / `update` to `control.sock` |
| Start at login | `HKCU\...\Run`, value `DwellRs` | `~/.config/autostart/dwell.desktop` |
| Dock and switcher icon | Application icon | Slint desktop ID `dwell` matches `applications/dwell.desktop` and `icons/hicolor/512x512/apps/dwell.png` in the XDG data directory. Installation and removal update the icon theme directory timestamp. |
| Screen locked | WTS session flags | logind's `LockedHint` |
| Session end | `WM_ENDSESSION` | SIGTERM, SIGHUP, SIGINT |
| Crash exit codes | exception codes, `0xD3E10001` panic, `0xD3E10002` stuck | 128 + signal, 101 panic, 102 stuck |
| A widget's command | job object: 1 GB, killed as a tree | process group, killed as a tree; no memory cap |
| Opening links and files | `ShellExecute` | `xdg-open` (links: http, https and mailto only) |
| Now playing | System Media Transport Controls sessions and Core Audio output volume | MPRIS players, media stream titles and system output volume through PulseAudio or PipeWire |
| HTTPS | SChannel (native-tls), Windows certificate store | rustls + ring, system certificate store |
| Network reachable (before an update check) | Windows' connectivity hint | not asked; always tried |
| Update asset | `dwell-<v>-windows-x64.exe` | `dwell-<v>-linux-x64`, `dwell-<v>-linux-arm64` |
| ICS zones without a `VTIMEZONE` | Windows zone rules from the registry | the PC's own zone only; others are shown as local time, and the widget says so |
| Clock digits | Impact | Impact when an `impact.ttf` is in the font folders, else the bundled JetBrains Mono ExtraBold at 0.77 of the size |
| System facts for scripts | Win32 | `/proc`, `/sys`, `statvfs` (drives: real disks outside the home directory) |

Not on Linux yet: a memory cap for widget commands; a signed release (the
updater is built and tested against a local server only); Windows zone
names in calendar feeds.

## Settings

Dwell keeps its files in `%APPDATA%\Dwell` (roaming AppData: the Windows home
for per-user settings, not guarded by Controlled Folder Access, and apart
from `%LOCALAPPDATA%\Dwell`, where the Kotlin installer puts its program);
on Linux in `~/.config/dwell` ([Platforms](#platforms)).
`DWELL_DATA_DIR` points it elsewhere (tests, portable installs);
`DWELL_SECRET_NAMESPACE` renames the Credential Manager prefix (default
`Dwell`).

| File | What |
|---|---|
| `settings.json` | Settings, written atomically (temp file + rename). |
| `weather-cache.json` | Last good weather reading. |
| `todos-local.json` | The local task list, completed tasks included. |
| `todos-todoist.json` | The last Todoist list and its sync token, shown at once on the next launch and while offline. |
| `pomodoro.json` | The pomodoro timer, so a restart picks it up (written by the daemon only). |
| `pomodoro-log.json` | Completed focus rounds, kept 30 days. |
| `calendar-cache.json` | The last good calendar feed, keyed by a fingerprint of its URL (never the URL). |
| `migration.txt` | What the first-run import took from the Kotlin app and what it left. |
| `crash-log.txt` | One entry per crash (time, version, exit code, what Dwell was doing, scrubbed panic message), capped at 64 KB. Never sent anywhere. |
| `recovery.json` | Crash-recovery state: recent crashes, quarantined custom widgets, safe mode. Deleting it resets them. |
| `update-check.json` | When updates were last checked, the version last announced, a version that was rolled back. |
| `update-install.json` | The last install: from/to version, trial, confirmed or rolled back. |
| `updates\` | A downloaded, verified update waiting to install. |

The `//` comments below explain the fields; settings.json itself is plain
JSON and refuses comments.

```jsonc
{
  "version": 1,                         // files from newer builds are refused, not guessed at
  "location": { "city": "Springfield" },// the one place every widget uses; empty: no weather
  "units": "metric",                    // or "imperial": °F, mph, miles
  "clock": { "hour24": true, "seconds": false, "date": true },
  "idle": { "timeoutSeconds": 300, "suppressWhenFullscreen": true },
  "trayIcon": true,
  "rightClickHides": true,
  "theme": "dark",
  "desktopStyle": "classic",            // also playful (automatic), playfulDay, playfulNight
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
record a layout switch, to copy a built-in layout for editing, to save what
was changed on the [settings screen](#settings-screen), and to replace
a secret typed in plain text with a `{"secret": ...}` reference after moving
the value into Credential Manager.

When the file doesn't parse or validate, Dwell keeps running on the last
valid settings and says so: an amber banner on the dashboard lists the
problems (with line and column for syntax errors), and the tray gets a
warning item and tooltip. It never writes over a broken file. Fix and save;
the change is picked up within a few seconds.

**First run.** With no `settings.json` yet, Dwell reads the Kotlin app's
`~/.screensaver/settings.json` once and never again. It imports the city
(left empty if the Kotlin app had none),
clock format, idle timeout, fullscreen suppression, tray icon and
right-click preferences; the time + weather variant becomes the active
layout; the todos, calendar and pomodoro options become `widgets.*` slices;
the Todoist token and WeatherAPI.com key (from the Kotlin app's Credential
Manager entries) and the calendar ICS URL (plain text in the Kotlin file) go
into Credential Manager; the Kotlin app's local todo list and pomodoro
history (from `~/.screensaver/widget-data`) become `todos-local.json` and
`pomodoro-log.json` (focus labels are not kept; a running Kotlin timer is
not carried over). It drops profiles, modes, variants, border styles,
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

```json
{ "id": "night", "name": "Night", "tiles": [
  { "widget": "time-weather", "col": 0, "row": 0, "cols": 13, "rows": 13, "options": { "variant": "clock" } }
] }
```

Tiles sit on a grid of 48 design-pixel steps with 20 px between tiles, so a
tile `cols x rows` steps is `cols*48-20` by `rows*48-20` px (13 x 16 is the
604 x 748 time + weather widget). Each widget variant has a minimum size;
overlapping tiles, unknown widgets or variants, and tiles below the minimum
are reported as problems. `"fallback": "<layout id>"` names the layout to
show on screens too small for this one (see [Screen sizes](#screen-sizes)).
A layout in your file with a built-in's id replaces
that built-in; delete it to get the original back. Tray > Layout > "Edit
layouts in settings.json…" copies the layout on screen into the file (if it
is a built-in) and opens the file in your editor (Notepad when `.json` has no
association).

### Choosing with a live view

`L`, the LAYOUTS label (top left), or tray > Layout > "Choose with a live
view…" opens the picker (`ui/layouts.slint`, `src/layout_ui.rs`): a strip
along the bottom with one card per layout. Each card is a block diagram of
the layout's tiles (their real proportions and widget names), not a
rendering: the dashboard above the strip is the live view. Selecting a card
(arrows, `Tab`, `Home`/`End`, `1`-`9`, a click) shows that layout on the
dashboard with the real widgets, without writing anything; `Enter`, KEEP or
a second click chooses it (as a switch by hand, see [Schedule](#schedule));
`Esc` or a click on the dashboard restores what was there. Cards say
BUILT-IN, BUILT-IN · CHANGED or YOURS, and NEEDS A LARGER SCREEN when the
layout would be replaced on this screen (the same test as
[Screen sizes](#screen-sizes)).

From the picker: `E` edits the selected layout, `R` (or `F2`, or RENAME)
turns the hint line into a field for its name (`Enter` saves, `Esc` leaves
the field; at most 40 characters, an empty name is refused; the `id` never
changes, and a renamed built-in is stored as a changed copy), `D`
duplicates it (id `<id>-copy`, name "<Name> copy"), `N` adds an empty one
(`my-layout`),
`Delete` removes one of the user's own or resets a changed built-in, and
`Ctrl+Z` / UNDO puts the last deleted one back until the dashboard hides. A
layout that a schedule rule or another layout's `fallback` names is not
deleted; the status line says which. Deleting the chosen layout chooses the
first built-in. Outside the picker, `1`-`9` switch to the n-th layout.

### Editing on the grid

`E`, the EDIT label, or tray > Layout > "Move and resize tiles…" edits the
layout on screen (`src/editor.rs` holds the rules). The grid is the one
layouts are written in: 48 px steps, 20 px gutters. While editing, the
stage is the tiles' bounding box plus two free steps on every side, scaled
to the screen like any layout; it grows again after a drop at its edge, so
there is always room to drag into. No simpler stand-in is shown while
editing, whatever the scale.

- Drag a tile to move it; drag any edge or the corner mark (bottom right)
  to resize. The left and top edges move that side and keep the opposite
  one where it is. The tile stays put during the drag; an outline with the
  size in steps shows where it would land, snapping at half a step, and
  while a tile is moved its name plate follows the pointer.
- What a drag costs: nothing is drawn between grid steps except the name
  plate. From the first step until the drop the widgets and the two
  background glows are not drawn (`plain` in `ui/app.slint`), because each
  step repaints an area the size of the tile and they were three quarters
  of that. Measured off screen at 1920x1200 on the largest built-in tile,
  eight steps a second: 32 ms and about 1 MP per step before (26% of a
  core), 7 ms after (9% with the plate following; 2.5% for a slow drag). At
  rest the editor draws nothing.
- A resize stops at the widget variant's minimum size. A drop that would
  overlap another tile is refused (the outline is red and a line names the
  tile in the way). The Kotlin app allowed partial overlaps and marked them;
  here any overlap makes settings.json invalid, so it never gets that far.
- A tile moved left of or above the others shifts the rest instead: tiles
  are stored from column 0, row 0, and the stage only draws their bounding
  box.
- + ADD WIDGET lists every built-in variant and every installed custom
  widget at its minimum size; the new tile takes the first gap inside the
  bounding box, or goes to the right of everything. × or `Delete` removes
  the selected tile.
- Keyboard: `Tab` selects, arrows move one step, `Shift` + arrows resize,
  `Ctrl+Z` undoes, `A` opens the widget list, `Enter` / `E` / `Esc` finish.
- Every change is written to `"layouts"` in settings.json at once (in
  memory only in `--dev`, or when the file has a mistake, which the editor
  says). A built-in is copied into the file on its first change; a copy
  that equals the built-in again is removed. UNDO keeps 50 steps for the
  session; REVERT returns to the layout as editing began.
- A hand edit of the same layout while it is being edited wins and ends
  the editing.
- One thing has the keyboard at a time. Opening the picker or the editor
  (the tray can ask at any moment) closes an open settings screen or task
  sheet; opening the settings screen ends the picker (back to the chosen
  layout) or the editing (already saved).

Writing a widget: see [docs/widgets.md](widgets.md).

## Schedule

`schedule` rules switch layouts by time: `days` (`mon`..`sun`, `weekdays`,
`weekend`, `daily`; empty means every day), `from` and `to` as `HH:MM`. A
rule whose `to` is not after `from` runs past midnight, counted from the day
it starts (`"fri"` with `22:00`-`06:00` covers Friday night); equal times
mean 24 hours. When rules overlap the first listed wins. Outside every rule
the layout chosen by hand is shown. A switch by hand wins until the next
boundary (any rule starting or ending), then the schedule decides again.

## Screen sizes

The [four-tile desktop dashboard](guide.md#desktop-monitors) has its own
projection on monitors with a known physical diagonal of at least 20 inches.
It uses the same saved tiles, options and editor grid. The illustration and
live controls use the available width and height independently within a
bounded aspect ratio. The outer margin is the smaller of 1% of the width
and 1.7% of the height. Entering the top or bottom four physical pixels
reveals the controls over 300 ms. They retract 320 ms after the pointer
leaves the band. Other layouts follow the rules below.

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
width does.

**Small screens get a simpler layout, not a smaller one.** When a layout
can't be drawn at 0.75 or more (the legibility floor) on the screen the
dashboard is on, Dwell shows the layout its `fallback` names, if that one
fits (following its own `fallback` in turn), and otherwise the layout's
first tile alone. A quiet line under the stage says so ("EVERYDAY NEEDS A
LARGER SCREEN · SHOWING ITS FIRST TILE") and the tray tooltip adds
"(simplified for this screen)". It is decided per screen and window size,
never written to settings.json, and the chosen layout comes back as soon as
the dashboard is on a screen that fits it. Of the 13 displays the tests use
(`src/stage.rs`), only a 10" 800x1280 portrait tablet needs it, for the
three-widget built-ins (they would be at ~0.65; their first tile is the
time + weather widget at full size).

| Display | Effective px | Stage scale | Stage height |
|---|---|---|---|
| 10" 1280x800 @100% | 1280x800 | 0.99 | 93% |
| 10.5" 1920x1200 @200% | 960x600 | 0.77 | 96% |
| 14" 1920x1200 @125% | 1536x960 | 1.12 | 87% |
| 24" 1920x1080 @100% | 1920x1080 | 1.24 | 86% |
| 27" 2560x1440 @100% | 2560x1440 | 1.40 (cap) | 73% |
| 32" 3840x2160 @150% | 2560x1440 | 1.40 (cap) | 73% |

