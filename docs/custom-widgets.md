# Custom widgets

A custom widget is a folder of plain text files that Dwell loads at run
time, without being rebuilt: a manifest (`widget.json`), a Slint UI file
(`widget.slint`) and, if it shows data, a script that prints that data as
JSON. It sits in a layout tile like a built-in widget and looks like one,
because it is drawn with the same design tokens and controls.

You can write one by hand, or ask an AI coding assistant to: the
[`skills/dwell-widget/`](../skills/dwell-widget/SKILL.md) skill teaches it
the format and the `dwell widget` commands below, so a request like "make a
Dwell widget that shows my open GitHub pull requests" ends with a checked
widget in your widgets folder and a screenshot of it.

- [Where widgets live](#where-widgets-live)
- [The folder](#the-folder)
- [widget.json](#widgetjson)
- [Data: from JSON to the UI](#data-from-json-to-the-ui)
- [The Slint file and the `@dwell` API](#the-slint-file-and-the-dwell-api)
- [Interaction](#interaction)
- [Placing a widget in a layout](#placing-a-widget-in-a-layout)
- [Safety: what Dwell does and does not protect against](#safety)
- [The `dwell widget` command](#the-dwell-widget-command)
- [Examples](#examples)
- [Limits and pitfalls](#limits-and-pitfalls)

## Where widgets live

`%APPDATA%\Dwell\widgets\<id>\`, one folder per widget, named after the
widget's id. Tray > Layout > **Open widgets folder** opens it.

To keep widgets somewhere you back up (a git repository, OneDrive), point
Dwell at that folder in settings.json:

```json
"customWidgets": { "folder": "%USERPROFILE%\\OneDrive\\dwell-widgets" }
```

`%VARIABLES%` are expanded; a relative path is relative to `%APPDATA%\Dwell`.
A widget folder never contains secrets (see [Secrets](#secrets)), so it is
safe to push to a public repository. `dwell widget path` prints the folder
in use.

## The folder

```
widgets\
  github-prs\
    widget.json      the manifest (required)
    widget.slint     the UI (required; the name can be changed in the manifest)
    data.ps1         prints the data (only for a command source)
    sample.json      example data (optional; for previews and checks)
```

Only text files, all of them part of the widget: Dwell fingerprints every
file in the folder, and any change means the user is asked again before it
runs (see [Safety](#safety)). So a script must never write into its own
folder: it gets `DWELL_CACHE_DIR` for that. Links (symlinks, junctions) are
refused. A `.git` folder at the top of a widget folder is ignored.

## widget.json

```jsonc
{
  "apiVersion": 1,                 // required. A newer number is refused with "needs a newer Dwell".
  "id": "github-prs",              // required. = the folder name. 2-40 chars: a-z, 0-9, single dashes.
  "name": "Pull requests",         // required. The tile's header.
  "description": "…",              // optional, for people.
  "ui": "widget.slint",            // optional (default widget.slint). Its last exported component is shown.
  "variants": [                    // required, at least one; the first is the default.
    { "id": "list", "minCols": 8, "minRows": 6 }   // smallest tile, in 48 px grid steps (2-64)
  ],
  "source": {                      // optional: leave it out for a widget with no data.
    "command": "powershell",       // a program on PATH ("powershell" is always Windows PowerShell 5.1)
                                   // or a file inside the folder ("bin/tool.exe"). Never .bat/.cmd/cmd.exe.
    "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "data.ps1"],
    "timeoutSeconds": 20,          // 1-120 (default 20). The whole process tree is stopped after it.
    "refreshSeconds": 600          // at least 10 (default 300); only while the dashboard is open.
  },
  // or, instead: "source": { "file": "data.json", "refreshSeconds": 30 }
  //   a JSON file, relative to the folder or absolute (%VARIABLES% expanded); runs nothing.
  "secrets": [                     // optional. Names only; values never live in the folder.
    { "name": "GITHUB_TOKEN", "description": "Where to get it, what access it needs", "required": true }
  ],
  "network": ["api.github.com"],   // optional. Hosts the script contacts; shown on the approval screen.
  "actions": {                     // optional. Commands the UI may trigger (see Interaction).
    "hide": { "command": "powershell", "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "hide.ps1"],
              "timeoutSeconds": 10, "refresh": true }
  },
  "sample": "sample.json"          // optional. Example output, for `check --sample` and the checker.
}
```

Unknown keys are reported (with the nearest known key: `"refreshSecs"` →
did you mean `"refreshSeconds"`?) and ignored. `dwell widget check` reports
every mistake with its line and column.

**The command** runs with the widget folder as its working directory,
without a shell (each `args` entry is passed as one argument; nothing is
split or expanded), without a console window, in a Windows job object that
is killed with all its child processes when the command finishes or times
out, with at most 1 GB of memory for the whole tree and 1 MB of output. Its
environment is a minimal one, not Dwell's: Windows' own variables (`PATH`,
`SystemRoot`, `TEMP`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, ...) plus:

| Variable | Value |
|---|---|
| `DWELL_API_VERSION` | `1` |
| `DWELL_WIDGET_ID` | the widget's id |
| `DWELL_WIDGET_DIR` | the widget folder |
| `DWELL_CACHE_DIR` | a folder the widget may write to (`%APPDATA%\Dwell\widget-cache\<id>`) |
| `DWELL_WIDGET_OPTIONS` | `widgets["custom:<id>"]` from settings.json, as JSON (`{}` when absent) |
| each declared secret | its value, under its name |
| `DWELL_ACTION`, `DWELL_ACTION_ARG` | for actions only: the action's name and the UI's argument |

It must print **one JSON object** on standard output and exit with 0.
Anything else is a failed refresh: a non-zero exit (the tile shows the last
line of standard error), a timeout, more than 1 MB, output that isn't UTF-8
JSON. Messages belong on standard error.

### When it runs

When the dashboard opens (unless the last good data is younger than 30
seconds), then every `refreshSeconds` while it stays open, and on Ctrl+R or
the tile's RETRY. Never while the dashboard is hidden. After a failure the
wait doubles each time (at least 30 s, at most an hour, never shorter than
`refreshSeconds`); the last good data stays on screen with an amber footer
("Couldn't refresh (...) · showing data from 12 min ago", RETRY).

## Data: from JSON to the UI

Each top-level key of the JSON sets the property of that name on the
widget's component, which must declare it `in property` (or `in-out`).

| Slint type | JSON | Notes |
|---|---|---|
| `string` | string | numbers and booleans are turned into text |
| `int`, `float`, `length`, `duration`, `angle`, `percent` | number | lengths in design px, durations in ms; `"12"` (a string) is an error |
| `bool` | `true` / `false` | |
| `color`, `brush` | `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"` | |
| `image` | file path | relative to the widget folder, or absolute (e.g. in `DWELL_CACHE_DIR`); PNG, JPEG, SVG |
| `[T]` | array | a single object where an array is expected becomes a one-item list, with a warning (PowerShell unwraps one-item arrays) |
| struct `{a: T, ...}` | object | missing fields take their default; unknown fields are ignored with a warning |
| enum | string | one of the enum's values |

- `-` and `_` are the same in names, as in Slint (`due_date` sets `due-date`).
- `null` means empty: `""`, `0`, `false`, `[]`, a struct of defaults.
- Keys without a property are ignored (a warning in `check`); properties
  without a key keep their current value.
- `subtitle`: if the component has a `subtitle` property (in or out), its
  value is the tile header's second line.
- `variant`: if the component has `in property <string> variant`, Dwell sets
  it to the tile's variant id.
- A type mismatch fails the refresh (the last good data stays) and names the
  place: `items[3].title: expected string, got a number 42`.

## The Slint file and the `@dwell` API

The UI is a [Slint](https://slint.dev/releases/1.19.1/docs/slint/) file
whose **last exported component** is the widget. It inherits `Rectangle`
(never `Window`; leave its own `background` unset so the tile's panel shows
through, and put borders or rounded corners on a child) and fills the area
Dwell gives it: Dwell draws the tile's
panel and header (the widget's name, the subtitle, the ⋮ button) and hands
the widget the body below the header. It works in design pixels; Dwell
scales the whole dashboard to the screen.

It may import other `.slint` files from its own folder, Slint's built-in
elements, and Dwell's API:

```slint
import { T, Tone, Dwell, Card, ListRow, Stat, EmptyState } from "@dwell";
```

`@dwell` is served from inside Dwell (`ui/custom_api.slint` and the
`ui/widget_api.slint` it builds on), so a widget never copies styles and
follows Dwell's look. This is the public widget API for `apiVersion` 1:
things are added to it, never renamed or removed.

| Name | What |
|---|---|
| `T` | Tokens. Colours: `bg`, `panel`, `text`, `text-strong`, `muted`, `faint`, `mint` (good / live), `amber` (warning), `rose` (late / bad), `blue` (info), `rain`, `rain2`, `stroke`, `stroke-soft`, `stroke-line`, `stroke-blue`, `stroke-blue-strong`, `mint-glow`. Fonts: `sans` (Inter Tight), `mono` (JetBrains Mono). |
| `Tone` | `Tone.color(tone)`: 0 neutral (muted), 1 good (mint), 2 warning (amber), 3 bad (rose), 4 info (blue). |
| `Dwell` | Callbacks: `refresh()`, `open-url(string)`, `run(string action, string argument)`. See [Interaction](#interaction). |
| `Mono` | Text in JetBrains Mono, 11 px, muted. |
| `Eyebrow` | Small spaced capitals (mono 10 px, faint): section labels. |
| `Title` | Sans 19 px semibold, strong: the one large line. |
| `Body` | Sans 13.5 px, muted, wraps: explanations. |
| `Label` | Sans 15 px: list text. |
| `Meta` | Mono 11.5 px, faint: numbers and times beside a label. |
| `BigValue` | Mono 800-weight 64 px: one big figure (set `font-size`). |
| `Divider` | A 1 px rule. |
| `Card` | An inset rounded card; `tone` tints it. Takes children. |
| `Chip` | A small rounded tag: `text`, `tone`. |
| `Meter` | A gauge: `value` 0..1, `tone`. |
| `ListRow` | One 32 px list line: `lead` (time, rank), `text`, `meta` (right), `tone`, `url` (clicking opens it), `lead-width`. |
| `Stat` | A label over a value: `label`, `value`, `tone`, `value-size`. |
| `EmptyState` | Centred `title` and `body` for "nothing here". |
| `PillButton` | Dwell's rounded text button: `text`, `primary`, `clicked`. |

Design rules the built-in widgets follow, which a custom one should too:
show whole rows only (compute how many fit from `height`, and say "+N more"),
never scale with transforms, keep text at 9.5 px or more, take colours from
`T` / `Tone` rather than literals, and say what to do in empty states.

## Interaction

Mouse first, kept small and safe:

- `Dwell.refresh()` runs the data source again.
- `Dwell.open-url(url)` opens an `http://` or `https://` link in the
  default browser (the dashboard hides first). Anything else (`file:`,
  paths, other schemes) is refused and the footer says so.
- `Dwell.run("name", "argument")` runs the action the manifest declares
  under that name, with the same rules as the data command, the action's
  name in `DWELL_ACTION` and the argument (at most 2000 characters) in
  `DWELL_ACTION_ARG`. Then, unless the action says `"refresh": false`, the
  data source runs again. A failure shows in the tile's footer.

The UI can only pick a declared action and pass it text; it can never
choose a program or arguments, and nothing in the data can either. The
argument arrives as an environment variable, not on the command line, so
it can't be mistaken for a switch; scripts should still validate it (the
Hacker News example accepts only digits).

## Placing a widget in a layout

In settings.json, a tile names a custom widget as `custom:<id>`:

```json
{ "id": "work", "name": "Work", "tiles": [
  { "widget": "time-weather", "col": 0, "row": 0, "cols": 13, "rows": 16, "options": { "variant": "sidecar" } },
  { "widget": "custom:github-prs", "col": 13, "row": 0, "cols": 11, "rows": 9 },
  { "widget": "calendar", "col": 13, "row": 9, "cols": 11, "rows": 7 }
] }
```

The prefix keeps custom ids apart from built-in ones, now and in the future;
the id is the folder name, so two installed widgets can't share one. A tile
that names a widget that isn't installed, an unknown variant, or a tile
smaller than the variant's minimum is reported in the dashboard's settings
banner (and the tray), like built-in mistakes, and the tile itself says what
is wrong. Unlike those, it doesn't invalidate settings.json: a widget folder
can be added or removed at any time and Dwell notices within seconds.

## Safety

A custom widget's command is a program that runs on your PC. Dwell treats
it that way.

**What Dwell does**

- **Nothing runs before you allow it.** A widget that has a command (a
  data source or an action) shows an approval screen on its tile instead:
  the full command line with the resolved program path, when it runs, the
  folder, the secrets it wants, the hosts it says it contacts, and every
  action's command. Pressing **ALLOW** records a SHA-256 fingerprint of
  every file in the folder in settings.json
  (`customWidgets.approved.<id>`). Editing, adding or removing any file in
  the folder changes the fingerprint, so the tile asks again ("changed
  since you allowed it") and nothing runs until you do. A widget with no
  command (UI only, or a JSON file source) runs nothing and needs no
  approval. `dwell widget` has no command to approve: only the person at
  the dashboard can.
- **No shell.** Commands are started directly with their argument list;
  `.bat`, `.cmd` and `cmd.exe` are refused. Programs are found on `PATH` or
  inside the widget folder; `powershell` always means Windows'
  `System32\WindowsPowerShell\v1.0\powershell.exe`.
- **Containment of mistakes.** Each run is in a job object: a hang is
  stopped at `timeoutSeconds` together with any process it started, a
  flood of output is cut at 1 MB, memory is capped at 1 GB, a crash shows
  no Windows error dialog, and nothing opens a console window. Output that
  isn't UTF-8 JSON, or doesn't fit the UI's types, is a refresh failure
  shown on the tile; the last good data stays.
- **A broken UI can't take Dwell down.** Before loading a widget's Slint
  file into the dashboard, Dwell compiles and renders it in a separate
  `dwell widget check --preflight` process. If that process fails or
  crashes, the tile shows the error and the widget is not loaded.
  Compile errors appear on the tile with file and line.
- **Secrets stay out of the folder and away from other widgets.** Values
  are stored in Windows Credential Manager as
  `Dwell:widget.<id>.<NAME>`, entered on the tile (a password field) after
  approval or piped to `dwell widget secret set`, and passed only to that
  widget's commands, as environment variables. They are never written to
  settings.json, the folder, logs, check reports or tiles. The command does
  not inherit Dwell's environment, so other tokens you keep in environment
  variables don't reach it either.

**What it does not protect against**

- An allowed command runs **with your Windows account's full permissions**.
  It can read and change your files, read your browser's data, use the
  network to send anything anywhere, and start other programs. Windows has
  no lightweight sandbox Dwell could use for scripts; AppContainers and
  Windows Sandbox would need heavy machinery and break most scripts. The
  `network` list is a declaration shown to you, not a firewall rule.
- A secret you give a widget is readable by that widget's script, which
  can send it anywhere. Give tokens the least access that works.
- Approval is for the files as they are. A script that downloads and runs
  code at run time changes nothing in the folder, so it isn't asked about
  again. Read the script before allowing it.
- The preflight check renders the widget with its sample data. A UI that
  only misbehaves (for example crashes Slint's renderer) with particular
  live data can still take the daemon down. Dwell then restarts by itself,
  and the widget that was taking new data or being drawn when it crashed is
  turned off: its tile says it crashed Dwell, how often, and offers Try
  again (see [recovery](recovery.md)).
- Opening links: an allowed widget can open any `http(s)` link, as any web
  page can.

Only allow widgets you have read or trust: your own, or ones an assistant
wrote for you and you looked at. `dwell widget check --no-run` validates a
widget without running its command.

### Secrets

Declare them in the manifest (`secrets`), never their values. After you
allow the widget its tile asks for each required secret with a password
field; SAVE stores it in Credential Manager and the widget runs. To set one
from a terminal: `Get-Clipboard | dwell widget secret set github-prs GITHUB_TOKEN`
(or `$value | ...`; the value is read from standard input, never from the
command line). `dwell widget secret delete <id> <NAME>` removes it.
`--dev` windows keep secrets in memory only.

For `dwell widget check` and `preview` in a terminal, a secret that isn't
stored is taken from an environment variable of the same name, so an author
can test with `$env:GITHUB_TOKEN = '...'` without storing anything. The
dashboard never does this.

## The `dwell widget` command

The release `dwell.exe` is a windowed program: run from a terminal it
attaches to the terminal's console; when its output is captured (a pipe, a
file, an AI assistant's shell) it writes there. PowerShell (5.1 and 7)
doesn't wait for a windowed program unless its output goes into a pipe, and
plain assignment (`$x = & dwell.exe ...`) is not a pipe: write
`dwell widget check x | Out-String` (or `| ConvertFrom-Json` with `--json`)
to get the output in order and `$LASTEXITCODE`, or `--out report.txt`. `--json` gives machine-readable output with
every non-ASCII character escaped. Exit codes: 0 fine, 1 problems found,
2 usage error.

| Command | What it does |
|---|---|
| `dwell widget new <id> [--template list\|stat\|kv\|blank] [--name "Name"] [--dir <parent>]` | Creates `<widgets folder>\<id>` from a template that checks clean. |
| `dwell widget check <folder\|id> [--json] [--no-run\|--sample\|--data <file>]` | Validates the manifest, the scripts' presence and PowerShell switches, compiles the Slint file (errors with file:line:column), runs the data source once (`--no-run`: use the sample instead; `--data`: map a given JSON file), maps the data onto the properties, and renders every variant off screen at its minimum size. Every problem says what is wrong and how to fix it. |
| `dwell widget preview <folder\|id> [--size COLSxROWS] [--variant <id>] [--scale <n>] [--shot <png>] [--no-run\|--sample\|--data <file>]` | Shows the widget alone in a window at a tile size, in Dwell's tile chrome, reloading when a file changes. With `--shot` it renders off screen (no window, no display needed) to a PNG and exits. |
| `dwell widget list [--json]` | Installed widgets, their state (allowed, not allowed yet, changed since allowed, broken), missing secrets, problems. |
| `dwell widget install <folder> [--force]` | Copies a folder into the widgets folder. Git URLs are not supported: clone, then install. |
| `dwell widget secret set\|delete <id> <NAME>` | Stores (value from standard input) or removes a secret. |
| `dwell widget path` | Prints the widgets folder. |

`check` and `preview` run the widget's command (that is what they are for,
on a widget you are writing); use `--no-run` on a widget you haven't read.

A failing check:

```
> dwell widget check my-widget
Checking C:\Users\me\AppData\Roaming\Dwell\widgets\my-widget
  widget     my-widget "My widget" (apiVersion 1; in layouts: "custom:my-widget")
  ...
widget.json:12:5: warning: unknown key "source.refreshSecs" is ignored [manifest.unknown-key]
    fix: Did you mean "refreshSeconds"? Known keys here: command, args, timeoutSeconds, refreshSeconds, file.
widget.slint:21:9: error: Unknown property colour in Text [ui.compile]
    fix: Check the spelling: properties are kebab-case (font-size, border-radius, ...).
output of data.ps1: error: items[2].done: expected bool, got a string "yes" [data.type]
    fix: Print a bool here, e.g. true, or change the property's type in the .slint file.

FAILED: 2 errors, 1 warning.
```

### For tools: JSON output and an MCP server later

Everything above is available as JSON (`--json`), with stable problem
`code`s, positions and fixes, so a Model Context Protocol server can be a
thin wrapper that runs `dwell.exe widget ... --json` and returns its
output: tools `widget_new`, `widget_check`, `widget_preview_shot` (returns
the PNG), `widget_list`. Approval stays in Dwell's UI on purpose; no tool
should be able to allow a widget.

## Examples

In [`examples/widgets/`](../examples/widgets/); install one with
`dwell widget install examples\widgets\<name>`. All run on a stock
Windows 11 (Windows PowerShell 5.1, nothing to install).

| Widget | Shows | Needs |
|---|---|---|
| `metrics` | The Kotlin app's declarative sample, ported: a command prints metrics, shown as cards. | Nothing. |
| `hn-front-page` | The Hacker News front page via the public Algolia HN API; click a story to open it, HIDE (an action) drops it from the list, remembered in `DWELL_CACHE_DIR`. | Network access to hn.algolia.com; no key. |
| `github-prs` | Your open pull requests and those waiting for your review, via the GitHub search API. Has a `-Fixture` mode for testing without a token (`fixtures/` holds made-up replies). | A GitHub token (secret `GITHUB_TOKEN`), network access to api.github.com. |
| `disk-space` | Free space per drive, with gauges. (Written by following the skill.) | Nothing. |

## Limits and pitfalls

- Text input fields, drag and drop, and per-tile options for custom widgets
  are not in apiVersion 1.
- Memory (release build, private bytes, dashboard visible): about +3.5 MB
  for the first custom widget on screen and +3.4 MB for each further one
  (14.4 MB with none, 18.1 MB with one, 31.5 MB with five). Nothing is
  compiled or kept while no custom widget is in the layout on screen, so a
  user without custom widgets pays only for the larger exe (+5.8 MB).
- Known issue: five custom tiles next to the pomodoro tile cost ~17% of one
  core while the dashboard is open (five without the pomodoro: ~4%; one
  with it: ~1%). Not yet explained.
- `PulseDot` doesn't breathe inside custom widgets (the header's does).
- PowerShell 5.1: `ConvertTo-Json` cuts nested data at depth 2 unless given
  `-Depth`; one-item arrays become objects unless passed as
  `-InputObject @($list)`; `Write-Host` and stray output go to standard
  output and break the JSON; a script with non-ASCII text needs to be saved
  as UTF-8 with BOM; `python` on a machine without Python opens the
  Microsoft Store.
