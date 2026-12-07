# Prints this widget's data: one JSON object on standard output, nothing else.
# Messages go to standard error; exit 1 on failure.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

$os = Get-CimInstance Win32_OperatingSystem
$uptime = (Get-Date) - $os.LastBootUpTime
$cells = @(
    [pscustomobject]@{ label = 'UPTIME'; value = '{0}d {1}h' -f $uptime.Days, $uptime.Hours; tone = 0 }
    [pscustomobject]@{ label = 'FREE RAM'; value = '{0:N1} GB' -f ($os.FreePhysicalMemory / 1MB); tone = 1 }
    [pscustomobject]@{ label = 'PROCESSES'; value = "$(@(Get-Process).Count)"; tone = 0 }
    [pscustomobject]@{ label = 'USERS'; value = "$($os.NumberOfUsers)"; tone = 4 }
)

$data = [ordered]@{
    subtitle = $env:COMPUTERNAME
    cells    = @($cells)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
