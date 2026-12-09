# Custom widgets

**Who this is for:** people who write custom widgets, or read one before
allowing it, and AI assistants doing that for them. To install a widget
someone shared and put it on your dashboard, the user guide's
[Widgets made by others](guide.md#widgets-made-by-others) is enough.

A custom widget is a folder of plain text files that Dwell loads at run
time, without being rebuilt: a manifest (`widget.json`) and a Slint UI file
(`widget.slint`). If it shows data, the manifest says where the data comes
from: a URL that Dwell fetches itself (most widgets), a script that Dwell
runs in a sandbox (anything with logic), or a JSON file. It sits in a
layout tile like a built-in widget and looks like one, because it is drawn
with the same design tokens and controls.

You can write one by hand, or ask an AI coding assistant to: the
[`skills/dwell-widget/`](../skills/dwell-widget/SKILL.md) skill teaches it
the format and the `dwell widget` commands below, so a request like "make a
Dwell widget that shows my open GitHub pull requests" ends with a checked
widget in your widgets folder and a screenshot of it.

- [What a widget can do, and where its logic goes](#what-a-widget-can-do-and-where-its-logic-goes)
- [Portability](#portability)
- [Where widgets live](#where-widgets-live)
- [The folder](#the-folder)
- [widget.json](#widgetjson)
- [Data from a URL](#data-from-a-url)
- [The map: from a response to the properties](#the-map-from-a-response-to-the-properties)
- [Data from a script](#data-from-a-script)
- [The script host API](#the-script-host-api)
- [Data from a command (the escape hatch)](#data-from-a-command-the-escape-hatch)
- [Data: from JSON to the UI](#data-from-json-to-the-ui)
- [The Slint file and the `@dwell` API](#the-slint-file-and-the-dwell-api)
- [Interaction](#interaction)
- [Placing a widget in a layout](#placing-a-widget-in-a-layout)
- [Safety: what Dwell does and does not protect against](#safety)
- [The `dwell widget` command](#the-dwell-widget-command)
- [Installing from a repository](#installing-from-a-repository)
- [Examples](#examples)
- [Limits and pitfalls](#limits-and-pitfalls)

## What a widget can do, and where its logic goes

In the order to reach for them:

1. **The URL source.** If the data is on the web as JSON (most APIs),
   Dwell fetches it, with any key or token from Credential Manager, and the
   manifest's `map` picks out the values: paths into the response, lists of
   items with renamed fields, counts, sums, "3h ago", local dates and times.
   No code, no approval for public data, and the widget can only reach the
   hosts in its manifest.
2. **A script** (`data.rhai`), for anything with logic: several requests
   combined, filtering and sorting, decisions, state kept between runs
   ("hidden stories"), facts about the machine (drives, memory, CPU,
   battery). Scripts are written in [Rhai](https://rhai.rs/book/), a small
   language that looks like Rust and JavaScript, built into Dwell: nothing
   to install, the same on every system, and run in a sandbox (no files, no
   programs, only the declared hosts), so a script needs no approval unless
   it sends a secret.
3. **Slint's own expressions**, for presentation: conditions
   (`points >= 300 ? T.amber : T.muted`), arithmetic, string joining,
   choosing a link, how many rows fit. They run inside Dwell's UI.
4. **A command** (a program on the PC that prints JSON), only for what the
   script host API can't do. It runs with your account's permissions, so it
   needs your approval, and it works only on the systems it was written
   for. See [the escape hatch](#data-from-a-command-the-escape-hatch).

**Can a widget contain Rust, or other compiled code?** No. Rust has to be
compiled, and neither Dwell nor a typical PC has a compiler; Dwell also
never loads compiled code from a widget folder. Scripts are the answer:
Rhai reads much like Rust (`let`, `fn`, `if`/`else`, `for`, closures),
needs no compiler, and Dwell runs it itself.

## Portability

Dwell runs on Windows today; Linux and macOS are planned. Widgets should
not need porting when that happens:

| Part of a widget | Portable? |
|---|---|
| `widget.json`, `widget.slint`, `sample.json` | Yes: Dwell reads them the same everywhere. |
| URL source and `map` | Yes. |
| Scripts (`.rhai`) and the host API | Yes: the same language and functions everywhere. A fact a system can't report (for example a battery on a desktop PC, or anything on macOS so far) is `()`, never an error, so a script can say "not available" itself. |
| File source | Yes, with a relative path. An absolute path (`C:\...`) is tied to one PC. |
| Commands | No. A command runs a program that exists on some systems only (`powershell` is Windows-only). The manifest can give one per system (`windows`, `linux`, `macos`); on a system it has none for, the tile says "doesn't support this system" instead of failing. `dwell widget check` warns about every command. |

What differs between systems in Dwell itself, for custom widgets: on
Windows a command runs in a job object with a 1 GB cap, on Linux in a
process group with no memory cap (both are killed as a whole tree at the
timeout); secrets live in Windows Credential Manager or the Linux keyring;
the system facts come from Win32 calls or from `/proc` and `/sys` (on
Linux `system_disks()` lists real disks outside the home directory, and a
removable drive's `mount` is its name alone); paths in settings use
`%VARIABLES%` on both, and `~/` on Linux as well. macOS is not built yet.
None of that changes what a widget contains.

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
  hn-front-page\
    widget.json      the manifest (required)
    widget.slint     the UI (required; the name can be changed in the manifest)
    data.rhai        the script (only for a script source or script actions)
    sample.json      example data (optional; for previews and checks)
  .dwell-origins\    where widgets installed from a repository came from
```

Only text files, all of them part of the widget: Dwell fingerprints every
file in the folder, and any change means the user is asked again before it
runs (see [Safety](#safety)). Scripts can't write files at all; they keep
state in their [store](#the-store). A command must never write into its
own folder: it gets `DWELL_CACHE_DIR` for that. Links (symlinks, junctions)
are refused. A `.git` folder at the top of a widget folder is ignored, and
so are folders whose names start with a dot in the widgets folder.

## widget.json

```jsonc
{
  "apiVersion": 1,                 // required. A newer number is refused with "needs a newer Dwell".
  "id": "hn-front-page",           // required. = the folder name. 2-40 chars: a-z, 0-9, single dashes.
  "name": "Hacker News",           // required. The tile's header.
  "description": "…",              // optional, for people.
  "ui": "widget.slint",            // optional (default widget.slint). Its last exported component is shown.
  "variants": [                    // required, at least one; the first is the default.
    { "id": "list", "minCols": 8, "minRows": 6 }   // smallest tile, in 48 px grid steps (2-64)
  ],
  "source": {                      // optional: leave it out for a widget with no data. One of:
    "script": "data.rhai",         // Dwell runs the script in its sandbox (see Data from a script)
    "refreshSeconds": 900,
    "timeoutSeconds": 15
  },
  //   "source": { "url": "https://hn.algolia.com/api/v1/search", "query": { ... }, "refreshSeconds": 900 }
  //     Dwell fetches JSON (see Data from a URL).
  //   "source": { "file": "data.json", "refreshSeconds": 30 }
  //     a JSON file, relative to the folder or absolute (%VARIABLES% expanded); runs nothing.
  //   "source": { "windows": { "command": "powershell", "args": [...] }, "timeoutSeconds": 20, "refreshSeconds": 600 }
  //     a program that prints JSON, per system (see Data from a command).
  "map": {                         // optional. Picks the properties out of the data (see The map).
    "stories": { "each": "/hits", "fields": { "title": "/title", "age": { "path": "/created_at_i", "format": "age" } } }
  },
  "secrets": [                     // optional. Names only; values never live in the folder.
    { "name": "GITHUB_TOKEN", "description": "Where to get it, what access it needs", "required": true }
  ],
  "network": ["hn.algolia.com"],   // Script: the only hosts it may contact (enforced).
                                   // URL source: other hosts a redirect may go to (enforced).
                                   // Command: the hosts it contacts (shown on the approval screen; a declaration).
  "actions": {                     // optional. What the UI may trigger (see Interaction).
    "hide": { "function": "hide" } // calls fn hide(arg) of the source's script
  },
  "sample": "sample.json"          // optional. What the source returns, for `check --sample` and the checker.
}
```

Unknown keys are reported (with the nearest known key: `"refreshSecs"` →
did you mean `"refreshSeconds"`?) and ignored. `dwell widget check` reports
every mistake with its line and column.

### When it runs

When the dashboard opens (unless the last good data is younger than 30
seconds), then every `refreshSeconds` while it stays open, and on Ctrl+R or
the tile's RETRY. Never while the dashboard is hidden. After a failure the
wait doubles each time (at least 30 s, at most an hour, never shorter than
`refreshSeconds`); the last good data stays on screen with an amber footer
("Couldn't refresh (...) · showing data from 12 min ago", RETRY). This is
the same for every kind of source.

## Data from a URL

```jsonc
"source": {
  "url": "https://api.github.com/repos/{{option.repo}}/releases",   // https only; the host is fixed
  "method": "GET",                 // or "POST" (default GET)
  "query": { "per_page": "10", "key": "{{secret.API_KEY}}" },       // added to the URL, encoded
  "headers": { "Authorization": "Bearer {{secret.GITHUB_TOKEN}}", "Accept": "application/json" },
  "body": { "query": "{ viewer { login } }" },   // POST only: JSON, sent as application/json
  "timeoutSeconds": 15,            // 1-60 (default 15)
  "refreshSeconds": 600            // at least 30 (default 300)
}
```

- **References.** `{{secret.NAME}}` is replaced by a secret the manifest
  declares, from Credential Manager; it may appear in header values, query
  values and the body, never in `url` (so a URL Dwell shows never contains
  one). `{{option.name}}` is replaced by `widgets["custom:<id>"].name` from
  settings.json, for non-secret choices such as a user name, a city or a
  repository; `{{option.name|default}}` gives a default. Options may also
  appear in the URL's path (percent-encoded; a `/` in the value stays a
  `/`), never in its host. A missing option fails the refresh with
  "option "repo" isn't set" and where to set it.
- **Only its own hosts.** Requests go to the URL's host. Redirects are
  followed (at most three) only over https and only to that host or a host
  listed in `network`; anything else fails the refresh ("api.example.org
  redirected to cdn.example.net, which widget.json doesn't list"). Headers
  that carry a secret are dropped on a redirect to another host.
- **Limits.** 4 MB of response, `timeoutSeconds` for the whole request,
  Windows' certificate store for TLS, off the UI thread, only while the
  dashboard is visible.
- **Errors** say what happened without the URL (it may hold a secret):
  `HTTP 401 Unauthorized from api.github.com: Bad credentials`, `the
  response from example.org isn't JSON (text/html); it starts with:
  <!DOCTYPE html>`, `api.example.org didn't answer within 15 s`. Secret
  values are scrubbed from anything quoted from a response.
- **POST** is there for query APIs such as GraphQL, which take the
  question in the body and answer with exactly what the widget shows, in
  one request. The body is fixed in the manifest (apart from references):
  nothing from the UI or the data goes into a request.

The response must be JSON. Without a `map`, its top-level keys are the
properties. With a `map`, see the next section.

## The map: from a response to the properties

API responses rarely have the shape a widget wants. `map` builds the
widget's data from any JSON (a URL's response, a file, a script's result,
a command's output): each key is a property of the component, each value a
rule.

```jsonc
"map": {
  "subtitle": { "path": "/hits", "count": true, "prefix": "front page · ", "suffix": " stories" },
  "stories": {
    "each": "/hits",               // an array in the data: one struct per element
    "limit": 20,
    "fields": {                    // struct field -> rule, paths relative to the element
      "title": "/title",           // a string is a path
      "points": "/points",
      "age": { "path": "/created_at_i", "format": "age" },          // "3h"
      "url": { "path": "/url", "default": "" }
    }
  }
}
```

**Paths** are JSON Pointers (RFC 6901): `/hits/0/title` is key `hits`,
element 0, key `title`; `""` is the whole value; `~1` stands for `/` and
`~0` for `~` in a key. At the top level they start at the document, inside
`each` at the current element.

**A rule** is a path string, or an object with exactly one getter:

| Getter | Gives |
|---|---|
| `"path": "/a/b"` | the value there |
| `"value": ...` | a fixed value |
| `"text": "{/count} open in {/repo/name}"` | text with values filled in (`{{` and `}}` for braces) |
| `"concat": [rule, ...], "separator": " · "` | the parts' text joined; empty parts are left out |
| `"each": "/items", "fields": {...}` | a list of structs, one per element (`"item": rule` instead of `fields` for a list of plain values; neither: the elements as they are); `"limit": n` keeps the first n |

and optional steps, applied in this order:

| Step | Does |
|---|---|
| `"default": v` | the result when the path matches nothing, the value is `null`, or `lookup` has no entry; used as given |
| `"count": true` | length of an array, object or text |
| `"join": ", "` | an array of strings/numbers to one text |
| `"multiply": n`, `"divide": n`, `"add": n` | arithmetic on a number (numbers in quotes count): bytes→GB is `"divide": 1073741824`, K→°C is `"add": -273.15` |
| `"round": n` | round to n decimals (0-6) |
| `"lookup": { "open": 1, "closed": 0 }` | replace a value by another (keys are the value as text: `"true"`, `"42"`, `"null"`) |
| `"format"` | `"number"` (1,234,567; with `"decimals": n`), `"bytes"` (91 GB, 4.5 GB, 512 B), `"ago"` (3h ago, in 2d, just now), `"age"` (3h), `"date"` (Mon 7 Dec; another year: 7 Dec 2025), `"time"` (14:05, or 2:05 PM when the clock setting is 12-hour), `"datetime"` |
| `"strftime": "%a %H:%M"` | a date in a pattern of your own ([chrono's codes](https://docs.rs/chrono/latest/chrono/format/strftime/)) |
| `"truncate": n` | at most n characters, with "…" |
| `"prefix": "#"`, `"suffix": " GB"` | text around the result |

Dates for `ago`, `age`, `date`, `time`, `datetime` and `strftime` are
ISO-8601 text (`2026-12-07T08:30:00Z`; without an offset it is UTC; a date
alone is local midnight) or a unix time in seconds (or milliseconds, told
apart by size). They are shown in the PC's time zone.

**Errors** name the property, the JSON Pointer that failed and what is
there, and the manifest line: `widget.json:8:5: error: map.items[1].title:
/results/1/name matches nothing: /results/1 is an object with keys title, n`.
When the response carries an error message of its own (`message`,
`error`, `errors[0].message`), it is added ("The response says: Bad
credentials"). A refresh whose data doesn't fit the map keeps the last good
data on screen, like any failed refresh. `dwell widget check --save
response.json` writes what the source returned, to write paths against.

**The boundary.** The map has no conditions on data, no filtering or
sorting, no loops beyond `each`, no variables and no code; it can't call
anything. Presentation decisions (a colour from a value, a fallback link)
belong in the Slint file. When a response needs real logic (combining two
requests, filtering, sorting, keeping state), write a script.

## Data from a script

```jsonc
"source": {
  "script": "data.rhai",           // a .rhai file in the widget folder
  "timeoutSeconds": 20,            // 1-60 (default 20): the whole run, requests included
  "refreshSeconds": 600            // at least 10 (default 300)
}
```

Dwell runs the file from the top; its **last value is the data**: a map
whose keys are the properties, exactly like a URL's JSON. End the script
with the map and no `;` after it (or `return #{ ... };`).

```rhai
// Two endpoints of a keyless API, combined, filtered and sorted.
let front = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "front_page", hitsPerPage: 30 } });
let ask = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "ask_hn", hitsPerPage: 30 } });
let hidden = store_get("hidden", []);

let items = [];
for hit in sorted_by_desc(front.hits + ask.hits, "points") {
    if hidden.contains(hit.objectID) || hit.points < 50 { continue; }
    items.push(#{ text: hit.title, meta: format_age(hit.created_at_i), url: hit.url ?? "" });
}

#{ subtitle: `${items.len()} stories`, items: take(items, 20) }
```

The [Rhai book](https://rhai.rs/book/) describes the language: `let`,
`if`/`else`, `for x in list`, `while`, `loop`, functions with `fn`,
closures `|x| x * 2`, maps `#{ a: 1 }`, arrays `[1, 2]`, strings in `"..."`
or `` `...${x}...` ``, `()` for "nothing", `??` for a default when a value
is `()`, `try { } catch (e) { }`, `throw "message"`. Widget scripts have
`strict variables` on (a variable must be declared with `let` before use;
`check` reports a typo as a compile error with its line and column), no
`eval`, no `import`, and no access to files, programs, the environment or
the network other than through the host API below.

A `map` may still be applied to a script's result, but a script can
usually build the right shape directly (and format with `format_*`), so
script widgets rarely have one.

**Errors** become the tile's error, with the script's line: `data.rhai:12:5:
there is no function format_bytes ()`. `throw "message"` fails the refresh
with that message. A run that is stopped (time, steps, memory) says why.

## The script host API

These functions are the whole of what a script can do beyond computing,
identical on every system. They belong to `apiVersion` 1: functions are
added, never renamed or removed.

**Web requests**, only over https and only to hosts listed in the
manifest's `network` (enforced, redirects included, as for a URL source):

| Function | Returns |
|---|---|
| `http_get(url)`, `http_get(url, options)` | the response parsed as JSON |
| `http_get_text(url)`, `http_get_text(url, options)` | the response as text |
| `http_post(url, body)`, `http_post(url, body, options)` | `body` (a map or array) sent as JSON; the response parsed as JSON |

`options` is a map: `query` (a map of names to text or numbers, encoded
and added to the URL), `headers` (a map of header names to text), `timeout`
(seconds, 1-60; the run's own deadline always wins). A response that isn't
2xx, isn't JSON, is over 4 MB, or holds more than 20,000 items fails with
the same messages as a URL source (`HTTP 404 Not Found from api.example.org:
...`); `try`/`catch` can handle it. At most 60 requests per run.

**Secrets** are never given to a script. Write `{{secret.NAME}}` in a
header value, a query value or a string in the body, and Dwell substitutes
the declared secret's value when it sends the request. Anything a server
echoes back has the secret's value replaced by `[secret]` before the script
sees it, and logs are scrubbed the same way. Secrets can't appear in the
URL itself.

**Options and settings:**

| Function | Returns |
|---|---|
| `option(name)`, `option(name, default)` | `widgets["custom:<id>"].<name>` from settings.json, or the default (else `()`) |
| `options()` | the whole map |
| `hour24()` | `true` when the clock setting is 24-hour |

**Time and formatting** (times are unix seconds or ISO-8601 text; shown in
the PC's time zone; the same formats as the map):

| Function | Returns |
|---|---|
| `now()` | unix time in seconds |
| `parse_time(t)` | unix seconds from ISO-8601 text or a unix time in seconds or milliseconds; fails if it isn't a date |
| `format_ago(t)`, `format_age(t)` | "3h ago" / "in 2d" / "just now"; "3h" |
| `format_date(t)`, `format_time(t)`, `format_datetime(t)` | "Mon 7 Dec"; "14:05" or "2:05 PM" (the clock setting); both |
| `strftime(t, pattern)` | a pattern of your own (chrono's codes, e.g. `"%a %H:%M"`) |
| `format_number(n)`, `format_number(n, decimals)` | "1,234,567" |
| `format_bytes(n)` | "512 B", "4.5 GB", "91 GB" |

**Data helpers** (besides Rhai's own string, array and map methods):

| Function | Returns |
|---|---|
| `parse_json(text)`, `to_json(value)` | a value from JSON text; JSON text of a value |
| `join(list, separator)` | the items' text joined |
| `clip(text, n)` | at most n characters, with "…" |
| `url_encode(text)` | text for a URL path or query |
| `take(list, n)` | the first n items |
| `sorted_by(list, field)`, `sorted_by_desc(list, field)` | a list of maps sorted by one field (numbers by value, text alphabetically, `()` first) |

**The store**, a small JSON file per widget in its cache folder
(`%APPDATA%\Dwell\widget-cache\<id>\store.json`), kept between runs and
shared by the data script and the actions:

| Function | Does |
|---|---|
| `store_get(key)`, `store_get(key, default)` | the stored value, or the default (else `()`) |
| `store_set(key, value)` | stores text, numbers, booleans, arrays and maps; at most 256 KB in all |
| `store_remove(key)`, `store_keys()` | removes a key; lists them |

**The machine**, read-only. Each returns `()` where the system can't
tell, so a widget can show "not available" rather than fail:

| Function | Returns |
|---|---|
| `system_disks()` | an array of `#{ mount, label, total, free, used, removable }` (bytes): fixed and removable drives, never network drives |
| `system_memory()` | `#{ total, available, used }` in bytes |
| `system_cpu()` | `#{ load, cores }`: load 0.0-1.0 over a quarter second (`()` if unknown) |
| `system_battery()` | `#{ present, percent, charging, plugged }` |
| `system_uptime()` | seconds since the system started |
| `system_os()` | `"windows"`, `"linux"`, `"macos"` or `"other"` |

Nothing identifies you or the PC: no host name, user names, paths under
your home folder, processes or network interfaces.

**Logging:** `log(value)` (and Rhai's `print` and `debug`) add a line to
the run's log, shown by `dwell widget check` (at most 100 lines of 300
characters). The dashboard doesn't show it.

### The store

The store is how a script remembers: hidden items, what was seen last
time, a cached answer. Writes are saved at once, and a data run and an
action of the same widget never overwrite each other's changes. It is not
part of the widget folder, so it doesn't change the fingerprint.

## Data from a command (the escape hatch)

Use a command only for what the host API can't do, and only when the user
needs it: it is tied to the systems it is written for, it runs with the
user's full permissions, and it always needs approval. `dwell widget
check` warns about each one (`command.portability`).

```jsonc
"source": {
  "windows": { "command": "powershell", "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "data.ps1"] },
  "linux":   { "command": "/bin/sh", "args": ["data.sh"] },
  "timeoutSeconds": 20,            // 1-120 (default 20). The whole process tree is stopped after it.
  "refreshSeconds": 600            // at least 10 (default 300); only while the dashboard is open.
}
```

`windows`, `linux` and `macos` each give that system's command; the
older single form `"command": ..., "args": [...]` is one command for every
system (`"powershell"` counts as Windows-only). On a system the widget has
no command for, its tile says "<name> doesn't support Linux" and why,
instead of an error. An action can be a command the same way.

**The command** runs with the widget folder as its working directory,
without a shell (each `args` entry is passed as one argument; nothing is
split or expanded), without a console window, in a Windows job object that
is killed with all its child processes when the command finishes or times
out, with at most 1 GB of memory for the whole tree and 1 MB of output.
`"powershell"` is always Windows PowerShell 5.1; `.bat`, `.cmd` and
`cmd.exe` are refused; a program is found on `PATH` or inside the widget
folder. Its environment is a minimal one, not Dwell's: Windows' own
variables (`PATH`, `SystemRoot`, `TEMP`, `USERPROFILE`, `APPDATA`,
`LOCALAPPDATA`, ...) plus:

| Variable | Value |
|---|---|
| `DWELL_API_VERSION` | `1` |
| `DWELL_WIDGET_ID` | the widget's id |
| `DWELL_WIDGET_DIR` | the widget folder |
| `DWELL_CACHE_DIR` | a folder the widget may write to (`%APPDATA%\Dwell\widget-cache\<id>`) |
| `DWELL_WIDGET_OPTIONS` | `widgets["custom:<id>"]` from settings.json, as JSON (`{}` when absent) |
| each declared secret | its value, under its name |
| `DWELL_ACTION`, `DWELL_ACTION_ARG` | for actions only: the action's name and the UI's argument |

It must print **one JSON value** (normally an object) on standard output
and exit with 0. Anything else is a failed refresh: a non-zero exit (the
tile shows the last line of standard error), a timeout, more than 1 MB,
output that isn't UTF-8 JSON. Messages belong on standard error. A `map`
applies to its output too.

## Data: from JSON to the UI

Each top-level key of the data (the source's JSON or the script's result,
or what the `map` made of it) sets the property of that name on the
widget's component, which must declare it `in property` (or `in-out`).

| Slint type | JSON / script value | Notes |
|---|---|---|
| `string` | string | numbers and booleans are turned into text |
| `int`, `float`, `length`, `duration`, `angle`, `percent` | number | lengths in design px, durations in ms; `"12"` (a string) is an error |
| `bool` | `true` / `false` | |
| `color`, `brush` | `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"` | |
| `image` | file path | relative to the widget folder, or absolute; PNG, JPEG, SVG |
| `[T]` | array | a single object where an array is expected becomes a one-item list, with a warning |
| struct `{a: T, ...}` | object / map | missing fields take their default; unknown fields are ignored with a warning |
| enum | string | one of the enum's values |

- `-` and `_` are the same in names, as in Slint (`due_date` sets `due-date`).
- `null` (`()` in a script) means empty: `""`, `0`, `false`, `[]`, a struct of defaults.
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
panel and header (the widget's name, the subtitle and, for a widget with
secrets, a gear that opens its section of the settings screen) and hands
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

- `Dwell.refresh()` fetches or runs the data source again.
- `Dwell.open-url(url)` opens an `http://` or `https://` link in the
  default browser (the dashboard hides first). Anything else (`file:`,
  paths, other schemes) is refused and the footer says so.
- `Dwell.run("name", "argument")` runs the action the manifest declares
  under that name, with the argument (at most 2000 characters). Then,
  unless the action says `"refresh": false`, the data source runs again.
  A failure shows in the tile's footer.

An action is a script (portable, sandboxed):

```jsonc
"actions": {
  "hide":  { "function": "hide" },                       // fn hide(arg) in the source's script
  "reset": { "script": "reset.rhai", "refresh": true },  // another file, run from the top
  "mark":  { "script": "act.rhai", "function": "mark", "timeoutSeconds": 10 }
}
```

`function` calls `fn name(arg)` of the script (the source's `data.rhai`
unless `script` names another file) with the UI's argument; without
`function` the file runs from the top with the constants `arg` and
`action` set. Default timeout 10 s. Actions usually change the
[store](#the-store), and the data script reads it on the refresh that
follows. An action can also be a command (`"windows": {...}` or
`"command"`), with the same rules as the data command and its argument in
`DWELL_ACTION_ARG`; it then needs approval.

The UI can only pick a declared action and pass it text; it can never
choose a program, a script or arguments, and nothing in the data can
either. Scripts should still validate the argument.

## Placing a widget in a layout

In settings.json, a tile names a custom widget as `custom:<id>`:

```json
{ "id": "work", "name": "Work", "tiles": [
  { "widget": "time-weather", "col": 0, "row": 0, "cols": 13, "rows": 16, "options": { "variant": "sidecar" } },
  { "widget": "custom:github-prs", "col": 13, "row": 0, "cols": 11, "rows": 9 },
  { "widget": "calendar", "col": 13, "row": 9, "cols": 11, "rows": 7 }
] }
```

Options for a widget's `{{option.name}}` references, a script's
`option("name")` and a command's `DWELL_WIDGET_OPTIONS` go in
`"widgets": { "custom:<id>": { "name": "..." } }`.

The prefix keeps custom ids apart from built-in ones, now and in the future;
the id is the folder name, so two installed widgets can't share one. A tile
that names a widget that isn't installed, an unknown variant, or a tile
smaller than the variant's minimum is reported in the dashboard's settings
banner (and the tray), like built-in mistakes, and the tile itself says what
is wrong. Unlike those, it doesn't invalidate settings.json: a widget folder
can be added or removed at any time and Dwell notices within seconds.

## Safety

**What needs your approval.** A widget that runs a command (a data
command or a command action) runs a program on your PC; a URL source or a
script that sends a secret hands that secret to a server. Both show an
approval screen on the tile and do nothing until you press **ALLOW**. A
widget that only shows UI, reads a JSON file, fetches a URL without a
secret, or runs a script without a secret runs nothing outside Dwell's
sandbox, sends nothing of yours and can reach only the hosts in its
manifest, so it needs no approval beyond installing it. Options from your
settings (a city, a user name) are sent to the declared hosts without
approval: you put them there.

**What Dwell does**

- **Nothing runs or is sent before you allow it.** The approval screen
  shows, for a command, the full command line with the resolved program
  path, when it runs, the folder, the secrets it wants, the hosts it says
  it contacts, and every action; for a URL source with a secret, the
  request (`GET https://api.github.com/...`, with `{{secret.NAME}}` shown as
  written, never the value) and which secret goes where ("GITHUB_TOKEN in
  the Authorization header, only to api.github.com"); for a script with a
  secret, the script, which secret may go to which hosts ("GITHUB_TOKEN, in
  requests its script makes, only to api.github.com") and that it runs in
  the sandbox. Pressing **ALLOW** records a SHA-256 fingerprint of every
  file in the folder in settings.json (`customWidgets.approved.<id>`).
  Editing, adding or removing any file in the folder changes the
  fingerprint, so the tile asks again ("changed since you allowed it") and
  nothing runs until you do. `dwell widget` has no command to approve: only
  the person at the dashboard can, and installing or updating a widget never
  approves it.
- **URL sources and scripts reach only their own hosts**, over https,
  enforced by Dwell (see [Data from a URL](#data-from-a-url)). A secret
  can't be sent anywhere else, and the folder can't change where it goes
  without asking you again.
- **Scripts run in a sandbox** (details below).
- **No shell for commands.** Commands are started directly with their
  argument list; `.bat`, `.cmd` and `cmd.exe` are refused. Programs are
  found on `PATH` or inside the widget folder; `powershell` always means
  Windows' `System32\WindowsPowerShell\v1.0\powershell.exe`.
- **Containment of command mistakes.** Each run is in a job object: a hang
  is stopped at `timeoutSeconds` together with any process it started, a
  flood of output is cut at 1 MB, memory is capped at 1 GB, a crash shows
  no Windows error dialog, and nothing opens a console window. Output that
  isn't UTF-8 JSON, or doesn't fit the UI's types, is a refresh failure
  shown on the tile; the last good data stays.
- **A broken UI can't take Dwell down.** Before loading a widget's Slint
  file into the dashboard, Dwell compiles and renders it, and compiles its
  scripts, in a separate `dwell widget check --preflight` process. If that
  process fails or crashes, the tile shows the error and the widget is not
  loaded. Compile errors appear on the tile with file and line.
- **Secrets stay out of the folder and away from other widgets.** Values
  are stored in Windows Credential Manager as
  `Dwell:widget.<id>.<NAME>`, entered on the tile (a password field) after
  approval or piped to `dwell widget secret set`, and used only by that
  widget: substituted by Dwell into its requests, or passed to its commands
  as environment variables. They are never written to settings.json, the
  folder, logs, check reports or tiles, and a script never sees them. A
  command does not inherit Dwell's environment, so other tokens you keep
  in environment variables don't reach it either.

### The script sandbox

A script runs inside Dwell's own process, on a thread of its own, with
these guarantees:

- **No way out but the host API.** Rhai has no file, process, environment,
  socket or module access of its own; `eval` is switched off; modules are
  compiled out (no `import`). Web requests go only to the manifest's hosts,
  over https, through the same enforced client as URL sources.
- **It stops.** Each run has a wall-clock deadline (`timeoutSeconds`)
  checked between operations, a budget of 5,000,000 operations, and web
  requests whose own timeouts end at the deadline. A run that still hasn't
  answered 3 s after its deadline is abandoned and reported as stopped.
- **It stays small.** Limits per run: 32 nested function calls, expression
  nesting of 64 (32 inside functions), 4 MB of text, 20,000 array items and
  20,000 map entries in one value (nested values count towards their
  container), 512 variables, 256 functions, 60 requests, a 256 KB script,
  and at most 128 MB of heap allocated by the script's thread (Dwell counts
  its allocations and stops the run past that). Functions that could build
  a huge value in one step (`replace`, `join`, `url_encode`, JSON parsing)
  check the size first.
- **Its mistakes are tile errors.** Syntax errors, runtime errors, broken
  limits and timeouts become the tile's error with the script's line; the
  last good data stays.
- **A crash during a script doesn't loop.** Release builds of Dwell stop
  the whole process on an internal error ("panic"), and a script can't
  change that. Dwell marks each widget's cache folder while one of its
  scripts runs; if Dwell stopped during a run, the widget waits for RETRY
  ("paused") the next time instead of running again.
  When the crash log can name the script, the widget is turned off at once
  instead: its tile says it crashed Dwell and offers Try again, which also
  clears the paused mark (see [recovery](recovery.md)).

What the sandbox **does not** guarantee:

- It is not a separate process. A bug in Rhai or in Dwell's host functions
  that panics, or a stack overflow Rhai's depth limits fail to prevent,
  stops Dwell (see "paused" above). Dwell's checks and fuzz tests cover deep
  nesting, long operator chains, runaway loops and huge values, but not
  every input.
- Memory: the 128 MB cap is checked between operations, so one native step
  (parsing a 4 MB response, splitting a 4 MB text) can briefly use more
  before it is caught. On systems other than Windows the cap counts the
  whole process's growth, not just the script's thread.
- A script you allow with a secret can send it to any host in `network`, in
  any request it makes, and a server that transforms what it receives (for
  example returns it base64-encoded) could hand it back in a form Dwell
  doesn't recognise. Give tokens the least access that works.
- Hosts are enforced, not their content: a script can send the hosts it may
  reach whatever it computes, including facts about the machine.

**What it does not protect against (commands)**

- An allowed command runs **with your Windows account's full permissions**.
  It can read and change your files, read your browser's data, use the
  network to send anything anywhere, and start other programs. Windows has
  no lightweight sandbox Dwell could use for commands. A command's
  `network` list is a declaration shown to you, not a firewall rule.
- A secret you give a widget with a command is readable by that command,
  which can send it anywhere.
- Approval is for the files as they are. A command that downloads and runs
  code at run time changes nothing in the folder, so it isn't asked about
  again. Read it before allowing it.
- The preflight check renders the widget with its sample data. A UI that
  only misbehaves (for example crashes Slint's renderer) with particular
  live data can still take the daemon down. Dwell then restarts by itself,
  and the widget that was taking new data or being drawn when it crashed is
  turned off: its tile says it crashed Dwell, how often, and offers Try
  again (see [recovery](recovery.md)).
- Opening links: a widget can open any `http(s)` link, as any web page can.

Only allow widgets you have read or trust: your own, or ones an assistant
wrote for you and you looked at. `dwell widget check --no-run` validates a
widget without running its script or command or fetching its URL.

### Secrets

Declare them in the manifest (`secrets`), never their values. After you
allow the widget its tile asks for each required secret with a password
field; SAVE stores it in Credential Manager and the widget runs. To set one
from a terminal: `Get-Clipboard | dwell widget secret set github-prs GITHUB_TOKEN`
(or `$value | ...`; the value is read from standard input, never from the
command line). `dwell widget secret delete <id> <NAME>` removes it. A
stored secret can be replaced or removed on the settings screen too: the
gear in the tile's header opens the widget's section on the Widgets tab,
one row per declared secret, showing only SAVED or NOT SET.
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
| `dwell widget new <id> [--template url\|script\|stat\|kv\|blank] [--name "Name"] [--dir <parent>]` | Creates `<widgets folder>\<id>` from a template that checks clean. `url` (default): a list from a JSON API, no code. `script`: a list worked out by `data.rhai` (requests, filtering, sorting). `stat`, `kv`: one number, or a grid, from a script reading facts about the machine. `blank`: UI only. |
| `dwell widget check <folder\|id> [--json] [--no-run\|--sample\|--data <file>] [--save <file>]` | Validates the manifest, compiles the scripts (errors with file:line:column) and the Slint file, fetches the URL or runs the script or command once (`--no-run`: compile only and use the sample; `--data`: use a given JSON file as the source's output), applies the map, maps the data onto the properties, and renders every variant off screen at its minimum size. For a script it reports the requests it made, its log and how many steps it took. `--save` writes what the source returned (before the map) to a file. Every problem says what is wrong and how to fix it. |
| `dwell widget preview <folder\|id> [--size COLSxROWS] [--variant <id>] [--scale <n>] [--shot <png>] [--no-run\|--sample\|--data <file>]` | Shows the widget alone in a window at a tile size, in Dwell's tile chrome, reloading when a file changes. With `--shot` it renders off screen (no window, no display needed) to a PNG and exits. |
| `dwell widget list [--json]` | Installed widgets, their state (no approval needed, allowed, not allowed yet, changed since allowed, broken), what they fetch or run (and on which systems), missing secrets, where they were installed from, problems. |
| `dwell widget install <folder \| https://repository> [--ref <ref>] [--path <folder>] [--force]` | Copies a folder, or downloads a widget from a repository (see below), into the widgets folder. `--force` replaces an installed one; its stored secrets are kept. Never approves anything. |
| `dwell widget update <id> [--ref <ref>]` | Downloads the newest version of a widget installed from a repository. |
| `dwell widget secret set\|delete <id> <NAME>` | Stores (value from standard input) or removes a secret. |
| `dwell widget path` | Prints the widgets folder. |

`check` and `preview` run the widget's script or command and fetch its URL
(that is what they are for, on a widget you are writing); use `--no-run` on
a widget you haven't read. A script run by `check` uses the real store.

A passing check of a script widget:

```
> dwell widget check hn-front-page
Checking C:\Users\me\AppData\Roaming\Dwell\widgets\hn-front-page
  widget     hn-front-page "Hacker News" (apiVersion 1; in layouts: "custom:hn-front-page")
  variants   list 8x6 (minimum tile, in grid steps)
  script     data.rhai in Dwell's sandbox (no files, no programs)
             every 900 s while the dashboard is open, stopped after 15 s
             may contact only hn.algolia.com (enforced, https only)
  action     hide runs hide(arg) of data.rhai in the sandbox
  component  HackerNews in widget.slint
    in stories          [Story {age: string, comments: int, id: string, points: int, title: string, url: string}]  (set by the data)
    in subtitle         string  (set by the data)
  data from  script, ran in 0.6 s, 3514 bytes, 1144 steps
  requests   GET https://hn.algolia.com/api/v1/search?hitsPerPage=30&tags=front_page -> HTTP 200, 560 ms, 38472 bytes
  rendered   list at 8x6 (364.0x268.0 px): ok

OK: 0 errors, 0 warnings.
No approval needed: its script runs in Dwell's sandbox (no files, no programs), sends no secret, and can reach only hn.algolia.com.
```

A failing one:

```
> dwell widget check my-widget
...
widget.json:12:5: warning: unknown key "source.refreshSecs" is ignored [manifest.unknown-key]
    fix: Did you mean "refreshSeconds"? Known keys here: script, url, method, ...
data.rhai:9:22: error: there is no function format_bytes () [script.runtime]
    fix: format_bytes takes: format_bytes(n). Check the number and kind of the arguments (1 and 1.0 differ: to_int(), to_float()).
widget.slint:21:9: error: Unknown property colour in Text [ui.compile]
    fix: Check the spelling: properties are kebab-case (font-size, border-radius, ...).

FAILED: 2 errors, 1 warning.
```

Other problems read like `response from api.github.com: error: HTTP 401
Unauthorized from api.github.com: Bad credentials [url.status]`,
`data.rhai:4:12: error: http_get: example.org isn't in widget.json's
"network" (it lists only hn.algolia.com) [script.runtime]` and
`widget.json:10:5: warning: source runs a command, which works only on
Windows [command.portability]`.

### For tools: JSON output and an MCP server later

Everything above is available as JSON (`--json`), with stable problem
`code`s, positions and fixes, so a Model Context Protocol server can be a
thin wrapper that runs `dwell.exe widget ... --json` and returns its
output: tools `widget_new`, `widget_check`, `widget_preview_shot` (returns
the PNG), `widget_list`. Approval stays in Dwell's UI on purpose; no tool
should be able to allow a widget.

## Installing from a repository

```powershell
dwell widget install https://github.com/<owner>/<repo>                       # widget.json at the top
dwell widget install https://github.com/<owner>/<repo>/tree/main/widgets/hn  # a folder, on a branch
dwell widget install https://github.com/<owner>/<repo> --path widgets/hn --ref v1.2
dwell widget install https://gitlab.com/<group>/<project>/-/tree/main/hn
dwell widget install https://codeberg.org/<owner>/<repo>.git --path hn       # other hosts: needs git
dwell widget update hn
```

- **GitHub and GitLab** (github.com, gitlab.com) are downloaded by Dwell
  itself, without git: it asks the host's API which commit the branch, tag
  or commit (`--ref`, or the one in a `/tree/<ref>/` address; default: the
  default branch) is, then downloads that commit as a `.tar.gz` over
  HTTPS and reads only the widget's folder from it. Anonymous downloads
  count against the host's rate limit (GitHub: 60 an hour).
- **Any other https host** goes through `git` on PATH (a shallow fetch of
  one commit), with the user's and the system's git configuration switched
  off (no hooks, filters, credential helpers or LFS) and only the https
  transport allowed. Without git, Dwell says so; clone the repository
  yourself and install the folder.
- **Addresses:** https only (no SSH, `git://`, `file:` or local paths), no
  private repositories. A branch name containing `/` can't be told apart
  from a folder in a `/tree/` address: pass it with `--ref`.
- **What is checked before anything is written:** at most 25 MB downloaded
  and 256 MB unpacked; in the widget's folder at most 400 files, 1 MB per
  file and 16 MB in all; only UTF-8 text files (SVG is text; PNG images and
  programs are refused); no links, submodules or device files; no `..`,
  absolute paths, drive letters, or names Windows can't hold (`CON`,
  trailing dots, two names differing only in case). Nothing from the
  download is run.
- **Only a widget that passes `dwell widget check --no-run` is installed**
  (its scripts compile, its UI renders). It is written to a staging folder
  first and moved into place when it passes; with `--force` it replaces the
  installed copy (secrets stored for that id are kept).
- **Not approved.** Installing never approves: a widget that runs a
  command or sends a secret waits for ALLOW on its tile, like any other.
- **Origin.** The address, folder, requested ref, resolved commit and date
  go to `<widgets folder>\.dwell-origins\<id>.json`; `dwell widget list`
  shows them. `dwell widget update <id>` resolves the same ref again and,
  if the commit moved, downloads, checks and replaces the widget. Changed
  files change the fingerprint, so an approval is revoked like any edit.
  A widget installed at a fixed commit moves only with `--ref`.

## Examples

In [`examples/widgets/`](../examples/widgets/); install one with
`dwell widget install examples\widgets\<name>`. None needs PowerShell or
any other program installed.

| Widget | Shows | Source | Needs |
|---|---|---|---|
| `hn-front-page` | The Hacker News front page via the public Algolia HN API; click a story to open it, HIDE drops it for good. | Script (`data.rhai`): fetches, leaves out hidden stories; a `hide` action stores the id in the widget's store. No approval. | Network access to hn.algolia.com. |
| `github-prs` | Your open pull requests and those waiting for your review, in one GraphQL request. | URL (POST) + secret + map; approval shows the token goes only to api.github.com. | A GitHub token (secret `GITHUB_TOKEN`). |
| `disk-space` | Free space per drive, with gauges. | Script reading `system_disks()`. No approval. | Nothing. |

## Limits and pitfalls

- Text input fields, drag and drop, and per-tile options for custom widgets
  are not in apiVersion 1.
- Memory (release build, private bytes, dashboard visible): about +3.5 MB
  for the first custom widget on screen and +3.4 MB for each further one
  (14.4 MB with none, 18.1 MB with one, 31.5 MB with five). A script adds
  nothing between runs: its engine exists only while it runs. Nothing is
  compiled or kept while no custom widget is in the layout on screen, so a
  user without custom widgets pays only for the larger exe.
- CPU: every element of every tile exists even when it is hidden
  (`visible: false`), and the dashboard walks all of them each time it
  redraws, which the header dots' breathing makes it do 12.5 times a
  second. Keep lists to what a tile can show (`"limit": 20` in the map,
  `take(list, 20)` in a script, a page size in the URL) rather than mapping
  hundreds of rows, and don't animate continuously. With five custom tiles
  and the pomodoro the dashboard uses about 2-3% of one core.
- `PulseDot` doesn't breathe inside custom widgets (the header's does).
- Scripts: a missing map key reads as `()`, not an error (`hit.url ?? ""`);
  `1` and `1.0` are different types (`to_float()`, `to_int()`); `try`/`catch`
  is a statement, not a value, so assign inside it; a function can't see
  the variables around it (pass them in); end the script with the data map
  without a `;`, and put `fn` definitions before it.
- Commands, PowerShell 5.1: `ConvertTo-Json` cuts nested data at depth 2
  unless given `-Depth`; one-item arrays become objects unless passed as
  `-InputObject @($list)`; `Write-Host` and stray output go to standard
  output and break the JSON; a script with non-ASCII text needs to be saved
  as UTF-8 with BOM; `python` on a machine without Python opens the
  Microsoft Store.
