# Complete widgets, annotated

## Logic and state: Hacker News with HIDE (script + action + store)

In Dwell's repository at `examples/widgets/hn-front-page/`. A script
fetches the front page and leaves out the stories the user hid; HIDE runs
an action that remembers the id in the widget's store. No secret, so no
approval; it can reach only hn.algolia.com.

### widget.json

```json
{
  "apiVersion": 1,
  "id": "hn-front-page",
  "name": "Hacker News",
  "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],
  "source": { "script": "data.rhai", "refreshSeconds": 900, "timeoutSeconds": 15 },
  "network": ["hn.algolia.com"],
  "actions": { "hide": { "function": "hide" } },
  "sample": "sample.json"
}
```

### data.rhai

```rhai
// Functions first: the last value of the file is the data.
fn hide(id) {                                    // Dwell.run("hide", story.id) calls this
    if id == "" || id.len() > 12 { throw `not a story id: ${id}`; }   // validate what the UI sent
    let hidden = store_get("hidden", []);
    if !hidden.contains(id) {
        hidden.push(id);
        if hidden.len() > 500 { hidden = hidden.extract(hidden.len() - 500); }   // keep it small
        store_set("hidden", hidden);
    }
}

let reply = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "front_page", hitsPerPage: 30 } });
let hidden = store_get("hidden", []);

let stories = [];
for hit in reply.hits {
    if hidden.contains(hit.objectID) { continue; }           // the logic a map can't do
    stories.push(#{
        id: hit.objectID,
        title: hit.title,
        points: hit.points ?? 0,                             // null in JSON is (): give a default
        comments: hit.num_comments ?? 0,
        age: format_age(hit.created_at_i),                   // unix seconds -> "3h"
        url: hit.url ?? "",
    });
}

#{ subtitle: `front page · ${stories.len()} stories`, stories: take(stories, 20) }
```

`sample.json` is that result map with invented stories. In widget.slint
the row has a HIDE text over a `TouchArea` whose `clicked` is
`Dwell.run("hide", root.story.id);`; the rest is as in the next example.

## No code: the same front page as URL + map

This is the pattern to start from when the data needs no logic (and it is
how `hn-front-page` looked before it had HIDE). Dwell fetches the API
itself; the `map` turns the response into the widget's data; Slint handles
presentation. No script, no secret, so no approval is needed.

### widget.json

```json
{
  "apiVersion": 1,
  "id": "hn-front-page",                       // = folder name
  "name": "Hacker News",                       // tile header
  "description": "The Hacker News front page from the public Algolia HN API.",
  "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],   // 364 x 268 px at least
  "source": {
    "url": "https://hn.algolia.com/api/v1/search",                // https; the only host it can reach
    "query": { "tags": "front_page", "hitsPerPage": "20" },        // 20: the most a tall tile shows
    "refreshSeconds": 900,                     // 15 min: front pages change slowly
    "timeoutSeconds": 15
  },
  "map": {
    "subtitle": { "path": "/hits", "count": true, "prefix": "front page · ", "suffix": " stories" },
    "stories": {
      "each": "/hits",                         // one Story per element of the hits array
      "fields": {                              // pointers relative to each hit
        "id": "/objectID",
        "title": "/title",
        "points": "/points",
        "comments": { "path": "/num_comments", "default": 0 },
        "age": { "path": "/created_at_i", "format": "age" },     // unix seconds -> "3h"
        "url": { "path": "/url", "default": "" }                 // Ask HN posts have no url
      }
    }
  },
  "sample": "sample.json"                      // a made-up response with the real shape
}
```
(The comments are for this page only; JSON has none.)

### sample.json (the raw response's shape, invented values)

```json
{
  "hits": [
    { "objectID": "1", "title": "Show HN: A calm dashboard for idle screens", "url": "https://example.org/calm-dashboard",
      "points": 412, "num_comments": 128, "created_at_i": 1796623200 },
    { "objectID": "4", "title": "Ask HN: What do you show on your second monitor?", "url": null,
      "points": 44, "num_comments": null, "created_at_i": 1796605200 }
  ],
  "nbHits": 2, "page": 0, "hitsPerPage": 30
}
```

### widget.slint

