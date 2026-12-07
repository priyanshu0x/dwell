---
name: dwell-widget
description: Create, fix or review a custom widget for Dwell, the Windows idle dashboard - a folder with widget.json and a Slint UI file, whose data usually comes from a URL that Dwell fetches itself (or a PowerShell script when it must) - and validate it with the `dwell widget` command line. Use when the user asks for a Dwell widget or dashboard tile ("make a Dwell widget that shows ...", "add X to my Dwell dashboard"), or asks to fix, check or install one.
---

# Writing a Dwell widget

A Dwell custom widget is a folder in the user's widgets folder:

```
<widgets folder>\<id>\
  widget.json    manifest: id, name, minimum tile size, data source, map, secrets
  widget.slint   the UI: a Slint component that fills the tile body
  sample.json    a realistic copy of what the source returns (for checks and previews)
  data.ps1       only if the data needs a script (see step 1)
```

Dwell gets the data while the dashboard is open, reshapes it with the
manifest's `map`, sets each key on the component's `in property` of the
same name, and draws the tile's panel and header itself.

You work only through the `dwell widget` CLI and your editor. Reference:
[manifest, URL source and map](reference/manifest.md) · [Slint API and pitfalls](reference/slint-api.md) ·
[data and PowerShell](reference/data.md) · [a complete example](reference/example.md).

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

- **Data source. Reach for the URL source first.** If the data is JSON
  on the web (almost every API), Dwell fetches it itself: no script, no
  approval for public data, enforced hosts, and a token (a declared secret)
  that can only go to that API's host. Use a **script** only when the URL
  source can't do it: local Windows data (drives, processes, files, the
  registry), several requests combined, filtering or sorting items,
  state between runs, or a response the `map` can't reshape. A widget with
  no data needs neither.
- **Logic goes where it fits.** Picking values out of a response, counts,
  unit maths, "3h ago", dates: the manifest's `map`. Colours, conditions,
  fallbacks, how many rows fit: Slint expressions in widget.slint. Anything
  more: a script. Widgets can't contain Rust or other compiled code.
- **API.** Prefer an API without a key, then one with a token (declare a
  secret). Never invent data; never scrape a site that forbids it; send
  nothing about the user except what the API needs. User choices (a city,
  a user name, a repository) are options: `{{option.name}}`, set in
  settings.json, not hard-coded.
- **Shape**: list (`url` or `list` template), one big number (`stat`),
  labelled values (`kv`), no data at all (`blank`).
- **Refresh**: as slow as is useful (`refreshSeconds`; 300-1800 for web
  APIs, mind their rate limits; 10-60 for local state).
- **Id**: short, lowercase, dashes: `hn-front-page`, `github-prs`.

## 2. Scaffold

