---
name: dwell-widget
description: Create, fix or review a custom widget for Dwell, the idle dashboard - a folder with widget.json and a Slint UI file, whose data comes from a URL that Dwell fetches itself or from a small Rhai script that Dwell runs in a sandbox on every system - and validate it with the `dwell widget` command line. Use when the user asks for a Dwell widget or dashboard tile ("make a Dwell widget that shows ...", "add X to my Dwell dashboard"), or asks to fix, check or install one.
---

# Writing a Dwell widget

A Dwell custom widget is a folder in the user's widgets folder:

```
<widgets folder>\<id>\
  widget.json    manifest: id, name, minimum tile size, data source, secrets, hosts
  widget.slint   the UI: a Slint component that fills the tile body
  data.rhai      only if the data needs logic (step 1)
  sample.json    a realistic copy of what the source returns (for checks and previews)
```

Dwell gets the data while the dashboard is open, sets each key on the
component's `in property` of the same name, and draws the tile's panel and
header itself.

You work only through the `dwell widget` CLI and your editor. Reference:
[manifest, URL source and map](reference/manifest.md) · [scripts and the host API](reference/script.md) ·
[Slint API and pitfalls](reference/slint-api.md) · [data types, and commands](reference/data.md) ·
[complete examples](reference/example.md).

## 0. Find the CLI

`dwell.exe` is a windowed program: always **pipe** its output
(`| Out-String`, `| ConvertFrom-Json`) or use `--out <file>`. Without a pipe
PowerShell doesn't wait for it, so you get no output and no
`$LASTEXITCODE`; `$x = & $dwell ...` alone is not enough either.

```powershell
$dwell = (Get-Command dwell.exe -ErrorAction SilentlyContinue).Source   # else ask the user where dwell.exe is
& $dwell widget path | Out-String                                        # must print a folder ending in \widgets
```

Use `dwell.exe`, not a `dwell` script: the older Kotlin Dwell installs a
`dwell.cmd` launcher that doesn't know `widget`. If `widget path` doesn't
print a folder, you have the wrong program: ask the user for the path to
the Rust `dwell.exe`. In Dwell's source repository, `cargo build --release`
puts it in the target folder (`cargo metadata --format-version 1` shows
`target_directory`).

## 1. Decide what to build (before writing files)

**Where the data and the logic come from, in this order:**

1. **URL + `map`** when the data is JSON on the web and needs only
   picking, renaming, counting, unit maths, "3h ago" or dates. No code,
   nothing to approve for public data. (Step 3a.)
2. **A script** (`data.rhai`) when it needs logic: several requests
   combined, filtering, sorting, decisions, remembering things between runs
   (hidden items), or facts about the machine (drives, memory, CPU,
   battery, uptime). Scripts run in Dwell's sandbox on every system, need
   nothing installed, and need no approval unless they send a secret.
   (Step 3b.)
