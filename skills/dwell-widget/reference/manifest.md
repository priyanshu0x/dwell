# widget.json (apiVersion 1)

Strict JSON (no comments, no trailing commas). Unknown keys are warned about.

```json
{
  "apiVersion": 1,
  "id": "github-issues",
  "name": "Issues",
  "description": "Open issues assigned to me.",
  "ui": "widget.slint",
  "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],
  "source": {
    "url": "https://api.github.com/search/issues",
    "query": { "q": "is:open is:issue assignee:{{option.user}}", "per_page": "20" },
    "headers": { "Authorization": "Bearer {{secret.GITHUB_TOKEN}}" },
    "timeoutSeconds": 15,
    "refreshSeconds": 600
  },
  "map": {
    "subtitle": { "path": "/total_count", "suffix": " open" },
    "items": { "each": "/items", "limit": 20, "fields": { "text": "/title", "url": "/html_url" } }
  },
  "secrets": [ { "name": "GITHUB_TOKEN", "description": "Where to create it and which access it needs." } ],
  "sample": "sample.json"
}
```

| Key | Required | Meaning |
|---|---|---|
| `apiVersion` | yes | `1`. Higher numbers are refused ("needs a newer Dwell"). |
| `id` | yes | Equals the folder name. 2-40 chars, `a-z`, `0-9`, single `-`, starts with a letter. Layouts refer to it as `custom:<id>`. |
| `name` | yes | Shown in the tile header (upper-cased). Keep it short. |
| `description` | no | For people. |
| `ui` | no | The Slint file, relative, default `widget.slint`. Its last exported component is the widget. |
| `variants` | yes | Non-empty. Each `{ "id", "minCols", "minRows" }`: the smallest tile (2-64 grid steps) the variant works in. The first is the default. A tile picks one with `"options": { "variant": "<id>" }`. |
| `source` | no | Absent: no data. One of a **URL** (below), a **file** `{ "file": "data.json", "refreshSeconds" }` (relative or absolute, `%VAR%` expanded; runs nothing), or a **command** `{ "command", "args", "timeoutSeconds", "refreshSeconds" }`. |
| `map` | no | Builds the data from the source's JSON (below). Without it the JSON's top-level keys are the properties. |
| `secrets` | no | `{ "name", "description", "required" (default true) }`. `name` is UPPER_SNAKE_CASE, not `DWELL_*` or a Windows variable. Never put a value here. URL source: referenced as `{{secret.NAME}}`. Command: an environment variable of that name. |
| `network` | no | URL source: extra hosts its redirects may go to (enforced). Command: every host the script contacts (shown on the approval screen; not enforced). Host names only (`"api.github.com"`). |
| `actions` | no | Name (`a-z0-9-`) to `{ "command", "args", "timeoutSeconds" (default 30), "refresh" (default true) }`. Run from the UI with `Dwell.run("name", "argument")`. Needs approval. |
| `sample` | no | A `.json` file in the folder: what the source returns (for a URL: the raw response, before the map). Used by `check --sample`, `--no-run`, and Dwell's pre-load check. |

## URL source

| Key | Meaning |
|---|---|
| `url` | `https://` only. The host must be written out; `{{option.x}}` may appear in the path (encoded, `/` kept); `{{secret.X}}` may not appear here. |
| `method` | `"GET"` (default) or `"POST"` (for query APIs such as GraphQL). |
| `query` | Object of parameters added to the URL, values encoded. Values may use `{{option.x}}`, `{{option.x|default}}`, `{{secret.X}}`. |
| `headers` | Object of request headers (`Authorization`, `Accept`, API-version headers). Values may use references. Host, Content-Length and other transport headers are refused. Dwell sends `Accept: application/json` and a `User-Agent` unless you set them. |
| `body` | POST only: any JSON, sent as `application/json`; strings in it may use references. |
| `timeoutSeconds` | 1-60, default 15. |
| `refreshSeconds` | At least 30, default 300. |

Enforced: https only; requests and redirects (at most 3) only to the URL's
host and hosts in `network`; secret-bearing headers dropped on a redirect
to another host; 4 MB response cap. A URL source that sends **no** secret
needs no approval; one that does needs ALLOW on the tile, which shows the
host and which secret goes in which header or parameter.

