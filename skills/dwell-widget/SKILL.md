---
name: dwell-widget
description: Create, fix or review a custom widget for Dwell, the Windows idle dashboard - a folder with widget.json, a Slint UI file and usually a PowerShell script that prints JSON - and validate it with the `dwell widget` command line. Use when the user asks for a Dwell widget or dashboard tile ("make a Dwell widget that shows ...", "add X to my Dwell dashboard"), or asks to fix or check one.
---

# Writing a Dwell widget

A Dwell custom widget is a folder in the user's widgets folder:

```
<widgets folder>\<id>\
  widget.json    manifest: id, name, minimum tile size, data source, secrets
  widget.slint   the UI: a Slint component that fills the tile body
  data.ps1       prints the data as ONE JSON object (if the widget has data)
  sample.json    a copy of realistic output (used by checks and previews)
```

Dwell runs `data.ps1` while the dashboard is open, maps each top-level JSON
key onto the component's `in property` of the same name, and draws the tile's
panel and header itself. Nothing runs until the user presses ALLOW on the
tile; any later edit asks again. You never approve a widget yourself.

You work only through the `dwell widget` CLI and your editor. Reference:
[manifest](reference/manifest.md) · [Slint API and pitfalls](reference/slint-api.md) ·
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

- **Data**: where it comes from. Prefer, in order: local Windows data
  (PowerShell cmdlets, `Get-CimInstance`), a public API without a key, an
  API with a token (declare a secret). Never invent data; never scrape a
  site that forbids it; send nothing about the user except what the API
  needs.
- **Shape**: list (`list` template), one big number (`stat`), labelled
  values (`kv`), no data at all (`blank`).
- **Refresh**: as slow as is useful (`refreshSeconds`; 300-900 for web APIs,
  10-60 for local state). It only runs while the dashboard is open.
- **Id**: short, lowercase, dashes: `disk-space`, `github-prs`.

## 2. Scaffold

```powershell
& $dwell widget new disk-space --template kv --name "Disk space" | Out-String
```

It prints the folder. Everything you write goes there. The template already
checks clean; change it step by step and check often.

## 3. Write the data script first, and run it alone

Edit `data.ps1`; keep the template's first lines (`$ErrorActionPreference`,
UTF-8 output) and its last line (`[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))`).
Then run it by hand from the widget folder until it prints the JSON you expect:

```powershell
Set-Location "<widget folder>"
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File data.ps1
```

Rules (details in [data.md](reference/data.md)):
- Standard output is ONLY the JSON object. Messages: `[Console]::Error.WriteLine(...)`. Never `Write-Host`/`Write-Output`/bare expressions.
- Fail with `exit 1` and a one-line reason on standard error; the tile shows it.
- Arrays: `@(...)` everywhere and `-InputObject` (PowerShell unwraps one-item arrays). Always `-Depth 6`.
- Numbers as numbers (`[int]`, `[double]`), text as strings; format units in the script ("41.2 GB").
- Must work in Windows PowerShell 5.1: no `??`, `?.`, ternary `a ? b : c`, `-Parallel`, `ConvertFrom-Json -AsHashtable`.
- Never write into the widget folder (it revokes approval). Use `$env:DWELL_CACHE_DIR`.
- Secrets arrive as environment variables named in `widget.json` (`$env:GITHUB_TOKEN`). Never print them.
- Non-ASCII characters in the script (`·`, `é`): the file needs a UTF-8 BOM. The templates have one; if you rewrite the whole file, your editor may drop it (`check` then warns `script.encoding`): keep the script ASCII or write the BOM back.

When the output is right, save it as `sample.json` (realistic values, no
personal data you wouldn't show in a screenshot).

## 4. Write the UI

Edit `widget.slint`. The **last exported component** is the widget; it
`inherits Rectangle` and fills its parent (use `root.width`/`root.height`).
Declare one `in property` per top-level JSON key, with matching types (a
JSON array of objects = `[MyStruct]`). Import Dwell's look:

```slint
import { T, Tone, Dwell, ListRow, Stat, Card, Meter, Eyebrow, Title, Body, Meta, BigValue, Chip, EmptyState } from "@dwell";
```

Must-follow rules (more in [slint-api.md](reference/slint-api.md)):
- Colours from `T` / `Tone.color(n)`; fonts `T.sans` / `T.mono`. No hard-coded colours except subtle `#ffffff08`-style overlays.
- Show whole rows only: `property <int> fits: max(0, floor(root.height / 32px));` then `visible: i < root.fits`.
- Elide long text (`overflow: elide`) and give text an explicit `width`. Right-aligned text: fixed `width` + `horizontal-alignment: right`, never `x: parent.width - self.width` without a width (it kept a CPU core busy on the dashboard).
- Lengths need units (`12px`); turn a number into a length with `n * 1px`; text from numbers with `"\{n}"`.
- Elements inside `VerticalLayout`/`HorizontalLayout` can't set `x`/`y`.
- No `Window`, no `std-widgets.slint`, no `transform`/`rotation` to resize, no endless animations, no `animation-tick()`.
- Add `in property <string> subtitle;` and put a short summary in the JSON ("3 OPEN"); Dwell shows it in the header.
- Empty data needs an `EmptyState` that says what is going on.

## 5. Fill in widget.json

Set `name`, `description`, `variants` (smallest tile in 48 px grid steps:
`n` steps = `n*48-20` px; most widgets need 6-8 columns, 4-6 rows),
`refreshSeconds`, `timeoutSeconds`, `network` (every host the script
contacts), `secrets` (names + where to get them), `sample`. Full schema:
[manifest.md](reference/manifest.md). Keep the template's PowerShell
`args` (they include `-ExecutionPolicy Bypass`, without which Windows
refuses to run the script).

## 6. Check until clean

```powershell
& $dwell widget check "<widget folder>" --json | Out-String
```

Loop until `"ok": true`. Each problem has `file`, `line`, `column`,
`message` and `fix`: do what `fix` says. `check` runs the script once
(use `--sample` to check the UI with sample.json only, `--data file.json`
for another file). Read the warnings too; remove their cause unless it is
deliberate. Also look at `properties[].setByData`: a property the data
never sets is usually a typo in a key.

Common problems:

| code | usual cause → fix |
|---|---|
| `manifest.unknown-key` | typo in a key; `fix` names the right one |
| `manifest.id-folder` | id differs from the folder name → make them equal |
| `ui.compile` | Slint error at file:line:col → see `fix` and slint-api.md |
| `data.output` | non-JSON on stdout (`Write-Host`, a progress line, a BOM-less UTF-16 file) → only `[Console]::Out.Write(json)` |
| `data.type` | `path: expected X, got Y` → change the script's value or the property type |
| `data.warning` | key with no property, or a lone object for an array → rename / `@()` |
| `data.command` | script failed: the message has its last stderr line; run it by hand |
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
2. **What it runs** (the `runs` command line from check), how often, which
   hosts it contacts, which secrets it needs and where to get them.
3. That Dwell shows an approval screen on the tile and runs nothing until
   they press **ALLOW** (and asks again after any edit); then the tile asks
   for secrets, which are stored in Windows Credential Manager.
4. How to place it, e.g. in settings.json `"layouts"`:
   `{ "widget": "custom:<id>", "col": 13, "row": 0, "cols": 8, "rows": 6 }`
   (or add it to an existing layout; tiles must not overlap).
5. The screenshot path.

Never: approve the widget yourself (don't edit `customWidgets.approved`),
store or handle the user's tokens, put secret values in any file, or run a
widget you didn't write without `--no-run` and reading its script first.
