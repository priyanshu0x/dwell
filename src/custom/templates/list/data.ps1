# Prints this widget's data: one JSON object on standard output, nothing else.
# Messages go to standard error ([Console]::Error.WriteLine); exit 1 on failure
# and the tile shows the last line of standard error.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

# Replace this with the real data (Invoke-RestMethod, Get-CimInstance, ...).
$items = @(
    [pscustomobject]@{ lead = '09:30'; text = 'Replace data.ps1 with your own data'; meta = 'demo'; tone = 1; url = '' }
    [pscustomobject]@{ lead = '11:00'; text = 'Each item is one row'; meta = ''; tone = 0; url = '' }
    [pscustomobject]@{ lead = '14:15'; text = 'Rows with a url open it when clicked'; meta = 'link'; tone = 4; url = 'https://slint.dev' }
)

$data = [ordered]@{
    subtitle = "$(@($items).Count) items"
    items    = @($items)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
