# The HIDE action: remembers a story id (DWELL_ACTION_ARG) in the widget's
# cache folder, outside the widget folder (editing that would revoke approval).
$ErrorActionPreference = 'Stop'
$id = "$env:DWELL_ACTION_ARG"
if ($id -notmatch '^\d{1,12}$') {
    [Console]::Error.WriteLine("Not a story id: '$id'")
    exit 1
}
New-Item -ItemType Directory -Force -Path $env:DWELL_CACHE_DIR | Out-Null
Add-Content -Path (Join-Path $env:DWELL_CACHE_DIR 'hidden.txt') -Value $id
