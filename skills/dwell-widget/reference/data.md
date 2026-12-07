# Data: JSON to properties, and PowerShell that produces it

## Mapping rules

The script prints one JSON object. Each top-level key sets the component's
`in property` (or `in-out`) with that name. `-` and `_` match each other
(`due_date` sets `due-date`); otherwise names must match exactly.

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

## PowerShell 5.1 skeleton

```powershell
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12   # only for web requests

try {
    $reply = Invoke-RestMethod -Uri 'https://api.example.org/v1/things?limit=20' -TimeoutSec 15 -UseBasicParsing
} catch {
    [Console]::Error.WriteLine("Can't reach api.example.org: $($_.Exception.Message)")
    exit 1
}

$items = @($reply.things | Select-Object -First 20 | ForEach-Object {
    [pscustomobject]@{
        text = "$($_.name)"                  # force strings with "$(...)"
        meta = '{0:N1} GB' -f ($_.size / 1GB)
        tone = if ($_.late) { 3 } else { 0 } # 0 neutral 1 good 2 warning 3 bad 4 info
        url  = "$($_.link)"
    }
})

$data = [ordered]@{
    subtitle = "$($items.Count) things"
    items    = @($items)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
```

## Pitfalls that break the output

- `Write-Host`, `Write-Output`, `echo`, or an expression whose value isn't
  captured (`$list.Add($x)` returns an index!) all end up on standard output.
  Pipe to `| Out-Null` or assign to `$null = ...`.
- `ConvertTo-Json` without `-Depth` truncates nested objects at depth 2.
- `ConvertTo-Json` of a pipeline with one item gives an object, not an
  array: always `-InputObject` and `@(...)`.
- `Invoke-RestMethod` errors: catch them, print one line to stderr, `exit 1`.
  Use `-UseBasicParsing` (no Internet Explorer engine) and `-TimeoutSec`.
- Dates: convert to text in the script (`(Get-Date $x).ToString('ddd HH:mm')`);
  the UI has no date functions.
- Big numbers (bytes) are fine as numbers, but format them for display in
  the script; the UI shouldn't do unit maths.
- PowerShell 7-only syntax (`??`, `?.`, `a ? b : c`, `ForEach-Object -Parallel`,
  `-AsHashtable`) fails in 5.1. `[Text.UTF8Encoding]::new($false)` is fine.
- Non-ASCII characters in the script (`·`, `é`): save as UTF-8 with BOM.
- Writing files in `$PSScriptRoot` changes the widget and revokes approval:
  use `$env:DWELL_CACHE_DIR`.
- Long work: keep under `timeoutSeconds`; fetch fewer items rather than
  raising it.

## Testing pieces

- Run the script alone from its folder: `powershell -NoProfile -ExecutionPolicy Bypass -File data.ps1`.
- `check --data out.json` maps a file you saved, without running anything.
- Secrets: you won't have the user's. Give the script a fixture mode
  (`param([string]$Fixture)` that reads saved API replies) so you can test the
  transformation with made-up data, then `check --data` its output.
