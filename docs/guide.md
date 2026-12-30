# Dwell user guide

**Who this is for:** anyone who uses Dwell. You don't need to know any
programming. Where a step means editing a settings file, the exact text to
type is given. For writing your own widgets, see
[custom-widgets.md](custom-widgets.md) instead.

- [What Dwell is](#what-dwell-is)
- [Getting started](#getting-started)
- [Moving from the old Dwell app](#moving-from-the-old-dwell-app)
- [Dwell on Linux](#dwell-on-linux)
- [The dashboard](#the-dashboard)
- [The tray icon](#the-tray-icon)
- [Settings](#settings)
- [Layouts](#layouts)
- [Schedules](#schedules)
- [Time and weather](#time-and-weather)
- [Todos](#todos)
- [Pomodoro](#pomodoro)
- [Calendar](#calendar)
- [Now playing](#now-playing)
- [Widgets made by others](#widgets-made-by-others)
- [Where your data lives](#where-your-data-lives)
- [Updates](#updates)
- [If Dwell crashes](#if-dwell-crashes)
- [Troubleshooting and questions](#troubleshooting-and-questions)

## What Dwell is

Dwell is a calm, full-screen dashboard for the moments your PC is idle:
a large clock with the weather, your tasks, a focus timer (pomodoro) and
what is next in your calendar. It runs quietly in the Windows tray (the
icons by the clock in the taskbar) and opens the dashboard by itself when
you have not touched the mouse or keyboard for a while. Press `Esc` and it
gets out of the way.

Dwell runs on Windows and [Linux](#dwell-on-linux). The Windows build comes
as a standalone executable or a Microsoft Store package. Dwell leaves
Windows screen locking in place. Anyone nearby can read a visible
dashboard, so choose your widgets accordingly.

## Getting started

### Microsoft Store edition

Launch **Dwell Interactive Screensaver** from Start to open the dashboard.
Press `Esc` to hide it. Use the tray icon or `Ctrl+Alt+Space` to bring it
back. Right-click the tray icon to turn on **Start at login** or quit.
If Windows has disabled startup for Dwell, open **Settings → Apps →
Startup** in Windows to change it.

A fresh installation starts on **Desk** when the display reports at least
20 inches and **Sidecar** on smaller or unidentified displays. To select
Desk yourself, press `S` and open **Layout**. The [desktop styles](#desktop-monitors)
are in **General**. Existing and imported settings take priority.

### Standalone Windows build

1. Put `dwell.exe` in a folder of your own, for example
   `%LOCALAPPDATA%\Programs\Dwell` (paste that into the Explorer address
   bar). A folder you own matters: Dwell replaces its own file when it
   updates, which it can't do inside `Program Files`.
2. Double-click `dwell.exe`. Dwell has no window of its own: it goes to the
   tray. The first time, a notification says "Dwell is running in the tray".
   If you don't see the icon, click the small arrow (^) next to the tray
   icons; you can drag the Dwell icon out of there so it stays visible.
3. Open the dashboard: press `Ctrl+Alt+Space`, or click the tray icon. The
   first time, a note at the bottom of the dashboard lists the main keys.
4. Press `Esc` to hide it.
5. To start Dwell when you log in to Windows: right-click the tray icon and
   tick **Start at login**.

Windows SmartScreen may warn the first time you run `dwell.exe`, because the
file is not signed with a certificate Windows knows. Choose **More info**,
then **Run anyway**, if you got the file from the project's own release
page.

Double-clicking `dwell.exe` again while it runs opens the dashboard; it never
starts a second copy.

### Personalize the dashboard

Start with your city, tasks and calendar.

- your city, for the weather: [Time and weather](#time-and-weather);
- your tasks, from Todoist or a list kept on this PC: [Todos](#todos);
- your calendar: [Calendar](#calendar).

All three are on the settings screen: open the dashboard and press `S`, or
right-click the tray icon > **Settings…**. See [Settings](#settings).

Then pick a layout that shows them, such as **Everyday**: on the settings
screen, or right-click the tray icon > **Layout** > **Everyday**.

## Moving from the old Dwell app

The earlier version of Dwell (a larger Java-based app, shown in Windows as
"Screen Saver App") and this one should not run at the same time: only one
of them can use `Ctrl+Alt+Space`, and both would open over idle screens.

1. In the old app, turn off its start at login (its tray menu or settings:
   **Start at login** / **Start with system**), then quit it from its tray
   icon.
2. Check that nothing starts it again: open Task Manager > **Startup apps**
   and disable any entry for the old app, and look in your Startup folder
   (press `Win+R`, type `shell:startup`, Enter) for a Dwell or Screen Saver
   shortcut and delete it.
3. Start the new `dwell.exe` and tick **Start at login** in its tray menu.
   The two apps use different start-up entries, so turning one off never
   touches the other.

**What comes across, once.** The first time the new Dwell starts and finds
no settings of its own, it reads the old app's settings
(`%USERPROFILE%\.screensaver\settings.json`) and copies what still applies:

- your city, the clock format (12/24 hour, seconds, date), the idle time,
  whether to stay away from full-screen apps, the tray icon and right-click
  preferences;
- the todo, calendar and pomodoro options, including your Todoist token and
  calendar link (both go into Windows Credential Manager, see
  [Where your data lives](#where-your-data-lives));
- your local todo list and your pomodoro history;
- the old clock and weather design you had chosen, as the starting layout.

It leaves behind what the new Dwell doesn't have: profiles and modes, the
expenses and idle-counter widgets, sync settings, and start with system
(set that again in the new tray menu). A running pomodoro timer is not
carried over.

`migration.txt` in the Dwell folder lists exactly what was copied. The import
runs only once; after that the old app's files are never read again, and
the old app's files are not changed or deleted. Once you are happy with the
new Dwell you can uninstall the old one.

## Dwell on Linux

Dwell on Linux is the same program: the same dashboard, widgets, layouts,
settings file and widgets made by others. This guide is written with
Windows names; this section says what is different. Everything else in the
guide applies as written, with `dwell` for `dwell.exe`.

**Installing.** Install Rust and a C compiler, then run this once from the
root of the Rust checkout.

```sh
cargo setup
```

This builds the release, installs the app and launcher for your user, enables
**Start at login** and starts Dwell in the background. A running Rust copy
quits and saves its state before the new one takes over. No administrator
access is needed. With no graphical session the app starts at the next login.

The executable goes in `~/.local/bin` by default. If that directory is not
on your `PATH`, use `~/.local/bin/dwell` or add the directory to `PATH`.
The launcher opens the dashboard. The login entry in
`~/.config/autostart/dwell.desktop` starts it quietly. You can toggle this
in the tray. Dwell respects `DWELL_BIN_DIR`, `XDG_CONFIG_HOME` and
`XDG_DATA_HOME`.

**What is different from Windows**

| | On Linux |
|---|---|
| The key that opens the dashboard from any app | `Ctrl+Alt+Space` on X11. On Wayland, Dwell requests the shortcut through the desktop portal. Confirm the binding if prompted. If the portal is unavailable, assign `dwell show` in your desktop keyboard settings. |
| The tray icon | Shown by KDE Plasma, Xfce, Cinnamon, MATE, Budgie, LXQt and bars such as Waybar. GNOME has no tray of its own: install the "AppIndicator and KStatusNotifierItem Support" extension (Ubuntu comes with it). Ubuntu AppIndicators uses double-click to open Dwell and single-click for the menu. Without a tray Dwell still works: `dwell --show` opens the dashboard, and `S` on the dashboard opens the settings. |
| Opening by itself when you are away | Works on X11, and on Wayland with KDE Plasma, GNOME, Sway, Hyprland, COSMIC and other desktops that report idle time. On a desktop that doesn't, Dwell says so once ("Dwell can't see idle time here") and opens only when you ask. **About Dwell** in the tray menu shows which it is. |
| Staying away during videos and games | On X11 Dwell checks for a full-screen window. Wayland uses the desktop's idle inhibitors. Dwell also checks for video requests on GNOME, including an active browser tab playing video in a window. |
| Which screen the dashboard covers | The desktop decides (usually the screen you are using). On Windows it is the screen the mouse is on. |
| Several screens | The dashboard is on one; the others go plain dark until it closes. `Esc` or a right click there closes it too. |
| Other apps in front | An app you switch to comes in front, as on Windows. The dashboard hides itself after a minute behind another app only when there is one screen. |
| Secrets (Todoist token, calendar link) | In your desktop's keyring (GNOME Keyring, KWallet, KeePassXC: anything that offers the "Secret Service"), under names like `Dwell:todos.apiToken`. If no keyring is running, Dwell says so and does not save the secret; it never writes one into a file by itself. |
| Where your data lives | `~/.config/dwell` (or `$XDG_CONFIG_HOME/dwell`), with the same files as in [Where your data lives](#where-your-data-lives). |
| Message boxes | Dwell uses `zenity`, `kdialog` or `xmessage`, whichever is installed; with none of them the message becomes a notification, and is always printed to the terminal too. |
| The chime | Played with `pw-play`, `paplay` or `aplay`, whichever is installed. |
| Paths in settings | `%NAME%` works as on Windows (`%HOME%/widgets`), and so does a leading `~/`. |
| Calendar time zones | A feed that names a time zone without describing it is shown in your own time, and the widget says so. Google and Outlook feeds describe theirs, so this is rare. |
| Fonts | The clock's heavy digits use the Impact font where it is installed (the `ttf-mscorefonts-installer` package has it); otherwise Dwell's own JetBrains Mono, a little smaller. |
| Updates | The same checks, signature and rollback. Until a signed Linux build is published there is nothing to offer, and **Check for updates** says Dwell is up to date. |
| The old Dwell app | Its settings and secrets are imported on the first start, as on Windows. |

**Removing Dwell completely:** untick **Start at login**, **Quit Dwell**,
delete the `dwell` file (and `dwell.previous` next to it, if there), delete
`~/.config/dwell`, and in your keyring app (Passwords and Keys, KWallet
Manager) remove the entries whose names start with `Dwell:`.

## The dashboard

The dashboard opens:

- by itself, after 5 minutes without mouse or keyboard input (change it with
  **Open after** in [Settings](#settings)). It waits while a
  full-screen app (a video, a game, a presentation) is in front, and opens
  once that app goes away if you are still away;
- when you press `Ctrl+Alt+Space`, anywhere;
- when you click the tray icon, or choose **Show now** in its menu.

It opens on the monitor the mouse pointer is on.

The dashboard covers the screen, but it doesn't hold you there: `Alt+Tab`,
the Windows key, a click on another screen or on a notification bring the
other app in front as usual. The dashboard stays open behind it; pick it
with `Alt+Tab`, click it or press `Ctrl+Alt+Space` to have it in front
again. If you leave it behind an app on the same screen for a minute, it
hides itself (it stays when it is on a screen of its own, or while its
settings, the layout strip or the grid editor are open). When you have been away long enough, it comes to the
front again like any other time.

### Take a break from automatic opening

Choose **Idle** in the top right. On the wide dashboard, move the pointer
to the very top or bottom edge to reveal it beside the lighting switch.

- Pick an idle delay of 1, 2, 5, 10, 15 or 30 minutes for the next hour.
- **Snooze and hide** pauses automatic openings for 15 minutes to 2 hours.
  You can still open Dwell manually.
- Both choices hide the dashboard immediately. Choose **Use normal delay**
  to return to your saved setting at any time. Restarting Dwell also resets
  temporary choices.

If you dismiss an automatic opening within three seconds, Dwell doubles
the delay for the next opening. A one-minute delay becomes two minutes,
then four, up to 30 minutes. The extra delay resets after an hour or when
you leave an automatic opening up for more than three seconds before
dismissing it. Manual openings, explicit temporary choices and normal
delays of 30 minutes or longer are exempt. **Open after** in Settings
still controls your usual delay.

### Command line

For a fresh checkout use `cargo setup`. To run any command before
installation, use `cargo dwell <command>` or `./scripts/dwell <command>`
from the checkout. On Windows the compatibility launcher is
`scripts\\dwell.cmd`. Both launchers use Rust.

| Command | What it does |
|---|---|
| `dwell show` | Open the dashboard now. Start the app if needed. |
| `dwell config` | Open Settings in the running dashboard, starting Dwell if needed. |
| `dwell start`, `dwell stop`, `dwell restart` | Control the background app in this session. Stopping saves widget state. |
| `dwell status` | Show the daemon and login state, executable and settings paths. On Linux it also shows the supervisor PID and running version when available. |
| `dwell dev [layout]` | Try a layout in a separate resizable window without saving changes. |
| `dwell build` | Compile the release in the source checkout. |
| `dwell install` | Install or refresh the app without changing the login preference. Restart it if it was running. |
| `dwell autostart on`, `dwell autostart off` | Change what happens at the next login. The running app stays as it is. |
| `dwell uninstall` | Stop the app, disable login startup and remove the installed files. Keep settings, tasks and other widget data. |
| `dwell daemon` | Run quietly in the foreground for session managers. |
| `dwell version`, `dwell help` | Show build information or the command list. |

The installed `build` and `install` commands use the checkout
that produced the binary. Run `cargo setup` in a different checkout to
switch sources. `dwell update install` handles published releases.
`--daemon`, `--show` and `--dev` still work. Use `dwell show --debug`
to keep a newly started app attached to the terminal.

**Older launchers** still work. `dwell register` performs the same setup
as `cargo setup`. `dwell unregister` combines `dwell stop` and
`dwell autostart off` and keeps the installed command. The old
`dwell autostart` invocation with no argument still runs the daemon.

### Keys

| Key | What it does |
|---|---|
| `Esc` | Hide the dashboard. In a text field, it leaves the field first; with a task open, it closes the task first. |
| `V` | Show the next layout |
| `Shift+V` | Show the previous layout |
| `L`, or **LAYOUTS** in the top left corner | Look through the layouts and pick one ([Layouts](#layouts)) |
| `1` to `9` | Go straight to the first, second, ... layout |
| `E`, or **EDIT** in the top left corner | Move, resize, add or remove tiles ([Changing a layout](#changing-a-layout)) |
| `S` or `Ctrl+,`, or **SETTINGS** in the top right corner | Open the settings screen |
| `Ctrl+R` | Refresh every widget now |
| `Ctrl+X` or `Ctrl+Q` | Hide the dashboard |
| `F1` or `?` | Show or hide the list of keys |
| Right mouse button (on the background) | Hide the dashboard (turn off with `rightClickHides`) |
| `Ctrl+Alt+Space` | Open the dashboard from anywhere. Change this in **Settings → General → Show shortcut**. |

Everything also works with the mouse alone; keys are shortcuts.

### Notes at the bottom

A card at the bottom of the dashboard sometimes has a message: a welcome
on the first run, "Dwell restarted" after a crash, safe mode, an update
that is ready (with an **UPDATE** button). **OK** dismisses it.

An amber banner at the top means your settings file has a mistake; see
[When settings.json has a mistake](#when-settingsjson-has-a-mistake).

### Desktop monitors

On displays reporting a diagonal of **20 inches or more**, Dwell aligns
the rows of a dashboard with **Time + Weather** (Sidecar) above **Now
Playing** (Card) on the left and **Todos** (List) above **Pomodoro** on
the right. The [example layout](../examples/desktop/settings.json) shows
the arrangement. Your layout can have any name.

Press `S` and open **General → Desktop style**. Choose **Classic** for the
original dark dashboard. **Playful · Auto** shows the illustrated woodland
by day from 06:00 until 18:00 local time and by night otherwise. Select
**Playful · Day** or **Playful · Night** to keep one look at all hours.

Move the pointer to the very top or bottom of the screen to reveal
**Layouts**, **Edit** and **Settings**. In Playful, the **Day** or **Night**
button saves that scene for future openings and restarts. To follow the
time of day again, select **Playful · Auto** under **Settings → General →
Desktop style**. Hover over a tile to reveal its header actions.
Playback and timer controls stay visible.

The editor keeps your saved grid. Other layouts, smaller displays and
monitors with no reported diagonal keep their usual presentation.

### Small screens

Dwell sizes the dashboard to the screen, from 10-inch tablets to 32-inch
monitors. When a layout with several tiles can't be drawn large enough to
read on a small screen, Dwell shows a simpler layout instead (or just the
layout's first tile) and says so in a quiet line at the bottom, for example
"EVERYDAY NEEDS A LARGER SCREEN · SHOWING ITS FIRST TILE". Your choice is
not changed: on a bigger screen the full layout comes back by itself.

## The tray icon

Click the icon to open the dashboard. Right-click it for the menu:

| Item | What it does |
|---|---|
| **Show now (Ctrl+Alt+Space)** | Open the dashboard. ("Show now" alone if another program holds the shortcut.) |
| **Safe mode · Try again normally** | Only in safe mode: restart Dwell normally. See [If Dwell crashes](#if-dwell-crashes). |
| **⚠ ...** | Only when settings.json has a mistake: names it; click to open the file. |
| **Update to v...** | Only while an update is on its way in (it shows what it is waiting for), or, with **Install by itself** off, to install it. |
| Pomodoro items | **Start focus**, **Pause focus**, **Resume focus**, **Start break**, **Skip break, start focus**: the timer without opening the dashboard. |
| **Layout** > | Every layout (the one on screen is ticked), then **Choose with a live view…**, **Move and resize tiles…**, **Edit layouts in settings.json…** and **Open widgets folder**. |
| **Settings…** | Open the dashboard with the settings screen on it. |
| **Open settings.json…** | Open the settings file in a text editor. |
| **Start at login** | Start Dwell when you log in to Windows. |
| **Check for updates…** | Look for a new version now. |
| **Open crash log** | Only after a crash: the log of what happened. |
| **About Dwell…** | The version, how to open the dashboard, and where your settings file is. |
| **Quit Dwell** | Stop Dwell until you start it again. |

Hover over the icon to see which layout is on screen, when the schedule
changes it next, and a running pomodoro. A white dot on the icon means a
timer is running; an amber dot means the timer waits for you (paused, or
ready for the next round).

## Settings

### The settings screen

**Open it:** on the dashboard press `S` (or `Ctrl+,`), or click **SETTINGS**
in the top right corner; from anywhere, right-click the tray icon >
**Settings…**. Every tile that has settings has a small gear in its top
right corner: it opens the screen on that widget's own settings, marked in
green. Tiles that need something from you (a city, a token) have an
**OPEN SETTINGS** button that does the same.

The screen has four tabs. Click one, or press `Ctrl+Tab` and
`Ctrl+Shift+Tab` (the Left and Right arrow keys work too while no field has
the keyboard).

| Tab | On it | What it does |
|---|---|---|
| **GENERAL** | **Open after** | Minutes without mouse or keyboard before the dashboard opens by itself: 0.5 to 240. |
| | **Start at login** | Start Dwell when you log in to Windows. |
| | **Desktop style** | Choose Classic or an illustrated day or night scene for the [four-tile dashboard](#desktop-monitors). |
| | **Open settings.json**, **Open the guide** | The settings file, for everything that is not on the screen (see below), and this guide. |
| **WIDGETS** | Time and weather: **City** | Your city, for the weather. Dwell looks the name up when you save and tells you if it finds no such place. Empty: a clock without weather. |
| | **Units**, **24-hour clock**, **Seconds**, **Date** | °C and km/h, or °F and mph; how the clock reads. |
| | Calendar: **Calendar**, **Calendar link** | [Calendar](#calendar). |
| | Todos: **Tasks from**, **Todoist token**, **Todoist filter** | [Todos](#todos). |
| | Pomodoro: the lengths of a focus round and the breaks, what starts by itself, sound and notifications | [Pomodoro](#pomodoro). |
| | Your own widgets: their tokens | One section for each installed widget that needs a token. |
| **LAYOUT** | **Layout** | Which layout the dashboard shows. |
| | **Choose layout…**, **Move and resize tiles…**, **Edit in settings.json** | Look through the layouts on the dashboard itself; change the one on screen on its grid; open the layouts in the settings file. |
| **UPDATES** | **Check now**, **Check for updates**, **Install by itself** | [Updates](#updates). |

**SAVE** (or `Enter`) saves everything at once and the dashboard changes
straight away. If something can't be saved, nothing is: the field in
question says what is wrong and what to type instead, and you press Save
again; a tab with a problem on it gets an amber dot, and the screen moves
to it if the tab you are on has none. **CANCEL**, `Esc` or a click beside
the sheet closes it without saving (in a text field, the first `Esc` leaves
the field). `Tab` moves between fields; the arrow keys change a choice.
What you typed on one tab is kept while you look at another.

A token or a private calendar link is never shown again once saved. Its
field says **SAVED** or **NOT SET**; type a new value to replace it, or
press **REMOVE** to delete it. See
[Secrets](#secrets-tokens-and-private-links).

### The settings file

The settings screen is a way to edit one text file, `settings.json`.
Everything on the screen is in the file, and the file has more: clock
format, your own layouts, schedules, widget options. You can edit it with
Notepad or any text editor, and use both ways side by side; the screen only
changes the values you changed and leaves the rest of the file alone.

**Open it:** right-click the tray icon > **Open settings.json…**, or
**Open settings.json** on the settings screen's General tab. The file lives
in `%APPDATA%\Dwell\settings.json`.

**Save it, and Dwell picks the change up within a few seconds.** There is
no need to restart.

The file is JSON: names in double quotes, a colon, then the value; entries
separated by commas; `{ }` around groups. A new file already contains every
general setting with its default. Only change the values, keep the quotes
and commas, and don't add comments (`//` is not allowed in JSON).

A complete example with the settings most people change:

```json
{
  "version": 1,
  "location": { "city": "Lisbon" },
  "units": "metric",
  "clock": { "hour24": true, "seconds": false, "date": true },
  "idle": { "timeoutSeconds": 300, "suppressWhenFullscreen": true },
  "trayIcon": true,
  "rightClickHides": true,
  "activeLayout": "everyday",
  "widgets": {
    "todos": { "provider": "local" },
    "calendar": { "icsUrl": "https://calendar.google.com/calendar/ical/.../basic.ics" }
  }
}
```

### General settings

Settings marked "(on the screen)" can be changed on the settings screen too.

| Setting | Default | What it does |
|---|---|---|
| `location.city` | empty | Your city, for the weather (on the screen). Empty: no weather is fetched and the tile asks for one. |
| `units` | `"metric"` | `"metric"`: °C and km/h. `"imperial"`: °F and mph (on the screen). |
| `clock.hour24` | `true` | 24-hour clock; `false` for 12-hour with AM/PM. |
| `clock.seconds` | `false` | Show seconds. |
| `clock.date` | `true` | Show the date under the time. |
| `idle.timeoutSeconds` | `300` | Seconds without input before the dashboard opens by itself: 30 to 14400 (4 hours). On the screen as **Open after**, in minutes. |
| `idle.suppressWhenFullscreen` | `true` | Don't open over a full-screen app, and hold back chimes and notifications while one is in front. |
| `showShortcut` | `Ctrl+Alt+Space` | The preferred global shortcut. Use an empty string to disable it while the tray is enabled. |
| `trayIcon` | `true` | Show the tray icon. Keep a working shortcut or launcher if you hide it. |
| `rightClickHides` | `true` | A right click on the dashboard hides it. |
| `desktopStyle` | `"classic"` | Also accepts `"playful"` (automatic), `"playfulDay"` or `"playfulNight"`. See [Desktop monitors](#desktop-monitors). |
| `activeLayout` | `"sidecar"` | The layout last chosen by hand (on the screen). Dwell updates it when you switch. |
| `layouts`, `schedule` | none | Your own layouts and time rules: [Layouts](#layouts), [Schedules](#schedules). |
| `widgets` | none | Options per widget, under the widget's name: see each widget below. |
| `updates` | | [Updates](#updates). |
| `customWidgets` | | Where widgets made by others are kept and which you allowed to run: [Widgets made by others](#widgets-made-by-others). |

The separate `theme` field stays `"dark"`. Dwell keeps settings it doesn't recognise.

### When settings.json has a mistake

This is about editing the file by hand; the settings screen checks what you
type before it saves. While the file has a mistake the settings screen says
so and can't save until the file is fixed.

Dwell never stops because of a mistake in the file. It keeps using the last
settings that worked and tells you:

- an amber banner at the top of the dashboard lists the problems, with the
  line and column for typing mistakes ("settings.json line 4, column 3:
  expected `,` or `}`");
- the tray menu gets a **⚠** item naming the first problem (click it to open
  the file), and the tray tooltip says "settings.json has a problem".

Fix the line it names and save; the banner goes away within a few seconds.
Common causes: a missing comma between entries, a comma after the last
entry, a missing quote, a `//` comment, or a number in quotes where a number
belongs. Dwell never writes over a file that has a mistake, so your typing
is safe.

To start over, quit Dwell, rename `settings.json` (to keep a copy) and start
Dwell again: it writes a fresh file. Note that a missing settings.json is
what starts the import from the old app, so if the old app's settings are
still on the PC (`%USERPROFILE%\.screensaver`), they are imported again;
rename that folder first if you want plain defaults.

### Secrets: tokens and private links

A Todoist token and a private calendar link are secrets. Dwell keeps them
in Windows Credential Manager, never in settings.json; the file only holds a
reference such as `{ "secret": "todos.apiToken" }`, so it is safe to share
or back up.

On the settings screen, paste the value into its field and save. The screen
never shows a saved value, only **SAVED** or **NOT SET**; type a new value
to replace it, or press **REMOVE**.

In the file, type or paste a secret like any other value; when you save,
Dwell moves it into Credential Manager and puts the reference in its place.
To change it, paste the new value over the reference and save again. In Credential Manager (Control
Panel > Credential Manager > Windows Credentials) the entries are named
`Dwell:todos.apiToken` and `Dwell:calendar.icsUrl`.

## Layouts

A layout is what the dashboard shows: a set of tiles on a grid. Dwell
remembers the one you choose.

**To choose by looking:** press `L` (or click **LAYOUTS** in the top left
corner, or tray > **Layout** > **Choose with a live view…**). A strip of
small pictures opens along the bottom, one per layout. Move along it with
the arrow keys or the mouse: the dashboard above the strip changes to each
layout as you go, with your real widgets in it. `Enter` (or **KEEP**, or a
second click on the picture) keeps the one you are looking at; `Esc` goes
back to the one you had. A layout marked **NEEDS A LARGER SCREEN** is too
big for this screen, so Dwell would show a simpler one in its place.

Quicker ways when you know the layouts: `1` to `9` jump to a layout by its
place in the strip, `V` shows the next one (`Shift+V` the previous),
and the tray's **Layout** menu and the settings screen's **Layout** tab
list them by name.

From the strip you can also **EDIT** the layout you are looking at (`E`),
**RENAME** it (`R`: type the name, `Enter` keeps it, `Esc` leaves it as it
was), **DUPLICATE** it (`D`), start a **NEW** empty one (`N`), and
**DELETE** one of your own (`Delete`). A built-in you changed has **RESET** in that place,
which brings the original back. Deleting can be undone with **UNDO** (or
`Ctrl+Z`) until you hide the dashboard. Built-in layouts can't be deleted.

| Layout | Shows |
|---|---|
| **Sidecar** (the default) | Clock with the weather beside it and a five-day forecast. |
| **Console** | Clock and weather as a compact panel of readings. |
| **Clock** | A large clock alone. |
| **Weather** | The weather in detail. |
| **Everyday** | Sidecar, plus calendar and todos. |
| **Focus** | Clock, pomodoro, and the one task to do next. |
| **Developer** | Console, plus todos and calendar. |

### Changing a layout

Show the layout you want to change and press `E` (or click **EDIT** in the
top left corner, or tray > **Layout** > **Move and resize tiles…**). The
dashboard zooms out a little and shows its grid, with room around the tiles.

| To | Do this |
|---|---|
| Move a tile | Drag it. Its name comes along with the pointer and an outline shows where it will land; it snaps to the grid. While you drag, the widgets step aside and you see the grid alone. |
| Resize a tile | Drag any of its edges, or the corner mark in its bottom right. |
| Add a widget | **+ ADD WIDGET** (or `A`), then pick one. It lands in the first free spot. |
| Remove a tile | Click it, then the **×** in its corner (or `Delete`). |
| Use the keyboard | `Tab` picks the next tile; arrow keys move it one step; `Shift` + arrow keys resize it. |
| Take a step back | **UNDO** (or `Ctrl+Z`). **REVERT** goes back to how the layout was when you started. |
| Finish | **DONE**, `Enter`, `E` or `Esc`. |

Every change is saved as you make it; there is no Save button. Two things
are refused, and a red line says why: a tile smaller than its widget needs
(the outline stops shrinking), and a tile dropped onto another one (the
outline turns red; move or shrink the other tile first). The widgets
themselves can't be clicked while you edit.

The first time you change a built-in layout (a renamed one counts), Dwell
keeps your version in settings.json. **RESET** in the layout strip (or
**REVERT** while editing) brings the original back.

On a small screen a large layout may be shown as a simpler one. While you
edit, you always see the real layout, however small it has to be drawn.

**By hand.** Everything above writes `"layouts"` in settings.json, and you
can edit that directly: tray > **Layout** > **Edit layouts in
settings.json…** copies the layout on screen into the file (if it is a
built-in) and opens it. This is also where a layout's name and its
`fallback` are changed.

A layout looks like this:

```json
{ "id": "night", "name": "Night", "tiles": [
  { "widget": "time-weather", "col": 0, "row": 0, "cols": 13, "rows": 16, "options": { "variant": "clock" } },
  { "widget": "pomodoro", "col": 13, "row": 0, "cols": 11, "rows": 8 }
] }
```

- `id` is a short name for the layout, `name` what the menu shows.
- Each tile names a `widget` (`time-weather`, `todos`, `pomodoro`,
  `calendar`, `media`, or `custom:<name>` for a widget made by others), where it sits
  (`col`, `row`, counted from 0) and how big it is (`cols` wide, `rows` tall).
  The three-tile built-ins are 24 steps wide and 16 tall; copy one to see
  sizes that work.
- `options.variant` picks the widget's look (listed with each widget below).
  Each look has a smallest size; a tile that is too small, tiles that
  overlap, or an unknown widget are reported in the banner with what to fix.
- `"fallback": "clock"` on a layout names a simpler layout to show on
  screens too small for it.

To add a layout by hand, add another entry to `"layouts"` with a new `id`
(or press `N` in the layout strip). It then appears in the strip, the tray
menu and the `V` cycle.

## Schedules

A schedule switches layouts by the time of day, for example Focus on
weekday mornings:

```json
"schedule": [
  { "layout": "focus", "days": ["weekdays"], "from": "09:00", "to": "12:00" },
  { "layout": "clock", "days": ["daily"], "from": "22:00", "to": "07:00" }
]
```

- `days`: `mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun`, `weekdays`,
  `weekend` or `daily`; leave it out for every day.
- `from` and `to` as `HH:MM`, 24-hour. When `to` is earlier than `from` the
  rule runs past midnight, counted from the day it starts.
- When rules overlap, the first one in the list wins.
- Outside every rule, the layout you chose by hand is shown.
- Switching by hand (`V`, the tray) wins until the next time any rule starts
  or ends; then the schedule decides again. The tray tooltip shows when that
  is ("next change 12:00").

## Time and weather

The clock, the date, your time zone and the weather where you are.

**Set your city.** Open [Settings](#settings) (`S` on the dashboard) and
type it into **City**. When you save, Dwell looks the name up; if it finds
no such place it says so next to the field and saves nothing. In
settings.json the same setting is:

```json
"location": { "city": "Lisbon" }
```

A city name is enough; add the country if the name is common
(`"Springfield, US"`). Until a city is set, the clock works and the weather
part says **Set your location**. Weather comes from
[Open-Meteo](https://open-meteo.com) (no account or key needed), with
wttr.in as a stand-by when Open-Meteo doesn't answer. It is refreshed every
10 minutes while the dashboard is open and never while it is hidden. When
both services are unreachable, the last reading stays on screen marked as
offline.

**Looks** (`options.variant` on the tile): `sidecar`, `console`, `clock`,
`weather`. The built-in layouts of the same names show each one alone.

**Units.** Temperatures are in °C and wind in km/h. For °F and mph choose
**°F · MPH** under **Units** on the settings screen, or set
`"units": "imperial"` in settings.json (`"metric"` is the default). Visibility
then reads in miles.

Clock options are the general `clock` settings above.

## Todos

Your tasks: overdue first, then today, upcoming and undated, with Todoist's
priority colours. The tile is for glancing; open a task to change it.

**Where the tasks come from** (`widgets.todos.provider`):

- `"local"` (the default): a list kept on this PC, in `todos-local.json`.
  Nothing to set up; press **+** on the tile to add a task.
- `"todoist"`: your Todoist tasks.

**Connect Todoist.**

1. In Todoist, open Settings > Integrations > Developer and copy your API
   token.
2. In Dwell, open [Settings](#settings) (`S` on the dashboard), choose
   **TODOIST** under **Tasks from** and paste the token into **Todoist
   token**.
3. Save. Dwell keeps the token in Credential Manager and your tasks appear
   within seconds.

The same in settings.json:

```json
"widgets": {
  "todos": { "provider": "todoist", "apiToken": "paste-the-token-here" }
}
```

**Using the tile.**

- **Add** with **+**: type and press Enter. Todoist understands dates and
  priorities in the text ("Call Sam tomorrow p2"); the local list
  understands `p1` to `p4` and a trailing `today` or `tomorrow`.
- **Complete** a task with its circle. It stays crossed out with **UNDO** for
  six seconds.
- **Open** a task by clicking its title: change the title, priority, due date
  and time, notes; complete it or delete it. **SAVE** keeps the changes. A
  delete can be undone for eight seconds (for Todoist, the delete is only
  sent once those seconds are over).
- **Formatting and links.** Titles and notes may hold a little Markdown,
  as Todoist's do: `**bold**`, `*italic*`, `~~struck~~`, `` `code` `` and
  `[a link](https://example.com)`. The tile draws it. Links open from the
  opened task: under the title and under the notes the text is shown as it
  reads, and a click on a link there (or on a web address typed as it is)
  opens your browser. The fields themselves always show what is stored, so
  you edit the Markdown. Only web (`http`, `https`) and `mailto` links
  open.
- In the `matrix` look, drag a task to another square to change how urgent
  or important it is, or use the buttons in the opened task.

**Looks** (`options.variant`): `list` (the default), `focus` (the one task
to do next, large) and `matrix` (four squares: urgent and important).

**Options** in `widgets.todos`:

| Option | Default | What it does |
|---|---|---|
| `provider` | `"local"` | `"local"` or `"todoist"`. |
| `apiToken` | | Your Todoist token (moved to Credential Manager when you save). |
| `filter` | all tasks | A Todoist filter, for example `"today \| overdue"`. |
| `hideDone` | `false` | Hide completed tasks in the local list. |
| `sort` | `"manual"` | Order of tasks without a date: `"manual"` (your order in Todoist, or the order you added them), `"newest"`, `"oldest"`, `"alphabetical"`. |

Todoist changes made elsewhere (phone, web) show up within about 15 seconds
while the dashboard is open. Completed tasks in the local list are kept; the
tile shows the latest 20.

## Pomodoro

A focus timer: work for a set time, then take a short break; after every
few rounds, a longer break. The timer keeps running while the dashboard is
hidden, so you can start it and go back to work.

- Start, pause, resume and skip on the tile, or from the tray menu.
- When a round ends you hear a soft chime and get a Windows notification.
- Focus pauses by itself when you lock the PC, when you walk away and the
  dashboard opens over an idle screen, or when the PC sleeps. It never
  resumes by itself; a notification tells you when you are back. Breaks
  carry on regardless.
- The tile counts today's completed rounds and the last seven days. Only
  rounds that run to the end count.
- A focus round that was running when Dwell or the PC restarted comes back
  paused.

**Options** in `widgets.pomodoro` (minutes may have decimals):

| Option | Default | What it does |
|---|---|---|
| `workMinutes` | `25` | Length of a focus round (0.1 to 180). |
| `shortBreakMinutes` | `5` | Short break (0.1 to 60). |
| `longBreakMinutes` | `15` | Long break (0.1 to 120). |
| `cyclesUntilLongBreak` | `4` | Focus rounds before a long break (2 to 12). |
| `autoStartBreaks` | `true` | Start the break when focus ends. |
| `autoStartWork` | `false` | Start the next focus round when a break ends (only if you are at the PC). |
| `enableSound` | `true` | Chime when a round ends. |
| `enableNotifications` | `true` | Windows notification when a round ends. |
| `showDashboardOnBreak` | `false` | Open the dashboard when a break starts. |
| `trayMenu` | `true` | Pomodoro items in the tray menu. |

The **Focus** layout has the pomodoro; add a `pomodoro` tile to any other
layout to have it there.

## Calendar

What's next and when, from one calendar, readable from across the room.

**Connect your calendar.** Dwell reads a calendar's private "iCal" or "ICS"
link, the kind most calendar services offer for subscribing:

- **Google Calendar:** on the web, Settings > your calendar (left, under
  "Settings for my calendars") > Integrate calendar > **Secret address in
  iCal format**. Copy it.
- **Outlook.com / Microsoft 365:** in the calendar settings, look for
  **Shared calendars** > **Publish a calendar**; publish the calendar and
  copy its **ICS** link. (Menu names vary between versions.)
- Other services: look for "subscribe", "iCal", "ICS" or "webcal" in the
  calendar's sharing settings.

Then open [Settings](#settings) (`S` on the dashboard), paste the link into
**Calendar link** and save. The link must start with `https://` (or
`webcal://`); Dwell says so next to the field if it doesn't. The same in
settings.json:

```json
"widgets": {
  "calendar": { "icsUrl": "paste-the-link-here" }
}
```

Save. Dwell moves the link into Credential Manager (the link works like a
password: anyone who has it can read your calendar) and shows your events.

The link must start with `https://` or `webcal://`. A plain `http://` link
is refused, because it would send your private link unencrypted; most
services give the same link with `https://`.

**Looks** (`options.variant`): `agenda` (the default: the event now or next,
large, then the rest by day), `month` (the month with dots for events), and
`split` (both side by side; needs a wide tile).

**Options** in `widgets.calendar`:

| Option | Default | What it does |
|---|---|---|
| `icsUrl` | | Your calendar link. |
| `provider` | `"ics"` | `"none"` shows a plain month without events. |
| `refreshInterval` | `"15m"` | How often to re-read the calendar while the dashboard is open: `"5m"`, `"15m"`, `"1h"`, or minutes as a number (at least 5). |
| `heatmap` | `true` | In the month look, tint busy days. |
| `weekStart` | your Windows setting | `"monday"`, `"sunday"` or `"saturday"`. |

Only one calendar can be shown. To show several, combine them in your
calendar service first (for example, share them into one Google calendar).
Events up to 60 days ahead are listed. The last copy is kept, so events show
straight away and stay up while you are offline, with a note saying how old
they are.

## Now playing

The music or video that is playing on this PC, in any app or browser tab,
with its controls: the cover, the title and artist, where the track is,
previous / play or pause / next, and the volume.

**Add it to a layout:** it is not in the layouts Dwell comes with. Open the
dashboard, press `E` to edit the layout on screen, then `A` (or **+ ADD
WIDGET**) and pick **Now playing · card** or **Now playing · strip**. Drag it where
you want it and press `Enter`. The card needs 11 x 6 grid steps; the strip
(cover, title and the three buttons on one line) 9 x 4. Both grow with the
tile.

- **What it shows** is whatever Windows shows in its own media box (the one
  above the volume slider): Spotify, a YouTube or Netflix tab, VLC, the
  Media Player and so on. A player that doesn't report to Windows doesn't
  appear here either.
- **Press a button and it happens at once.** The tile changes straight away
  and the player follows. If the player says no, the tile says so in plain
  words for a few seconds ("Chrome has no next track to skip to.") and goes
  back to what is true. A greyed button means the player doesn't offer that
  right now; you can still press it.
- **Drag the bar** to move within the track; the time on the left shows
  where you would land. Live streams have no bar.
- **Drag the volume slider** to change system volume as you move. On
  Linux and Windows this affects every app using your default speakers
  or headphones. The speaker button toggles mute. Moving the slider
  also unmutes. Changes from the keyboard show within a second.
- **More than one player:** a **PLAYER 1/2** button appears at the top
  right. Press it to switch the track and playback controls to that app.
  Volume and mute continue to follow the system output.
- **Nothing playing:** the tile says so and waits.

Hover over **Now playing** to see playback tools. Active icons stay visible.

- **Repeat a section** by holding Shift and dragging across the playback
  bar in either direction. Release to start the loop. Drag the green start
  or orange end handle to adjust it. A normal drag elsewhere still seeks.
  For a preview first, click the looping arrows. Drag the handles directly
  on the playback bar or waveform. In strip mode a bar appears in the
  tile while editing. Use **−1s** and **+1s** for fine adjustments.
  The left preview button plays the first two seconds and the right one
  plays the last two. Click **Repeat** or **Apply** to confirm, or press
  **Esc** to discard the changes. Shorter selections play only their
  selected duration. Dwell uses the player itself, then returns to your
  previous position and pause state. Click **Stop** to return early.
  For precise times, enter seconds, `m:ss` or `h:mm:ss`.
  For example, `1:20` to `1:45` repeats 25 seconds.
  The player jumps to Start and keeps its current play or
  pause state. Choose **Stop repeat** to clear it. Changing tracks clears
  the loop. Players must support seeking and report a duration.
- **Sleep timer** uses the moon. Choose 5, 15, 30, 45, 60 or 90 minutes,
  or enter minutes, `m:ss` or `h:mm:ss` up to 24 hours. Choose the named
  player or **All players**. At expiry Dwell pauses playing sessions with
  transport controls and clears any loop on those players. Open the moon
  again to change or cancel the timer.

One repeat and one sleep timer can run together. Both continue while
Dwell is hidden and clear when Dwell quits. Timing depends on how quickly
the player reports its position and responds to seek commands.

**On Linux** Dwell uses MPRIS for track details and playback controls
in apps such as Spotify, VLC, Rhythmbox, Firefox and Chromium. Volume
and mute use the current system output through PulseAudio or PipeWire's
PulseAudio service. If that service is unavailable, the slider hides
and MPRIS playback controls still work.

**Local files in Linux players** can have a duration and playback controls but
no title or artwork. Dwell uses the filename for a missing title when
the player shares a local file address. If a seekable track has a duration
but no address or artwork, Dwell checks the player's open files
through Linux `/proc`. It uses a single identifiable media file and skips
ambiguous matches. A supplied title and artist are preserved. For missing artwork, it can use a
desktop thumbnail or ask a locally installed FFmpeg to read a video
frame or embedded cover. The file and generated picture stay on your PC.

**Live video thumbnails on Linux.** Hover anywhere on **Now playing**
to reveal the **Live** switch on a local video thumbnail. Hover over
the switch for one second for help. Click the switch to turn live frames
on or off. Dwell remembers
this choice across videos and restarts. Live mode starts enabled. With
FFmpeg available, it samples the selected video at its playback position
every five seconds while the tile is visible and playback is advancing.
Seeking can refresh the frame sooner. If decoding takes over a second,
Dwell uses nearby keyframes for that video. Pausing keeps the last frame.
For blank or nearly solid video frames, Dwell tries nearby frames and
keeps the last good preview if those are blank too.
Still mode uses the regular artwork or a single thumbnail. Browser
streams and music artwork are unchanged.

**Using mpv without a plugin?** Dwell can read the track title and
playback state from the audio stream. It also recognizes streams
identified as music or video by other players. When only the stream
is available, use the player for play, pause and seeking. System
volume and mute still work in Dwell. An mpv MPRIS plugin can provide
the additional playback controls.

With several players open, Dwell follows the one it last saw start
playing. Choosing **PLAYER** pins that player until its session ends.
If a Snap browser such as Vivaldi doesn't appear, run `dwell restart`
from a regular desktop terminal. A browser can report a title and time
while keeping its cover in a private temporary folder. In that case
Dwell shows a music note.

## Widgets made by others

Besides the five built-in widgets, Dwell can show widgets that other people
(or an AI assistant, for you) have written: for example the Hacker News
front page, your GitHub pull requests, or free disk space. A widget is a
small folder of text files.

**Install one** from its repository address. Open a terminal in the folder
that holds `dwell.exe` (in Explorer: right-click the folder background >
**Open in Terminal**) and type:

```
.\dwell widget install https://github.com/<owner>/<repository> | Out-String
```

(In Command Prompt: `dwell widget install https://...` without `.\` and
`| Out-String`.)

The widget's author tells you the exact address. Dwell downloads it, checks
it, and puts it in your widgets folder (tray > **Layout** > **Open widgets
folder**). Installing never runs anything.

**Show it:** add a tile for it to a layout, named `custom:` plus the
widget's name:

```json
{ "widget": "custom:hn-front-page", "col": 13, "row": 0, "cols": 11, "rows": 9 }
```

`dwell widget list` shows installed widgets, the smallest tile each needs,
and whether they need your approval.

**Approval.** A widget that only shows things, or fetches public data
from the sites it names, runs at once. A widget that would run a program
on your PC, or send one of your tokens to a website, shows an approval
screen on its tile first: what it runs or sends, and where. Nothing happens
until you press **ALLOW**. If anything in its folder changes later (an
update, an edit), it asks again. Only allow widgets you trust: a widget that
runs a program can do anything your Windows account can.

If a widget needs a token, its tile asks for it after you allow it, with a
password field; the token goes into Credential Manager, never into a file.

**Update one** installed from a repository: `dwell widget update <name>`.
**Remove one:** delete its folder from the widgets folder and its tile from
your layout.

Writing your own widgets: [custom-widgets.md](custom-widgets.md).

## Where your data lives

On Windows the standalone app uses `%APPDATA%\Dwell`. The Microsoft
Store edition uses
`%LOCALAPPDATA%\Packages\NxtBigByte.DwellInteractiveScreensaver_ch8dssadybbm6\LocalState\Dwell`.
Open **Settings → General → Open settings.json** to find your active file.
If you want to keep local tasks and layouts, back up the folder before
removing a Store installation. Windows Credential Manager holds secrets
separately. Read the [privacy policy](../PRIVACY.md) for the data Dwell
uses and the services each widget contacts.

| File | What it is |
|---|---|
| `settings.json` | Your settings. |
| `todos-local.json` | Your local task list. |
| `pomodoro.json`, `pomodoro-log.json` | The running timer, and completed rounds (30 days). |
| `weather-cache.json`, `calendar-cache.json`, `todos-todoist.json` | Last copies, so the dashboard has something to show at once and while offline. Safe to delete. |
| `migration.txt` | What was imported from the old app. |
| `crash-log.txt`, `recovery.json` | Crash history (see below). |
| `update-check.json`, `update-install.json`, `updates\` | Update state. |
| `widgets\` | Widgets made by others. |

**Backing up:** copy `settings.json` and `todos-local.json`. Secrets are not
in the folder; after restoring on another PC, paste your token and calendar
link into settings.json again.

**Removing Dwell completely:** untick **Start at login**, **Quit Dwell**,
delete `dwell.exe` (and `dwell.previous.exe` next to it, if there), delete
`%APPDATA%\Dwell`, and in Credential Manager > Windows Credentials remove
the entries that start with `Dwell:`.

## Updates

**Microsoft Store edition.** Open **Settings → Updates → Open Microsoft
Store** to review updates. The Store handles downloads and installation.
The GitHub update settings below apply to standalone installations.

**Standalone builds.** Dwell looks for a new version
a few minutes after it starts and then about every six hours (only when the
PC is online and not on a metered connection). When there is one, Dwell
downloads it, checks that it really comes from Dwell's author (every release
is signed), replaces itself and restarts, hidden, the way it was. It never
does this while the dashboard is open, a focus round is running or a
full-screen app is in front; it waits for a quiet moment. Afterwards one
notification says "Updated to v...". That is all you see of it.

If you would rather decide yourself, turn **Install by itself** off on the
settings screen's Updates tab: then a notification tells you about a new
version and the tray menu gets **Update to v...** to click.

If the new version fails to start, Dwell goes back to the previous one by
itself and tells you.

**Check now:** the settings screen's Updates tab > **CHECK FOR UPDATES**
(the answer appears under the button, and so does the progress of an update
on its way in), or tray > **Check for updates…**. Both answer either way
("Dwell is up to date", or why it couldn't check).

**If you downloaded a newer `dwell.exe` yourself:** you don't need to. The
file from the releases page is the app, not an installer, and Dwell never
copies a downloaded file over itself. Opening it while an older Dwell runs
tells that Dwell to update itself the usual way (download, signature check,
restart); a message says so, and the downloaded file can be deleted.

**Options** in `updates`:

| Option | Default | What it does |
|---|---|---|
| `autoCheck` | `true` | Look for new versions in the background. `false`: only **Check for updates…** looks. |
| `autoInstall` | `true` | Install a new version without a click (still only at a quiet moment). `false`: wait for your click on **Update to v...**. |
| `prerelease` | `false` | Also offer test versions. |

If installing fails because Dwell's folder can't be written (for example it
is in `Program Files`, or Windows' Controlled Folder Access blocks it), the
message says so: move `dwell.exe` to a folder of your own such as
`%LOCALAPPDATA%\Programs\Dwell`, or allow Dwell under Windows Security >
Virus & threat protection > Ransomware protection > Allow an app.

Details for the curious: [updates.md](updates.md).

## If Dwell crashes

Dwell restarts by itself within a few seconds, hidden, and a notification
says it restarted. Your settings, tasks and timer are kept (a running focus
round comes back paused).

- **A widget made by others that crashed Dwell** is turned off; its tile says
  so, with **Try again** and **Open folder**. The other widgets keep
  working.
- **Safe mode.** If Dwell crashes three times within ten minutes for no
  clear reason, it restarts in safe mode: widgets made by others are off, and
  a built-in widget that was working when it crashed is paused. A note on the
  dashboard and the tray menu offer **Try again normally**. Safe mode lasts
  until you choose that (or a new version is installed), also across a
  restart of the PC.
- **Giving up.** If it keeps crashing even in safe mode, Dwell stops and shows
  one message with the path of its crash log.

**Crash log:** tray > **Open crash log** (shown once there has been a
crash), or `crash-log.txt` in the Dwell folder. It records what Dwell was
doing, with personal details removed. It is never sent anywhere; attach it
if you report a problem.

Quitting from the tray, or ending Dwell in Task Manager, is never treated
as a crash: it stays closed.

More detail: [recovery.md](recovery.md).

## Troubleshooting and questions

**I started Dwell and nothing happened.** That's expected: Dwell lives in
the tray. Look for its icon by the clock (it may be behind the ^ arrow) and
click it, or press `Ctrl+Alt+Space`. Running `dwell.exe` again also opens
the dashboard.

**The shortcut does nothing.** Check the tray's **Show now** label for
the active combination. If no key appears, open **Settings → General →
Show shortcut**. Type a combination such as `Ctrl+Shift+D` and save. Use
Ctrl, Alt or both, optionally Shift, plus a letter, digit, Space or F1–F12.
Clear the field to disable it. A global shortcut can take precedence over
another app's shortcuts.

On GNOME, Dwell checks the app, custom and desktop shortcuts it can read
when Settings opens. An amber warning appears under **Show shortcut** as
you type if another binding matches. The warning is advisory. Shortcuts
private to an app may be invisible to GNOME.

On a fresh GNOME Wayland installation, if the requested combination
already belongs to another app, Dwell offers **Replace** or **Keep existing**
once after desktop approval. Replace removes only that combination from
the older app. It preserves other keys and leaves system shortcuts and
custom commands alone. An upgrade or a later change in Settings does
not trigger replacement. This integration uses the system Python 3
and PyGObject, with Zenity for the confirmation.

Wayland desktops control the final binding and may ask for approval.
The active combination can differ from the one you typed. If necessary,
open the dashboard with `dwell show`.

**The dashboard never opens by itself.** It waits for 5 minutes (or your
`idle.timeoutSeconds`) without mouse or keyboard input, and not while a
full-screen app is in front (set `idle.suppressWhenFullscreen` to `false` to
change that). A video playing in a browser window can also hold the
display awake. Dwell respects Windows display requests and GNOME video
inhibitors even if you have no Now Playing widget. Use `dwell show` to
open it anyway. Anything that moves the mouse or presses keys for you (a
"mouse jiggler" app, a very sensitive mouse) keeps resetting the count. In
safe mode after repeated crashes it may only open when you ask.

**The weather says "Set your location" or "No place called ...".** Add your
city to settings.json ([Time and weather](#time-and-weather)). If the name
isn't found, check its spelling or add the country, for example
`"Paris, FR"`.

**The calendar says "Connect a calendar" but I don't use one.** Pick a
layout without a calendar (Sidecar, Clock, Focus), or set
`"widgets": { "calendar": { "provider": "none" } }` for a plain month.

**Todoist says the token was rejected.** Copy a fresh token from Todoist
(Settings > Integrations > Developer) and paste it over the
`{ "secret": ... }` value of `apiToken` in settings.json, then save.

**I edited settings.json and nothing changed.** Look for an amber banner on
the dashboard or a ⚠ item in the tray menu: there is a mistake in the file,
and Dwell is still using the last good settings. See
[When settings.json has a mistake](#when-settingsjson-has-a-mistake).
Also make sure you saved the file (Ctrl+S).

**The dashboard shows only one tile and a line saying it needs a larger
screen.** The screen is too small for that layout to be readable; see
[Small screens](#small-screens). On a larger monitor it shows the full
layout again.

**How do I quit?** Right-click the tray icon > **Quit Dwell**.

**How do I stop it starting with Windows?** Untick **Start at login** in the
tray menu.

**Can I move `dwell.exe`?** Yes. If **Start at login** is ticked, start the
moved copy once: Dwell updates the start-up entry to the new path.

**`dwell --help` and other commands print nothing, or print after the
prompt.** `dwell.exe` is a tray program, so a terminal doesn't wait for it.
In PowerShell add `| Out-String` (`.\dwell --help | Out-String`); in Command
Prompt the text appears after the next prompt.

**Does Dwell work on Mac or Linux?** On Linux, yes: see
[Dwell on Linux](#dwell-on-linux). Not on a Mac yet.

**Can I choose a daytime scene?** Press `S` and select **General → Desktop
style → Playful · Day** on the [four-tile dashboard](#desktop-monitors).

**Where do I report a problem?** On the project's GitHub page
(github.com/priyanshu0x/dwell), with the crash log if there is one.
