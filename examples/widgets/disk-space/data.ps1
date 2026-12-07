# Free space per fixed drive, from Win32_LogicalDisk. Prints one JSON object.
# Messages go to standard error; exit 1 on failure.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

function Size([double]$bytes) {
    if ($bytes -ge 1TB) { return '{0:N1} TB' -f ($bytes / 1TB) }
    return '{0:N0} GB' -f ($bytes / 1GB)
}

try {
    $disks = @(Get-CimInstance -ClassName Win32_LogicalDisk -Filter 'DriveType = 3' | Where-Object { $_.Size -gt 0 } | Sort-Object DeviceID)
} catch {
    [Console]::Error.WriteLine("Can't read the drives: $($_.Exception.Message)")
    exit 1
}

$drives = @($disks | ForEach-Object {
    $used = 1 - ($_.FreeSpace / $_.Size)
    $label = if ($_.VolumeName) { "$($_.VolumeName)" } else { 'Local disk' }
    [pscustomobject]@{
        letter = "$($_.DeviceID)"
        label  = $label
        free   = "$(Size $_.FreeSpace) free"
        total  = "of $(Size $_.Size)"
        used   = [double][math]::Round($used, 3)
        # 1 fine, 2 under 15 % free, 3 under 5 % free
        tone   = if ($used -ge 0.95) { 3 } elseif ($used -ge 0.85) { 2 } else { 1 }
    }
})

$freeTotal = ($disks | Measure-Object -Property FreeSpace -Sum).Sum
$data = [ordered]@{
    subtitle = "$($drives.Count) drive$(if ($drives.Count -ne 1) { 's' }) · $(Size $freeTotal) free"
    drives   = @($drives)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
