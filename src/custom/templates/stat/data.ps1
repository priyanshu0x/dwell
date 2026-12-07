# Prints this widget's data: one JSON object on standard output, nothing else.
# Messages go to standard error; exit 1 on failure.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

# Replace with a real measurement.
$value = Get-Random -Minimum 10 -Maximum 99

$data = [ordered]@{
    subtitle = 'demo'
    label    = 'RANDOM'
    value    = "$value"
    unit     = '%'
    caption  = 'Replace data.ps1 with your own measurement'
    progress = $value / 100
    tone     = if ($value -gt 80) { 2 } else { 1 }
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
