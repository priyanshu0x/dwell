# Widget scripts (Rhai) and the host API

A script source (`"source": { "script": "data.rhai" }`) is a file Dwell
runs itself, in a sandbox, on every system. Its **last value is the data**:
a map whose keys are the component's `in` properties.

## The Rhai you need

Rhai (https://rhai.rs/book/) looks like Rust with JavaScript's looseness.

```rhai
let n = 3;                       // variables: let (const for constants)
let price = 2.5;                 // int (i64) and float (f64)
let total = n.to_float() * price;
let points = parse_int("42");    // text to number
let name = "text";               // strings: "..." ; interpolation only in backticks:
let line = `${n} items, ${format_number(total, 2)} total`;
let list = [1, 2, 3];            // arrays
let map = #{ title: "x", n: 1 }; // maps: #{ ... } (the # matters)
map.n += 1;                      // property access; a missing key reads as ()
let url = map.url ?? "";         // ?? : a default when the value is ()

if n > 2 && name != "" { log("big"); } else if n == 0 { log("none"); } else { log("small"); }
let tone = if n > 2 { 2 } else { 0 };   // if is an expression

for item in list { if item == 2 { continue; } }
for i in 0..10 { }               // range, end excluded
while n > 0 { n -= 1; }

let doubled = list.map(|x| x * 2);           // closures
let big = list.filter(|x| x > 1);
let found = list.contains(2);
let has_key = "title" in map;
let seen = #{};                              // de-duplicate by an id:
for item in [#{ id: "a" }, #{ id: "a" }] { if item.id in seen { continue; } seen[item.id] = true; }

fn label(count) { `${count} open` }          // functions can't see outer variables: pass them

try { risky(); } catch (err) { log(err); }   // try/catch is a statement, not a value
if n < 0 { throw "n must not be negative"; } // fails the run with this message

#{ subtitle: label(n), items: list }          // the data: last, no `;`
```

Useful built-in methods: strings `len`, `trim`, `to_upper`, `to_lower`,
`contains`, `starts_with`, `ends_with`, `index_of`, `sub_string(start, len)`,
`split(sep)`, `replace(a, b)`, `pad(len, ch)`; text to number
`parse_int("42")`, `parse_float("2.5")` (they throw on bad text);
arrays `len`, `push`, `pop`, `insert`, `remove(i)`, `contains`, `index_of`,
`filter`, `map`, `reduce`, `some`, `all`, `find`, `sort`, `sort_desc`,
`sort(|a, b| ...)` (the closure returns -1, 0 or 1), `reverse`, `dedup`,
`extract(start)`, `extract(start, len)`, `+` to concatenate; maps `keys`,
`values`, `len`, `remove(key)`, `contains(key)`, `in`; numbers `abs`,
`round`, `floor`, `ceiling` (floats), `to_int()`, `to_float()`,
`to_string()`, `min(a, b)`, `max(a, b)`. Arithmetic mixes int and float
freely (`1 + 0.5`), but a function that wants an int (an index,
`take(list, n)`, `format_number(n, decimals)`) refuses a float: `to_int()`.

Not available in widgets: `eval`, `import` (modules), `timestamp()`, any
file, process, environment or socket access. Variables must be declared
with `let` before use (Dwell turns on strict variables), so a typo is a
compile error that `check` reports with its line and column.

## The host API (apiVersion 1, the same on every system)

### Web requests

Only `https://`, only to hosts listed in widget.json's `"network"`
(enforced; redirects too). At most 60 per run; each ends at the run's
deadline.

| Call | Returns |
|---|---|
| `http_get(url)` / `http_get(url, options)` | the response parsed as JSON |
| `http_get_text(url)` / `http_get_text(url, options)` | the response as text |
| `http_post(url, body)` / `http_post(url, body, options)` | sends `body` (map/array) as JSON; returns the JSON response |

`options`: `#{ query: #{ name: value, ... }, headers: #{ Name: "value" }, timeout: 10 }`.
Query values are encoded for you; numbers are fine. A non-2xx answer, a
non-JSON answer, more than 4 MB or more than 20,000 items throws an error
with the API's own message (`HTTP 404 Not Found from api.example.org: ...`).

```rhai
let repos = http_get("https://api.github.com/search/repositories",
    #{ query: #{ q: `language:${option("lang", "rust")}`, sort: "stars", per_page: 10 } });
let me = http_get("https://api.github.com/user",
    #{ headers: #{ Authorization: "Bearer {{secret.GITHUB_TOKEN}}" } });
let reply = http_post("https://api.example.org/graphql", #{ query: "{ viewer { login } }" });
```

**Secrets**: never visible to the script. Write `{{secret.NAME}}` inside a
header value, a query value or a body string; Dwell substitutes the
declared secret when sending, and replaces it with `[secret]` in anything
the server echoes back. Never in the URL. Declare it in `"secrets"`; a
script widget with a secret needs the user's approval.

### Options and settings

| Call | Returns |
|---|---|
| `option("repo")` / `option("repo", "default")` | `widgets["custom:<id>"].repo` from settings.json, or the default (else `()`) |
| `options()` | that whole map |
| `hour24()` | `true` if the user's clock is 24-hour |

### Time and formatting

A time is unix seconds (or milliseconds) or ISO-8601 text; shown in the
PC's time zone.

| Call | Example result |
|---|---|
| `now()` | `1796632200` (unix seconds) |
| `parse_time("2026-12-07T08:30:00Z")` | `1796632200`; throws if it isn't a date |
| `format_ago(t)` | `"3h ago"`, `"in 2d"`, `"just now"` |
| `format_age(t)` | `"3h"` |
| `format_date(t)` | `"Mon 7 Dec"` (another year: `"7 Dec 2025"`) |
| `format_time(t)` | `"14:05"` or `"2:05 PM"` (follows the clock setting) |
| `format_datetime(t)` | `"Mon 7 Dec 14:05"` |
| `strftime(t, "%a %H:%M")` | a pattern of your own (chrono codes) |
| `format_number(1234567)` / `format_number(3.14159, 2)` | `"1,234,567"` / `"3.14"` |
| `format_bytes(1536)` | `"1.5 KB"` |

### Data helpers

| Call | Returns |
|---|---|
| `parse_json(text)` / `to_json(value)` | a value from JSON text / JSON text |
| `join(list, ", ")` | the items as one text |
| `clip(text, 40)` | at most 40 characters, with "…" |
| `url_encode(text)` | text safe in a URL path |
| `take(list, 20)` | the first 20 items |
| `sorted_by(list, "field")` / `sorted_by_desc(list, "field")` | a list of maps sorted by a field (numbers by value, text alphabetically, `()` first) |

### The store (state between runs)

A small JSON file per widget, outside the widget folder, shared by the data
script and the actions. At most 256 KB.

| Call | Does |
|---|---|
| `store_get("key")` / `store_get("key", default)` | the value, or the default (else `()`) |
| `store_set("key", value)` | saves it at once (text, numbers, booleans, arrays, maps) |
| `store_remove("key")`, `store_keys()` | removes / lists keys |

### The machine (read-only)

Each returns `()` where the system can't tell: check for it and show
"not available" rather than failing.

| Call | Returns |
|---|---|
| `system_disks()` | array of `#{ mount, label, total, free, used, removable }` (bytes); fixed and removable drives |
| `system_memory()` | `#{ total, available, used }` (bytes) |
| `system_cpu()` | `#{ load, cores }`, load 0.0-1.0 over 0.25 s (may be `()`) |
| `system_battery()` | `#{ present, percent, charging, plugged }` |
| `system_uptime()` | seconds since start |
| `system_os()` | `"windows"`, `"linux"`, `"macos"`, `"other"` |

No host name, user names, home paths, processes or network interfaces.

### Logging

`log(value)` (also `print`, `debug`) adds a line to the run's log, shown by
`dwell widget check` (100 lines at most). Use it to see what came back.

## Actions as scripts

```json
"actions": { "hide": { "function": "hide" } }
```

calls `fn hide(arg)` in the source's script with the text the UI passed
(`Dwell.run("hide", story.id)`), then refreshes the data (unless
`"refresh": false`). `"script": "other.rhai"` names another file; without
`"function"` that file runs from the top with constants `arg` and
`action`. Put `fn` definitions **before** the final data map. Validate
`arg` (it is whatever the UI sent).

```rhai
fn hide(id) {
    if id == "" || id.len() > 20 { throw `not an id: ${id}`; }
    let hidden = store_get("hidden", []);
    if !hidden.contains(id) { hidden.push(id); store_set("hidden", take(hidden, 500)); }
}
```

## Limits

Per run: `timeoutSeconds` (1-60, default 20; actions default 10), 5,000,000
steps, 32 nested calls, 4 MB of text, 20,000 array items and 20,000 map
entries per value, 512 variables, 128 MB of memory, 60 requests, a 256 KB
script. Breaking one stops the run with a message saying which.

## Common mistakes and what `check` says

| Mistake | `check` says | Fix |
|---|---|---|
| Script ends with a `let`, a loop or an `if` without `else` | `script.result`: the script's result is () (nothing): its last statement isn't a value | End with the data map (a `;` after it is fine) |
| Returns an array or text | `script.result`: the script's result is an array, not a map | Wrap: `#{ items: list }` |
| `fn` after the final map | `script.compile`: Expecting ';' to terminate this statement | Put functions first |
| Undeclared or misspelt variable | `script.compile`: Undefined variable: … (line:col) | `let` it first; functions can't see outer variables |
| `{ a: 1 }` for a map | `script.compile` at that line | `#{ a: 1 }` |
| `"${x}"` | the text `${x}` appears as is | Backticks: `` `${x}` `` |
| `let r = try { ... } catch ...` | `script.compile` | `try { r = ...; } catch (e) { ... }` |
| Host not in `"network"` | `script.runtime`: http_get: api.x.org isn't in widget.json's "network" | Add the host to `"network"` |
| `http://` URL | `script.runtime`: ... isn't an https:// address | Use https |
| `http_get` and `"network"` empty | warning `script.no-network` | List the hosts |
| Wrong argument count/type | `script.runtime`: there is no function format_bytes () … + the accepted forms | Match the forms shown |
| Text where a number is needed (`"42"` from an API), or a float where an int is | `script.runtime`: there is no function - (string, int) / take (array, float) | `parse_int(text)`, `parse_float(text)`, `x.to_int()` |
| Endless loop | `script.limit`: more than 5000000 steps, or `script.timeout` | Fix the loop; `take(list, n)` |
| Recursion | `script.limit`: … more than 32 levels deep | Use a loop |
| Action `function` not defined | `script.function`: actions.hide calls hide(arg), which data.rhai doesn't define | Add `fn hide(arg) { ... }` |
| Secret declared, never used | warning `manifest.unused-secrets` | Use `{{secret.NAME}}` in a request, or remove it |
| A JSON field is null | it reads as `()`; text shows empty, `+` with text fails | `value ?? ""` |
