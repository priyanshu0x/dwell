# Data: values to properties, and commands (the escape hatch)

## Mapping rules

The data (a URL's JSON, a script's result map, a command's output, or what
the manifest's `map` built from it; see [manifest.md](manifest.md#the-map))
is one object. Each top-level key sets the component's `in property` (or
`in-out`) with that name. `-` and `_` match each other (`due_date` sets
`due-date`); otherwise names must match exactly.

| Property type | JSON / script value |
|---|---|
| `string` | string (numbers and booleans are converted to text) |
| `int`, `float`, `length` (px), `duration` (ms), `angle`, `percent` | number. A string like `"12"` is an error (`parse_int` it in a script). |
| `bool` | `true` / `false` |
| `color` / `brush` | `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"` |
| `image` | path to a PNG/JPEG/SVG, relative to the widget folder or absolute |
| `[T]` | array of T. A lone object becomes a one-item array, with a warning. |
| struct | object / map; missing fields get defaults; extra fields are ignored with a warning |
| enum | the value's name as a string |

- `null` / `()` = empty (`""`, `0`, `false`, `[]`, default struct).
- Keys with no property: ignored (warning). Properties with no key: keep their value.
- Any type error fails the refresh; the tile keeps its last good data and says so.
- `subtitle` (string property) is shown in the tile header. `variant` (string property) receives the tile's variant id.
- Lists longer than about 40 items get a `data.many-items` warning: hidden rows still cost CPU. Send what a tile shows.

## Testing pieces

- URL source: `check --save response.json` keeps the raw response; `check --data response.json` re-runs the map on it without fetching.
- Script: `check` runs it once and shows its requests and `log(...)` lines; `check --no-run` only compiles it; `check --data result.json` checks the UI against a result you wrote by hand.
- Secrets: you won't have the user's. Check with `--sample` (made-up data in the source's shape); never ask the user to paste a token to you.

## Commands: the escape hatch

Only when the user explicitly needs something the script host API can't do
(a local program's output, the registry, files on disk). A command:

- runs with the user's full permissions, so the tile asks for **approval**;
- works only on the systems it is written for; on others the tile says
  "<name> doesn't support <system>"; `check` warns `command.portability`;
- needs the program to exist on the PC (`powershell` on Windows; anything
  else only if the user has it).

Give one per system it supports:

```json
"source": {
  "windows": { "command": "powershell", "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "data.ps1"] },
  "timeoutSeconds": 20,
  "refreshSeconds": 600
}
```

(`linux` and `macos` objects work the same way; a single `"command"` +
`"args"` means "every system", except `"powershell"`, which is Windows-only.)
An action can be a command in the same form; it gets its name and argument
in `DWELL_ACTION` and `DWELL_ACTION_ARG`.

What a command gets:

- Working directory: the widget folder. No console window. No shell.
- Environment: only Windows' basics (`PATH`, `SystemRoot`, `TEMP`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `USERNAME`, `COMPUTERNAME`, ...), plus
  `DWELL_API_VERSION` = `1`, `DWELL_WIDGET_ID`, `DWELL_WIDGET_DIR`,
  `DWELL_CACHE_DIR` (a folder it may write; never write into the widget folder),
  `DWELL_WIDGET_OPTIONS` (JSON of `widgets["custom:<id>"]`), each declared secret by name.
- `args`: each string is one argument; no shell, no pipes, no expansion. `.bat`/`.cmd`/`cmd.exe` are refused.
- Limits: `timeoutSeconds` (1-120, default 20); 1 MB of standard output; 1 GB memory for the process tree; children die with it. `refreshSeconds` at least 10.
- Success = exit code 0 and one UTF-8 JSON value on standard output.

### PowerShell 5.1 skeleton

```powershell
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

try {
    $value = Get-ItemPropertyValue -Path 'HKCU:\Software\Example' -Name 'Counter'
} catch {
    [Console]::Error.WriteLine("Can't read the counter: $($_.Exception.Message)")
    exit 1
}

$data = [ordered]@{ subtitle = 'from the registry'; value = "$value" }
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
```

Pitfalls that break the output:

- `Write-Host`, `Write-Output`, `echo`, or an expression whose value isn't
  captured (`$list.Add($x)` returns an index!) all end up on standard output.
  Pipe to `| Out-Null` or assign to `$null = ...`.
- `ConvertTo-Json` without `-Depth` truncates nested objects at depth 2.
- `ConvertTo-Json` of a pipeline with one item gives an object, not an
  array: always `-InputObject` and `@(...)`.
- PowerShell 7-only syntax (`??`, `?.`, `a ? b : c`, `ForEach-Object -Parallel`,
  `-AsHashtable`) fails in 5.1.
- Non-ASCII characters in the script (`·`, `é`): save as UTF-8 with BOM (`check` warns `script.encoding`).
- Writing files in `$PSScriptRoot` changes the widget and revokes approval:
  use `$env:DWELL_CACHE_DIR`.
- `check` warns `script.execution-policy` without `-ExecutionPolicy Bypass`.
