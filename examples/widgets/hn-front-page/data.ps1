# The Hacker News front page from Algolia's public HN API: no key, nothing
# about the user is sent. Stories hidden with the HIDE action are left out.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$hiddenFile = Join-Path $env:DWELL_CACHE_DIR 'hidden.txt'
$hidden = @()
if ($env:DWELL_CACHE_DIR -and (Test-Path $hiddenFile)) { $hidden = @(Get-Content $hiddenFile) }

try {
    $reply = Invoke-RestMethod -Uri 'https://hn.algolia.com/api/v1/search?tags=front_page&hitsPerPage=30' -TimeoutSec 15 -UseBasicParsing
} catch {
    [Console]::Error.WriteLine("Can't reach hn.algolia.com: $($_.Exception.Message)")
    exit 1
}

$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
function Age([long]$at) {
    $minutes = [math]::Max(0, [math]::Floor(($now - $at) / 60))
    if ($minutes -lt 60) { return "${minutes}m" }
    if ($minutes -lt 1440) { return "$([math]::Floor($minutes / 60))h" }
    return "$([math]::Floor($minutes / 1440))d"
}

$stories = @($reply.hits | Where-Object { $hidden -notcontains $_.objectID } | Sort-Object -Property points -Descending | ForEach-Object {
    $link = if ($_.url) { $_.url } else { "https://news.ycombinator.com/item?id=$($_.objectID)" }
    [pscustomobject]@{
        id       = "$($_.objectID)"
        title    = "$($_.title)"
        points   = [int]$_.points
        comments = [int]$_.num_comments
        age      = Age $_.created_at_i
        url      = $link
        hot      = ([int]$_.points -ge 300)
    }
})

$data = [ordered]@{
    subtitle = "front page · $($stories.Count) stories"
    stories  = @($stories)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