```slint
import { T, Dwell, Meta, EmptyState } from "@dwell";

export struct Story {                 // fields = the map's "fields"
    id: string, title: string, points: int, comments: int, age: string, url: string,
}

component StoryRow inherits Rectangle {
    in property <Story> story;
    // Presentation logic belongs here, not in the map:
    property <bool> hot: root.story.points >= 300;
    property <string> link: root.story.url != "" ? root.story.url : "https://news.ycombinator.com/item?id=" + root.story.id;
    height: 40px;
    background: touch.has-hover ? #ffffff06 : transparent;
    border-radius: 8px;
    Text {                                        // points, right-aligned in a fixed column
        x: 0px; width: 44px;
        text: root.story.points;
        font-family: T.mono; font-size: 12px;
        color: root.hot ? T.amber : T.muted;
        horizontal-alignment: right; vertical-alignment: center;
    }
    Text {                                        // title: explicit width + elide
        x: 58px; width: parent.width - self.x - 114px;
        text: root.story.title;
        font-family: T.sans; font-size: 15px;
        color: touch.has-hover ? T.text-strong : T.text;
        overflow: elide; vertical-alignment: center;
    }
    Meta {                                        // right column: fixed width, aligned right
        x: parent.width - self.width; width: 96px;
        horizontal-alignment: right; vertical-alignment: center;
        text: root.story.comments + " · " + root.story.age;
    }
    touch := TouchArea {
        mouse-cursor: pointer;
        clicked => { Dwell.open-url(root.link); }  // http(s) only
    }
}

export component HackerNews inherits Rectangle {     // last exported = the widget
    in property <string> subtitle;
    in property <[Story]> stories;
    property <length> row-height: 40px;
    property <int> fits: max(0, floor(root.height / root.row-height));   // whole rows only

    if root.stories.length == 0: EmptyState { title: "Nothing here"; body: "The front page came back empty; Dwell tries again in 15 minutes."; }
    for story[i] in root.stories: StoryRow {
        y: i * root.row-height;
        width: root.width;
        visible: i < root.fits;
        story: story;
    }
}
```

## A token: GitHub pull requests (URL source + secret)

`examples/widgets/github-prs/`. One GraphQL POST returns both lists; the
token is sent only to api.github.com, which the approval screen shows.

```json
"source": {
  "url": "https://api.github.com/graphql",
  "method": "POST",
  "headers": { "Authorization": "Bearer {{secret.GITHUB_TOKEN}}" },
  "body": { "query": "query { review: search(query: \"is:open is:pr review-requested:@me\", type: ISSUE, first: 20) { issueCount nodes { ... on PullRequest { number title url isDraft updatedAt repository { nameWithOwner } } } } mine: search(...) { ... } }" },
  "refreshSeconds": 600
},
"map": {
  "subtitle": { "text": "{/data/mine/issueCount} open · {/data/review/issueCount} to review" },
  "review": { "each": "/data/review/nodes", "fields": {
    "lead": { "path": "/number", "prefix": "#" },
    "text": "/title",
    "meta": { "concat": ["/repository/nameWithOwner", { "path": "/updatedAt", "format": "age" }], "separator": " · " },
    "draft": "/isDraft",
    "url": "/url"
  } },
  "mine": { ... }
},
"secrets": [ { "name": "GITHUB_TOKEN", "description": "A fine-grained token with read-only Pull requests and Metadata access." } ]
```

and in the Slint file `tone: pr.draft ? 0 : 2;`. Without the token,
`check` can still check everything with the sample:
`dwell widget check github-prs --sample`.

## Facts about the machine: disk space (script)

`examples/widgets/disk-space/`: free space per drive, which no URL can
give, from the host API's `system_disks()`. It works the same on every
system Dwell reads drives on, needs no approval and contacts no host.

```rhai
let disks = system_disks();
if disks == () { throw "Dwell can't read the drives on this system yet."; }   // () = not available here

let drives = [];
let free_total = 0;
for disk in sorted_by(disks, "mount") {
    let used = disk.used.to_float() / disk.total.to_float();
    free_total += disk.free;
    drives.push(#{
        letter: disk.mount,
        label: if disk.label == "" { "Local disk" } else { disk.label },
        free: `${format_bytes(disk.free)} free`,
        total: `of ${format_bytes(disk.total)}`,
        used: used,
        tone: if used >= 0.95 { 3 } else if used >= 0.85 { 2 } else { 1 },
    });
}
#{ subtitle: `${drives.len()} drives · ${format_bytes(free_total)} free`, drives: drives }
```

## Checking

```powershell
& $dwell widget check "<folder>" --json | Out-String                      # fetches or runs the script once
& $dwell widget check "<folder>" --save "$env:TEMP\response.json" | Out-String
& $dwell widget preview "<folder>" --shot "$env:TEMP\hn.png" | Out-String
```
