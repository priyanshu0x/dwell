# Data: JSON to properties, and PowerShell when a script is needed

## Mapping rules

The data (the source's JSON, or what the manifest's `map` built from it;
see [manifest.md](manifest.md#the-map)) is one JSON object. Each top-level
key sets the component's `in property` (or `in-out`) with that name. `-`
and `_` match each other (`due_date` sets `due-date`); otherwise names must
match exactly.

| Property type | JSON value |
|---|---|
| `string` | string (numbers and booleans are converted to text) |
| `int`, `float`, `length` (px), `duration` (ms), `angle`, `percent` | number. A string like `"12"` is an error. |
| `bool` | `true` / `false` |
| `color` / `brush` | `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"` |
| `image` | path to a PNG/JPEG/SVG, relative to the widget folder or absolute (e.g. under `$env:DWELL_CACHE_DIR`) |
| `[T]` | array of T. A lone object becomes a one-item array, with a warning. |
| struct | object; missing fields get defaults; extra fields are ignored with a warning |
| enum | the value's name as a string |

- `null` = empty (`""`, `0`, `false`, `[]`, default struct).
- Keys with no property: ignored (warning). Properties with no key: keep their value.
- Any type error fails the refresh; the tile keeps its last good data and says so.
- `subtitle` (string property) is shown in the tile header. `variant` (string property) receives the tile's variant id.
- Lists longer than about 40 items get a `data.many-items` warning: hidden rows still cost CPU. Send what a tile shows.

## When to write a script

Only when the URL source and the map can't do it: local Windows data
(drives, processes, services, files, the registry), several requests
combined into one view, filtering or sorting items, state between runs
(`$env:DWELL_CACHE_DIR`), or an API that isn't JSON over https. A script
needs the user's approval and runs with their permissions.

## PowerShell 5.1 skeleton

```powershell
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

try {
    $disks = @(Get-CimInstance -ClassName Win32_LogicalDisk -Filter 'DriveType = 3')
} catch {
    [Console]::Error.WriteLine("Can't read the drives: $($_.Exception.Message)")
    exit 1
}

$items = @($disks | ForEach-Object {
    [pscustomobject]@{
        text = "$($_.DeviceID)"              # force strings with "$(...)"
        meta = '{0:N0} GB free' -f ($_.FreeSpace / 1GB)
        tone = if ($_.FreeSpace / $_.Size -lt 0.1) { 3 } else { 0 }   # 0 neutral 1 good 2 warning 3 bad 4 info
    }
})

$data = [ordered]@{
    subtitle = "$($items.Count) drives"
    items    = @($items)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
```

For web requests in a script add
`[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12`
and use `Invoke-RestMethod -Uri ... -TimeoutSec 15 -UseBasicParsing` in a
`try`/`catch` that prints one line to stderr and exits 1. List every host
in `network`.

## Pitfalls that break the output

- `Write-Host`, `Write-Output`, `echo`, or an expression whose value isn't
  captured (`$list.Add($x)` returns an index!) all end up on standard output.
  Pipe to `| Out-Null` or assign to `$null = ...`.
- `ConvertTo-Json` without `-Depth` truncates nested objects at depth 2.
- `ConvertTo-Json` of a pipeline with one item gives an object, not an
  array: always `-InputObject` and `@(...)`.
- Dates: convert to text in the script (`(Get-Date $x).ToString('ddd HH:mm')`);
  the UI has no date functions.
- PowerShell 7-only syntax (`??`, `?.`, `a ? b : c`, `ForEach-Object -Parallel`,
  `-AsHashtable`) fails in 5.1. `[Text.UTF8Encoding]::new($false)` is fine.
- Non-ASCII characters in the script (`·`, `é`): save as UTF-8 with BOM.
- Writing files in `$PSScriptRoot` changes the widget and revokes approval:
  use `$env:DWELL_CACHE_DIR`.
- Long work: keep under `timeoutSeconds`; fetch fewer items rather than
  raising it.

## Testing pieces

- URL source: `check --save response.json` keeps the raw response; `check --data response.json` re-runs the map on it without fetching.
- Run a script alone from its folder: `powershell -NoProfile -ExecutionPolicy Bypass -File data.ps1`.
- `check --data out.json` maps a file you saved, without running anything.
- Secrets: you won't have the user's. Check with `--sample` (made-up data in the API's shape); never ask the user to paste a token to you.
