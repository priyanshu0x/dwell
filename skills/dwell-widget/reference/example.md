# A complete widget, annotated

The Hacker News front page (in Dwell's repository at
`examples/widgets/hn-front-page/`): a public API without a key, a list, a
click that opens a link, and an action.

## widget.json

```json
{
  "apiVersion": 1,
  "id": "hn-front-page",                       // = folder name
  "name": "Hacker News",                       // tile header
  "description": "The Hacker News front page from the public Algolia HN API (no key).",
  "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],   // 364 x 268 px at least
  "source": {
    "command": "powershell",
    "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "data.ps1"],
    "timeoutSeconds": 20,
    "refreshSeconds": 900                      // 15 min: front pages change slowly
  },
  "network": ["hn.algolia.com"],               // every host data.ps1 contacts
  "actions": {
    "hide": { "command": "powershell",
              "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "hide.ps1"],
              "timeoutSeconds": 10 }           // refreshes the data afterwards (default)
  },
  "sample": "sample.json"
}
```
(The comments are for this page only; JSON has none.)

## data.ps1

```powershell
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)          # UTF-8 to Dwell
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

# State lives in the cache folder, never in the widget folder.
$hiddenFile = Join-Path $env:DWELL_CACHE_DIR 'hidden.txt'
$hidden = @()
if ($env:DWELL_CACHE_DIR -and (Test-Path $hiddenFile)) { $hidden = @(Get-Content $hiddenFile) }

try {
    $reply = Invoke-RestMethod -Uri 'https://hn.algolia.com/api/v1/search?tags=front_page&hitsPerPage=30' -TimeoutSec 15 -UseBasicParsing
} catch {
    [Console]::Error.WriteLine("Can't reach hn.algolia.com: $($_.Exception.Message)")   # shown on the tile
    exit 1
}

$stories = @($reply.hits | Where-Object { $hidden -notcontains $_.objectID } | ForEach-Object {
    [pscustomobject]@{
        id       = "$($_.objectID)"        # string, for the action's argument
        title    = "$($_.title)"
        points   = [int]$_.points          # numbers stay numbers
        comments = [int]$_.num_comments
        age      = '...'                   # formatted in the script, not in Slint
        url      = if ($_.url) { $_.url } else { "https://news.ycombinator.com/item?id=$($_.objectID)" }
        hot      = ([int]$_.points -ge 300)
    }
})

$data = [ordered]@{
    subtitle = "front page · $($stories.Count) stories"   # non-ASCII: file saved as UTF-8 with BOM
    stories  = @($stories)                                # @() keeps one story an array
}
[Console]::Out.Write((ConvertTo-Json -InputObject $data -Depth 6 -Compress))
```

## hide.ps1 (the action)

```powershell
$ErrorActionPreference = 'Stop'
$id = "$env:DWELL_ACTION_ARG"                 # text from the UI: validate it
if ($id -notmatch '^\d{1,12}$') { [Console]::Error.WriteLine("Not a story id: '$id'"); exit 1 }
New-Item -ItemType Directory -Force -Path $env:DWELL_CACHE_DIR | Out-Null   # Out-Null: nothing on stdout
Add-Content -Path (Join-Path $env:DWELL_CACHE_DIR 'hidden.txt') -Value $id
```

## widget.slint

```slint
import { T, Tone, Dwell, Meta, EmptyState } from "@dwell";

export struct Story {                 // fields = the JSON object's keys
    id: string, title: string, points: int, comments: int, age: string, url: string, hot: bool,
}

component StoryRow inherits Rectangle {
    in property <Story> story;
    height: 40px;
    property <bool> hover: touch.has-hover || hide-touch.has-hover;
    background: root.hover ? #ffffff06 : transparent;
    border-radius: 8px;
    Text {                                        // points, right-aligned in a fixed column
        x: 0px; width: 44px;
        text: root.story.points;
        font-family: T.mono; font-size: 12px;
        color: root.story.hot ? T.amber : T.muted;
        horizontal-alignment: right; vertical-alignment: center;
    }
    Text {                                        // title: explicit width + elide
        x: 58px; width: parent.width - self.x - meta.width - 18px;
        text: root.story.title;
        font-family: T.sans; font-size: 15px;
        color: root.hover ? T.text-strong : T.text;
        overflow: elide; vertical-alignment: center;
    }
    touch := TouchArea {
        mouse-cursor: pointer;
        clicked => { Dwell.open-url(root.story.url); }        // http(s) only
    }
    meta := Rectangle {                           // declared after `touch`, so it is on top
        x: parent.width - self.width; width: 96px;
        if !root.hover: Meta { width: parent.width; horizontal-alignment: right; text: root.story.comments + " · " + root.story.age; }
        if root.hover: Text { width: parent.width; horizontal-alignment: right; vertical-alignment: center;
            text: "HIDE"; font-family: T.mono; font-size: 10.5px; font-weight: 700; color: T.rose; }
        hide-touch := TouchArea {
            x: parent.width - 48px; width: 48px;
            mouse-cursor: pointer;
            clicked => { Dwell.run("hide", root.story.id); }  // the manifest's "hide" action
        }
    }
}

export component HackerNews inherits Rectangle {     // last exported = the widget
    in property <string> subtitle;
    in property <[Story]> stories;
    property <length> row-height: 40px;
    property <int> fits: max(0, floor(root.height / root.row-height));   // whole rows only

    if root.stories.length == 0: EmptyState { title: "Nothing here"; body: "Every story on the front page is hidden."; }
    for story[i] in root.stories: StoryRow {
        y: i * root.row-height;
        width: root.width;
        visible: i < root.fits;
        story: story;
    }
}
```

## Checking it

```powershell
& $dwell widget check "<folder>" --json | Out-String      # runs data.ps1 once
& $dwell widget preview "<folder>" --shot "$env:TEMP\hn.png" | Out-String
```
