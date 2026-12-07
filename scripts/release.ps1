<#
.SYNOPSIS
  Builds, signs and lays out a Dwell release for GitHub. See docs/updates.md.

.DESCRIPTION
  One-time setup:   .\scripts\release.ps1 -Keygen
    Writes the update signing key to -KeyFile (outside the repository) and
    prints the public key to paste into TRUSTED_KEYS in src/update/sign.rs.
    Commit that change; builds made before it trust no key.

  Each release:     .\scripts\release.ps1
    Builds the release exe (cargo build --release), signs it with the key,
    checks the signature with the freshly built exe, and writes to -OutDir:
      dwell-<version>-windows-x64.exe
      dwell-<version>-windows-x64.exe.sig
      SHA256SUMS.txt
      RELEASE_NOTES.md   (template: edit, then paste into the release)
    Then create the release (tag v<version>) and upload the first three
    files; or, if the GitHub Actions workflow made a draft, replace its
    unsigned exe with this one and add the .sig.

  -Exe <path> signs an exe built elsewhere (the workflow's artifact) instead
  of building one; it must be the same version as Cargo.toml.

.NOTES
  The private key never needs to leave -KeyFile. Anyone holding it can make
  every installed Dwell run their code: keep it off shared drives and out of
  the repository, and back it up (losing it means shipping a new key in a
  release signed by the old one).
#>
[CmdletBinding()]
param(
    [switch]$Keygen,
    [string]$KeyFile = (Join-Path $env:USERPROFILE ".dwell-release\update-signing.key"),
    [string]$OutDir,
    [string]$Exe
)
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot

# Same place the README tells developers to build (Controlled Folder Access
# blocks target/ inside the project).
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA "dwell-rs\target" }
$built = Join-Path $env:CARGO_TARGET_DIR "release\dwell.exe"

function Invoke-Dwell([string]$Program, [string[]]$Arguments) {
    # A GUI-subsystem exe: pipe its output so PowerShell waits for it.
    $text = & $Program @Arguments | Out-String
    if ($LASTEXITCODE -ne 0) { throw "dwell $($Arguments -join ' ') failed:`n$text" }
    return $text
}

if ($Keygen) {
    $resolved = [System.IO.Path]::GetFullPath($KeyFile)
    if ($resolved.StartsWith([System.IO.Path]::GetFullPath($repo), [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to put the private key inside the repository ($resolved). Pick a path outside it."
    }
    if (-not (Test-Path $built)) {
        Push-Location $repo
        try { cargo build --release; if ($LASTEXITCODE -ne 0) { throw "cargo build failed" } } finally { Pop-Location }
    }
    $json = Invoke-Dwell $built @("update", "keygen", "--out", $resolved, "--json") | ConvertFrom-Json
    # Only this account may read the key.
    icacls $resolved /inheritance:r /grant:r "$($env:USERNAME):(R,W)" | Out-Null
    Write-Host "Private key written to $resolved (readable by $($env:USERNAME) only). Back it up somewhere safe."
    Write-Host ""
    Write-Host "Public key - paste into TRUSTED_KEYS in src/update/sign.rs and commit:"
    Write-Host "    `"$($json.publicKey)`","
    return
}

if (-not (Test-Path $KeyFile)) { throw "No signing key at $KeyFile. Run .\scripts\release.ps1 -Keygen once first (or pass -KeyFile)." }
$cargo = Get-Content (Join-Path $repo "Cargo.toml") -Raw
if ($cargo -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw "No version in Cargo.toml" }
$version = $Matches[1]
if (-not $OutDir) { $OutDir = Join-Path $env:LOCALAPPDATA "dwell-rs\release\v$version" }
New-Item -ItemType Directory -Force $OutDir | Out-Null

if (-not $Exe) {
    Push-Location $repo
    try { cargo build --release; if ($LASTEXITCODE -ne 0) { throw "cargo build failed" } } finally { Pop-Location }
    $Exe = $built
}
$reported = (Invoke-Dwell $Exe @("version", "--json") | ConvertFrom-Json).version
if ($reported -ne $version) { throw "$Exe says it is $reported, but Cargo.toml says $version." }

$name = "dwell-$version-windows-x64.exe"
$target = Join-Path $OutDir $name
Copy-Item $Exe $target -Force
$signed = Invoke-Dwell $Exe @("update", "sign", "--key", $KeyFile, "--version", $version, $target, "--json") | ConvertFrom-Json
# The exe being released must accept its own signature, or nobody's copy will.
$check = Invoke-Dwell $target @("update", "verify", $target, "$target.sig", "--json") | ConvertFrom-Json
if (-not $check.ok) { throw "The new exe doesn't accept the signature: $($check.error). Is the public key in src/update/sign.rs the one for $KeyFile?" }

$sha = (Get-FileHash $target -Algorithm SHA256).Hash.ToLowerInvariant()
$shaSig = (Get-FileHash "$target.sig" -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -Path (Join-Path $OutDir "SHA256SUMS.txt") -Encoding ascii -Value @("$sha  $name", "$shaSig  $name.sig")
$notes = Join-Path $OutDir "RELEASE_NOTES.md"
if (-not (Test-Path $notes)) {
    Set-Content -Path $notes -Encoding utf8 -Value @"
## What's new
-

Dwell shows the first ~280 characters of these notes, as plain text, in its
update notification and on the dashboard: put the main change first.

Install: download $name, rename it to dwell.exe if you like, and run it.
Existing installs update themselves from the tray (Update to v$version…).
"@
}
Write-Host "Release files for v$version in $OutDir"
Write-Host "  $name  sha256 $sha"
Write-Host "  $name.sig  (signed with key $($signed.publicKey))"
Write-Host "Next: create the GitHub release v$version, upload $name, $name.sig and SHA256SUMS.txt, paste RELEASE_NOTES.md, publish."
