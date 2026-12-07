# Port of dwell-kt/samples/sample-declarative-widget/fetch.py: prints
# data.json, or an empty list when it is missing.
# Note: data.json lives in the widget folder, so editing it counts as a
# change to the widget and Dwell asks for approval again. Real data belongs
# in $env:DWELL_CACHE_DIR or comes from elsewhere.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

$path = Join-Path $PSScriptRoot 'data.json'
if (Test-Path $path) {
    $text = [IO.File]::ReadAllText($path, [Text.Encoding]::UTF8)
} else {
    $text = '{"metrics": []}'
}
$data = $text | ConvertFrom-Json
$data | Add-Member -NotePropertyName subtitle -NotePropertyValue ('{0} metrics' -f @($data.metrics).Count) -Force
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
