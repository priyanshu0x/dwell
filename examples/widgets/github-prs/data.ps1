# Open pull requests you wrote and those waiting for your review, from the
# GitHub search API. The token arrives in $env:GITHUB_TOKEN (Dwell keeps it in
# Credential Manager); it is sent only to api.github.com and never printed.
#
# For testing without a token: -Fixture <folder> reads authored.json and
# review.json (saved search API replies) instead of calling GitHub.
param([string]$Fixture)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

function Search([string]$query, [string]$fixtureName) {
    if ($Fixture) {
        return [IO.File]::ReadAllText((Join-Path $Fixture $fixtureName), [Text.Encoding]::UTF8) | ConvertFrom-Json
    }
    if (-not $env:GITHUB_TOKEN) {
        [Console]::Error.WriteLine('GITHUB_TOKEN is not set')
        exit 1
    }
    $headers = @{
        Authorization          = "Bearer $env:GITHUB_TOKEN"
        Accept                 = 'application/vnd.github+json'
        'X-GitHub-Api-Version' = '2022-11-28'
        'User-Agent'           = 'dwell-widget'
    }
    $uri = 'https://api.github.com/search/issues?per_page=30&sort=updated&q=' + [Uri]::EscapeDataString($query)
    try {
        return Invoke-RestMethod -Uri $uri -Headers $headers -TimeoutSec 20 -UseBasicParsing
    } catch {
        $status = $_.Exception.Response.StatusCode.value__
        if ($status -eq 401) { [Console]::Error.WriteLine('GitHub refused the token (401): it is wrong or expired. Save a new one on the tile.') }
        elseif ($status -eq 403) { [Console]::Error.WriteLine('GitHub said 403: rate limited, or the token lacks access.') }
        else { [Console]::Error.WriteLine("Can't reach GitHub: $($_.Exception.Message)") }
        exit 1
    }
}

$now = [DateTime]::UtcNow
function Age([string]$iso) {
    $hours = ($now - [DateTime]::Parse($iso).ToUniversalTime()).TotalHours
    if ($hours -lt 1) { return 'now' }
    if ($hours -lt 48) { return "$([math]::Floor($hours))h" }
    return "$([math]::Floor($hours / 24))d"
}

function Row($item, [int]$tone) {
    $repo = ($item.repository_url -split '/')[-2..-1] -join '/'
    [pscustomobject]@{
        lead = "#$($item.number)"
        text = "$($item.title)"
        meta = "$repo · $(Age $item.updated_at)"
        tone = if ($item.draft) { 0 } else { $tone }
        url  = "$($item.html_url)"
    }
}

$review = @((Search 'is:open is:pr archived:false review-requested:@me' 'review.json').items | ForEach-Object { Row $_ 2 })
$mine = @((Search 'is:open is:pr archived:false author:@me' 'authored.json').items | ForEach-Object { Row $_ 1 })

$data = [ordered]@{
    subtitle = "$($mine.Count) open · $($review.Count) to review"
    review   = @($review)
    mine     = @($mine)
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