3. **A command** (PowerShell, a program) **only if the user explicitly
   needs something the host API can't do** (a local program's output, the
   registry, files). It is Windows-only or system-specific, always needs
   approval, and `check` warns about it. Tell the user why a script won't
   do before writing one; see [data.md](reference/data.md#commands-the-escape-hatch).

Presentation (colours from values, fallbacks, how many rows fit) goes in
Slint expressions in widget.slint. Widgets can't contain Rust or other
compiled code; a script is the answer to "real code".

- **API.** Prefer an API without a key, then one with a token (declare a
  secret). Never invent data; never scrape a site that forbids it; send
  nothing about the user except what the API needs. User choices (a city,
  a user name, a repository) are options: `{{option.name}}` in a URL,
  `option("name", default)` in a script; set in settings.json, not
  hard-coded.
- **Shape**: a list (`url` or `script` template), one big number (`stat`),
  labelled values (`kv`), no data at all (`blank`).
- **Refresh**: as slow as is useful (`refreshSeconds`; 300-1800 for web
  APIs, mind their rate limits; 10-60 for local facts).
- **Id**: short, lowercase, dashes: `hn-front-page`, `github-prs`.

## 2. Scaffold

```powershell
& $dwell widget new hn-front-page --template url --name "Hacker News" | Out-String     # URL + map
& $dwell widget new hn-digest --template script --name "HN digest" | Out-String        # a script (requests, logic)
& $dwell widget new mem --template stat --name "Memory" | Out-String                   # one number, from a script
```

It prints the folder. Everything you write goes there. The template already
checks clean; change it step by step and check often.

## 3a. URL source: request, then map

1. Find the endpoint and look at a real response. Set `source.url`
   (https only), `query`, and `headers`/`method`/`body` if the API needs
   them, then save what it returns and read it:

   ```powershell
   & $dwell widget check "<widget folder>" --save "$env:TEMP\response.json" | Out-String
   ```

2. Write `map`: one rule per property, JSON Pointers into the response
   (`/hits/0/title`; inside `each`, relative to the element). Rules and
   transforms are in [manifest.md](reference/manifest.md#the-map). Typical:

   ```json
   "map": {
     "subtitle": { "path": "/total_count", "suffix": " open" },
     "items": { "each": "/items", "limit": 20, "fields": {
       "text": "/title",
       "meta": { "concat": ["/repo/name", { "path": "/updated_at", "format": "age" }], "separator": " · " },
       "url": "/html_url"
     } }
   }
   ```

3. Tokens: declare the secret in `secrets` and reference it as
   `{{secret.NAME}}` in a header or query value, never in `url`. Extra hosts
   the API redirects to go in `network` (enforced).
4. Save a trimmed, made-up copy of the response as `sample.json` (keep the
   real shape, invent the values, no personal data).

If you find you need a condition on the data, a filter, a sort or a second
request, switch to a script (3b); don't fight the map.

## 3b. Script source

Read [script.md](reference/script.md) first: the Rhai you need, the whole
host API, and the mistakes `check` reports. The essentials:

```json
"source": { "script": "data.rhai", "refreshSeconds": 900, "timeoutSeconds": 20 },
"network": ["hn.algolia.com"]
```

```rhai
// The last value is the data: a map of the properties.
let reply = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "front_page" } });
let items = [];
for hit in sorted_by_desc(reply.hits, "points") {
    if (hit.points ?? 0) < 100 { continue; }
    items.push(#{ text: hit.title, meta: format_age(hit.created_at_i), url: hit.url ?? "" });
}
#{ subtitle: `${items.len()} hot`, items: take(items, 20) }
```

Look at the real response first, as in 3a: put a throwaway
`log(to_json(take(reply.items, 1)));` (or the whole small response) in the
script and run `check`; the log shows the shape. Remove it when done.

Rules:
- List every host the script contacts in `"network"` (https only; others are refused). Replace the template's host.
- Map keys and struct fields must match the Slint properties exactly (`-` and `_` count as the same).
- A JSON `null` and a missing key are `()`: use `value ?? ""` for text.
- Text to a number: `parse_int(text)`, `parse_float(text)`; a float to an int: `x.to_int()`.
- Interpolation only in backticks: `` `${n} open` ``; `"${n}"` is literal text.
- Functions (`fn`) before the final map; they can't see outer variables (pass them in).
- State between runs: `store_get(key, default)` / `store_set(key, value)`. Never files.
- Secrets: `"Bearer {{secret.NAME}}"` inside a header (or query/body) value; the script never sees the value.
- Facts that a system can't report are `()`: show "not available" instead of failing.
- `log(...)` shows in `check`; use it to see what came back.

Interactive widgets: an action calls a function of the script with the
text the UI passes (`"actions": { "hide": { "function": "hide" } }` and
`fn hide(arg) { ... }`; in Slint `Dwell.run("hide", item.id)`); usually it
changes the store, and the data refreshes after it.

`sample.json` for a script is the script's **result** (the map it returns),
with invented values. `check` with `--sample` uses it; `--no-run` only
compiles the script.

## 4. Write the UI

Edit `widget.slint`. The **last exported component** is the widget; it
`inherits Rectangle` and fills its parent (use `root.width`/`root.height`).
Declare one `in property` per data key, with matching types (a list of
maps = `[MyStruct]`). Import Dwell's look:

```slint
import { T, Tone, Dwell, ListRow, Stat, Card, Meter, Eyebrow, Title, Body, Meta, BigValue, Chip, EmptyState } from "@dwell";
```

Must-follow rules (more in [slint-api.md](reference/slint-api.md)):
- Colours from `T` / `Tone.color(n)`; fonts `T.sans` / `T.mono`. No hard-coded colours except subtle `#ffffff08`-style overlays.
- Show whole rows only: `property <int> fits: max(0, floor(root.height / 32px));` then `visible: i < root.fits`. Keep the data to what a tile can show (`take(list, 20)`, `"limit": 20`): hidden rows still cost CPU on every redraw.
- Elide long text (`overflow: elide`) and give text an explicit `width`. Right-aligned text: fixed `width` + `horizontal-alignment: right`, never `x: parent.width - self.width` without a width (`check` reports it as `ui.self-sized-position`).
- Lengths need units (`12px`); turn a number into a length with `n * 1px`; text from numbers with `"\{n}"`.
- Elements inside `VerticalLayout`/`HorizontalLayout` can't set `x`/`y`.
- No `Window`, no `std-widgets.slint`, no `transform`/`rotation` to resize, no endless animations, no `animation-tick()`.
- Add `in property <string> subtitle;` and give it a short summary ("3 OPEN"); Dwell shows it in the header.
- Empty data needs an `EmptyState` that says what is going on.

## 5. Fill in widget.json

Set `name`, `description` (replace the template's), `variants` (smallest
tile in 48 px grid steps: `n` steps = `n*48-20` px; most widgets need 6-8
columns, 4-6 rows),
`refreshSeconds`, `timeoutSeconds`, `network` (every host a script
contacts), `secrets` (names + where to get them), `sample`.
Full schema: [manifest.md](reference/manifest.md).

The header and padding take about 95 px of a tile's height, so the body
the widget gets is roughly: 4 rows → 80 px (2 list rows of 32 px), 5 → 125
px (3 rows), 6 → 175 px (5 rows), 8 → 270 px (8 rows). Pick `minRows`
from how many rows the widget must show; check it in the screenshot.

## 6. Check until clean

```powershell
& $dwell widget check "<widget folder>" --json | Out-String
```

Loop until `"ok": true`. Each problem has `file`, `line`, `column`,
`message` and `fix`: do what `fix` says. `check` fetches the URL or runs
the script once (`--sample` checks with sample.json only, `--data file.json`
with another file, `--no-run` only compiles, `--save file.json` keeps the
raw response). For a script the report also lists its requests
(`data.requests`), its log (`data.log`) and its steps. Read the warnings
too; remove their cause unless it is deliberate. Also look at
`properties[].setByData`: a property the data never sets is usually a typo.

| code | usual cause → fix |
|---|---|
| `manifest.unknown-key` | typo in a key; `fix` names the right one |
| `manifest.id-folder` | id differs from the folder name → make them equal |
| `manifest.url` | not https, secret in the URL, undeclared secret → see `fix` |
| `manifest.map` | a rule that isn't valid (bad pointer, unknown format) → see `fix` |
| `manifest.script` | `script` isn't a .rhai file in the folder, bad `function` name |
| `script.compile` | Rhai syntax or an undeclared variable at file:line:col → [script.md](reference/script.md#common-mistakes-and-what-check-says) |
| `script.runtime` | an error while running (wrong arguments, host not in `network`, HTTP error, `throw`) at file:line:col → see `fix` |
| `script.result` | the script didn't end with a map → end with `#{ ... }` |
| `script.limit` / `script.timeout` | endless loop, too much data, too slow → see `fix` |
| `script.function` | an action names a function the script doesn't define |
| `script.no-network` | the script makes requests but `network` is empty |
| `url.status` | `HTTP 4xx/5xx from host: <the API's message>` → URL, query, headers, token |
| `url.not-json` | the URL is a web page, not the API endpoint |
| `data.map` | `map.items[3].title: /items/3/name matches nothing: ...` → fix the pointer, or add `"default"` |
| `ui.compile` | Slint error at file:line:col → see `fix` and slint-api.md |
| `data.type` | `path: expected X, got Y` → change the map/script or the property type |
| `data.warning` | key with no property, or extra fields → rename or drop them |
| `command.portability` | a command: works on some systems only → use a script unless the user needs the command |
| `secret.missing` | the widget needs a token you don't have: check with `--sample`; never ask the user to paste a token to you |

## 7. Look at it

```powershell
& $dwell widget preview "<widget folder>" --shot "$env:TEMP\dwell-widget.png" | Out-String
& $dwell widget preview "<widget folder>" --size 12x8 --shot "$env:TEMP\dwell-widget-big.png" | Out-String
```

Open the PNG(s) with your image viewer/reader tool and look critically:
text cut off or overlapping, empty space, rows half visible, unreadable
contrast, wrong subtitle, things not aligned to the 22 px tile padding the
header uses. Fix, check, shoot again. Compare with a built-in feel: calm,
dark, few colours, mint for good, amber for attention, rose for bad.

## 8. Hand over

Tell the user, briefly:
1. Where the widget is and what it shows.
2. **What it does**: the URL it fetches, or what its script does and which
   hosts it contacts (`requests` from check), how often, which secrets it
   needs and where to get them, which options it reads from settings.json.
3. Whether it needs approval: a command, or a URL/script that sends a
   secret, shows an approval screen on the tile and does nothing until they
   press **ALLOW** (and asks again after any edit); a URL or script without
   a secret needs none. Secrets are entered on the tile and kept in
   Windows Credential Manager.
4. How to place it, e.g. in settings.json `"layouts"`:
   `{ "widget": "custom:<id>", "col": 13, "row": 0, "cols": 8, "rows": 6 }`
   (or add it to an existing layout; tiles must not overlap), and options
   under `"widgets": { "custom:<id>": { ... } }`.
5. The screenshot path.

To install someone else's widget: `dwell widget install <https://github.com/...> [--path <folder>] [--ref <ref>]`
downloads, checks (`--no-run`) and installs it without approving it;
read its files before the user allows it.

Never: approve the widget yourself (don't edit `customWidgets.approved`),
store or handle the user's tokens, put secret values in any file, or run a
widget you didn't write without `--no-run` and reading its files first.