Options come from settings.json: `"widgets": { "custom:<id>": { "user": "octocat" } }`.
A missing option without a default fails the refresh with where to set it.

## The map

Each key is a property; each value is a rule. A rule is a JSON Pointer
string (`"/items/0/title"`; `""` = the whole value; `~1` = `/` in a key;
inside `each`, relative to the element) or an object with exactly ONE getter:

| Getter | Result |
|---|---|
| `"path": "/a/b"` | the value there; a path that matches nothing is an error unless there is a `default` (null passes through as empty) |
| `"value": <json>` | that value |
| `"text": "{/n} open in {/repo}"` | text with values filled in; `{{` `}}` for literal braces |
| `"concat": [rule, ...]`, `"separator": " · "` | parts' text joined, empty parts skipped |
| `"each": "/items"` + `"fields": { "field": rule }` | list of structs; `"item": rule` for a list of plain values; `"limit": n` |

Steps (all optional), applied in this order:

| Step | Effect |
|---|---|
| `"default": <json>` | result (as is) when the path matches nothing, the value is null, or `lookup` misses |
| `"count": true` | length of array/object/text |
| `"join": ", "` | array of scalars to text |
| `"multiply"`, `"divide"`, `"add"`: number | arithmetic; numeric strings count as numbers |
| `"round": n` | n decimals (0-6) |
| `"lookup": { "open": 1, "closed": 0 }` | replace by table; keys are the value as text (`"true"`, `"42"`, `"null"`) |
| `"format"` | `"number"` (1,234; + `"decimals"`), `"bytes"` (4.5 GB), `"ago"` (3h ago), `"age"` (3h), `"date"` (Mon 7 Dec), `"time"` (14:05, follows the 12/24-hour setting), `"datetime"` |
| `"strftime": "%a %H:%M"` | custom date pattern (chrono codes) |
| `"truncate": n` | at most n characters, with … |
| `"prefix"`, `"suffix"` | text around the result |

Dates: ISO-8601 text (no offset = UTC; date only = local midnight) or unix
seconds/milliseconds; shown in local time. The map has no conditions on
data, filtering, sorting or code: use Slint expressions for presentation
and a script for real logic.

Examples:

```json
"count":    { "path": "/items", "count": true },
"gb_free":  { "path": "/free_bytes", "divide": 1073741824, "round": 1, "suffix": " GB" },
"celsius":  { "path": "/main/temp", "add": -273.15, "round": 0 },
"when":     { "path": "/updated_at", "format": "ago" },
"tone":     { "path": "/state", "lookup": { "open": 1, "merged": 4, "closed": 0 }, "default": 0 },
"labels":   { "path": "/labels", "join": ", " },
"line":     { "text": "{/name} ({/language})" },
"meta":     { "concat": ["/repo/full_name", { "path": "/updated_at", "format": "age" }], "separator": " · " }
```

Errors name the property, the pointer and what was there:
`map.items[1].title: /items/1/name matches nothing: /items/1 is an object with keys title, url`.
`dwell widget check <folder> --save response.json` writes the raw response.

## What a command gets

- Working directory: the widget folder. No console window. No shell.
- Environment: only Windows' basics (`PATH`, `SystemRoot`, `TEMP`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `USERNAME`, `COMPUTERNAME`, ...), plus:
  - `DWELL_API_VERSION` = `1`, `DWELL_WIDGET_ID`, `DWELL_WIDGET_DIR`
  - `DWELL_CACHE_DIR`: a folder it may write (caches, state). Never write into the widget folder.
  - `DWELL_WIDGET_OPTIONS`: JSON of `widgets["custom:<id>"]` in the user's settings.json, `{}` when absent.
  - each declared secret by name
  - for actions: `DWELL_ACTION` (name) and `DWELL_ACTION_ARG` (the text the UI passed, at most 2000 chars; validate it)
- `command`: `"powershell"` (Windows PowerShell 5.1, always present), another program on PATH (only if the user has it), or a path inside the folder. `.bat`/`.cmd`/`cmd.exe` are refused.
- `args`: each string is one argument; no shell, no pipes, no expansion.
- Limits: `timeoutSeconds` (1-120, default 20); 1 MB of standard output; 1 GB memory for the process tree; children die with it. `refreshSeconds` at least 10.
- Success = exit code 0 and one UTF-8 JSON value on standard output.
