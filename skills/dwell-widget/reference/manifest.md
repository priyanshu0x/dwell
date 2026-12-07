# widget.json (apiVersion 1)

Strict JSON (no comments, no trailing commas). Unknown keys are warned about.

```json
{
  "apiVersion": 1,
  "id": "github-prs",
  "name": "Pull requests",
  "description": "Open pull requests and review requests.",
  "ui": "widget.slint",
  "variants": [ { "id": "list", "minCols": 8, "minRows": 6 } ],
  "source": {
    "command": "powershell",
    "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "data.ps1"],
    "timeoutSeconds": 25,
    "refreshSeconds": 600
  },
  "secrets": [ { "name": "GITHUB_TOKEN", "description": "Where to create it and which access it needs." } ],
  "network": ["api.github.com"],
  "actions": { "hide": { "command": "powershell", "args": ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", "hide.ps1"], "timeoutSeconds": 10, "refresh": true } },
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
| `source` | no | Absent: no data (UI only, no approval needed). `{ "command", "args", "timeoutSeconds", "refreshSeconds" }`: run a program. `{ "file", "refreshSeconds" }`: read a JSON file (relative to the folder or absolute, `%VAR%` expanded; runs nothing). |
| `source.command` | | `"powershell"` (Windows PowerShell 5.1, always present), another program on PATH (`"pwsh"`, `"python"`, `"node"`: only if the user has it), or a path inside the folder (`"bin/tool.exe"`). `.bat`/`.cmd`/`cmd.exe` are refused (no shells). |
| `source.args` | | Array of strings, each one argument. No shell: no pipes, no `&&`, no globbing, no variable expansion. |
| `source.timeoutSeconds` | | 1-120, default 20. The process and its children are killed after it. |
| `source.refreshSeconds` | | Command: at least 10, default 300. File: at least 2, default 30. Only while the dashboard is open. |
| `secrets` | no | `{ "name", "description", "required" (default true) }`. `name` is UPPER_SNAKE_CASE, not `DWELL_*` or a Windows variable. The value is passed as an environment variable of that name. Never put a value here. |
| `network` | no | Host names the script contacts (`"api.github.com"`). Shown on the approval screen; not enforced. Be complete and honest. |
| `actions` | no | Name (`a-z0-9-`) to `{ "command", "args", "timeoutSeconds" (default 30), "refresh" (default true) }`. Run from the UI with `Dwell.run("name", "argument")`. |
| `sample` | no | A `.json` file in the folder with realistic output; used by `check --sample`, `--no-run`, and Dwell's pre-load check. |

## What the command gets

- Working directory: the widget folder. No console window. No shell.
- Environment: only Windows' basics (`PATH`, `SystemRoot`, `TEMP`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `USERNAME`, `COMPUTERNAME`, ...), plus:
  - `DWELL_API_VERSION` = `1`, `DWELL_WIDGET_ID`, `DWELL_WIDGET_DIR`
  - `DWELL_CACHE_DIR`: a folder it may write (caches, state). Never write into the widget folder.
  - `DWELL_WIDGET_OPTIONS`: JSON of `widgets["custom:<id>"]` in the user's settings.json, `{}` when absent (for user choices such as a city or a repository).
  - each declared secret by name
  - for actions: `DWELL_ACTION` (name) and `DWELL_ACTION_ARG` (the text the UI passed, at most 2000 chars; validate it)
- Limits: `timeoutSeconds`; 1 MB of standard output; 1 GB memory for the process tree; children die with it.
- Success = exit code 0 and one UTF-8 JSON object on standard output.