```powershell
& $dwell widget new hn-front-page --template url --name "Hacker News" | Out-String   # data from a URL
& $dwell widget new disk-space --template kv --name "Disk space" | Out-String        # data from a script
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

## 3b. Script source (only when 3a can't do it)

Edit `data.ps1`; keep the template's first lines (`$ErrorActionPreference`,
UTF-8 output) and its last line (`[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))`).
Run it by hand from the widget folder until it prints the JSON you expect:

```powershell
Set-Location "<widget folder>"
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File data.ps1
```

Rules (details in [data.md](reference/data.md)):
- Standard output is ONLY the JSON. Messages: `[Console]::Error.WriteLine(...)`. Never `Write-Host`/`Write-Output`/bare expressions.
- Fail with `exit 1` and a one-line reason on standard error; the tile shows it.
- Arrays: `@(...)` everywhere and `-InputObject` (PowerShell unwraps one-item arrays). Always `-Depth 6`.
- Must work in Windows PowerShell 5.1: no `??`, `?.`, ternary `a ? b : c`, `-Parallel`, `ConvertFrom-Json -AsHashtable`.
- Never write into the widget folder (it revokes approval). Use `$env:DWELL_CACHE_DIR`.
- Secrets arrive as environment variables named in `widget.json` (`$env:GITHUB_TOKEN`). Never print them.
- Non-ASCII characters in the script (`·`, `é`): the file needs a UTF-8 BOM (`check` warns `script.encoding`).

Save realistic output as `sample.json`. A `map` works on a script's output
too, but a script can usually print the right shape directly.

## 4. Write the UI

Edit `widget.slint`. The **last exported component** is the widget; it
`inherits Rectangle` and fills its parent (use `root.width`/`root.height`).
Declare one `in property` per data key (the map's keys), with matching
types (a list of objects = `[MyStruct]`). Import Dwell's look:

```slint
import { T, Tone, Dwell, ListRow, Stat, Card, Meter, Eyebrow, Title, Body, Meta, BigValue, Chip, EmptyState } from "@dwell";
```

Must-follow rules (more in [slint-api.md](reference/slint-api.md)):
- Colours from `T` / `Tone.color(n)`; fonts `T.sans` / `T.mono`. No hard-coded colours except subtle `#ffffff08`-style overlays.
- Show whole rows only: `property <int> fits: max(0, floor(root.height / 32px));` then `visible: i < root.fits`. Keep the data to what a tile can show (`"limit": 20`): hidden rows still cost CPU on every redraw.
- Elide long text (`overflow: elide`) and give text an explicit `width`. Right-aligned text: fixed `width` + `horizontal-alignment: right`, never `x: parent.width - self.width` without a width (`check` reports it as `ui.self-sized-position`).
- Lengths need units (`12px`); turn a number into a length with `n * 1px`; text from numbers with `"\{n}"`.
- Elements inside `VerticalLayout`/`HorizontalLayout` can't set `x`/`y`.
- No `Window`, no `std-widgets.slint`, no `transform`/`rotation` to resize, no endless animations, no `animation-tick()`.
- Add `in property <string> subtitle;` and give it a short summary ("3 OPEN"); Dwell shows it in the header.
- Empty data needs an `EmptyState` that says what is going on.

## 5. Fill in widget.json

Set `name`, `description`, `variants` (smallest tile in 48 px grid steps:
`n` steps = `n*48-20` px; most widgets need 6-8 columns, 4-6 rows),
`refreshSeconds`, `timeoutSeconds`, `secrets` (names + where to get them),
`sample`. For a script also `network` (every host it contacts) and keep the
template's PowerShell `args` (they include `-ExecutionPolicy Bypass`).
Full schema: [manifest.md](reference/manifest.md).

## 6. Check until clean

```powershell
& $dwell widget check "<widget folder>" --json | Out-String
```

Loop until `"ok": true`. Each problem has `file`, `line`, `column`,
`message` and `fix`: do what `fix` says. `check` fetches the URL or runs
the script once (`--sample` checks with sample.json only, `--data file.json`
with another file, `--save file.json` keeps the raw response). Read the
warnings too; remove their cause unless it is deliberate. Also look at
`properties[].setByData`: a property the data never sets is usually a typo.

| code | usual cause → fix |
|---|---|
| `manifest.unknown-key` | typo in a key; `fix` names the right one |
| `manifest.id-folder` | id differs from the folder name → make them equal |
| `manifest.url` | not https, secret in the URL, undeclared secret → see `fix` |
| `manifest.map` | a rule that isn't valid (bad pointer, unknown format) → see `fix` |
| `url.status` | `HTTP 4xx/5xx from host: <the API's message>` → URL, query, headers, token |
| `url.not-json` | the URL is a web page, not the API endpoint |
| `data.map` | `map.items[3].title: /items/3/name matches nothing: ... is an object with keys ...` → fix the pointer, or add `"default"` |
| `ui.compile` | Slint error at file:line:col → see `fix` and slint-api.md |
| `data.type` | `path: expected X, got Y` → change the map/script or the property type |
| `data.warning` | key with no property, or a lone object for an array → rename / `@()` |
| `data.output` / `data.command` | script printed non-JSON / failed: run it by hand |
| `secret.missing` | the widget needs a token you don't have: check with `--sample`; never ask the user to paste a token to you |
| `script.execution-policy` | add `"-ExecutionPolicy", "Bypass"` before `-File` |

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
2. **What it does**: the URL it fetches (`fetches` from check) or the script
   it runs (`runs`), how often, which hosts it reaches, which secrets it
   needs and where to get them, which options it reads from settings.json.
3. Whether it needs approval: a script, an action or a URL that sends a
   secret shows an approval screen on the tile and does nothing until they
   press **ALLOW** (and asks again after any edit); a URL source without a
   secret needs none. Secrets are entered on the tile and kept in Windows
   Credential Manager.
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
