# CLAUDE.md

Guidance for AI agents working in this repository.

## Layout

- `/` — the Rust + Slint implementation of Dwell (active development). See `README.md` for what it does, how to run it and the source map.
- `dwell-kt/` — the original Kotlin/Compose app, kept as the behaviour reference. It has its own `AGENTS.md`; read that before changing anything under `dwell-kt/`.
- `mockups/` — design references (ignored by git).

## Rust build

- `cargo test`, `cargo run -- --dev [layout]`, `cargo run -- --show`, `cargo run --release` (daemon).
- Windows with Controlled Folder Access on: set `CARGO_TARGET_DIR` outside the project (see README), or builds fail writing into `target/`.
- Only the software renderer is compiled in. Do not re-enable a GPU renderer without measuring show latency and memory; the reasons are in the README.

## Testing the running app

- Dwell's settings live in `%APPDATA%\Dwell`; the Kotlin app's `~/.screensaver/settings.json` is only read, once, by the first-run import. For any test that runs a non-`--dev` build, set `DWELL_DATA_DIR` to a throwaway folder and `DWELL_SECRET_NAMESPACE` to a throwaway name (then delete those Credential Manager entries), so the user's real data directory and secrets are untouched.
- `--dev` runs write nothing (settings, secrets, caches); use them for screenshots.
- Prefer a run with no window: a `test-hooks` build with `DWELL_TEST_HEADLESS=1920x1200` draws off screen, and `invoke key|type|mouse|snap|size|state|stats` lines in `crash-test.txt` drive it and take its picture (docs/recovery.md, Testing). It can't take the foreground from the user or receive stray input. Only window behaviour (foreground, topmost, Alt+Tab, show latency) needs a real window.
- Widgets follow `docs/widgets.md`; custom (runtime) widgets `docs/custom-widgets.md`.
- `dwell widget check|list|preview` read the data directory too: run them with `DWELL_DATA_DIR` set to a throwaway folder unless you mean the user's. `check` and `preview` run the widget's script or command; `--no-run` doesn't.
- `ui/custom_api.slint` is a public API (apiVersion 1): add to it, never rename or remove. Slint is pinned to one exact version because of the interpreter; upgrade slint, slint-build, slint-interpreter and i-slint-compiler together.
- The widget-script host API (`src/custom/script.rs`, documented in docs/custom-widgets.md and skills/dwell-widget/reference/script.md) is public too: add functions, never rename or remove. Rhai is pinned; keep `no_module` (without it `import` reads files anywhere) and never enable `unchecked`.
- Every Dwell window takes the foreground when it shows, `--dev` ones included, and closing it hands the foreground to whatever is next, not back. Before starting one, check that the user's own dashboard is not showing (a visible "Dwell" window of a `dwell.exe` you did not start); if it is, wait. A test daemon beside the user's needs the `test-hooks` build and `DWELL_TEST_INSTANCE=<name>` (its own instance names).
- Never send synthetic keystrokes or clicks unless the Dwell window is verified to be the foreground window; the Kotlin daemon may hold the same hotkey and will receive them instead.
- Kill every `dwell` process a test starts. A leftover instance keeps a fullscreen always-on-top window on the user's screen. A daemon launch is two processes (supervisor + `--child` daemon): stopping either stops both (exit code 1 is never restarted); any other daemon exit is restarted.
- Crash and update end-to-end tests use `cargo build --profile testhooks --features test-hooks` (output in `target/testhooks`, never `target/release`) and a throwaway COPY of that exe: an update renames and replaces the exe it runs from. Never toggle start at login in a test: the Run key is the real one whatever `DWELL_DATA_DIR` says. Triggers and the fake-release setup: docs/recovery.md, docs/updates.md.
- `TRUSTED_KEYS` in `src/update/sign.rs` holds only the owner's real public key. Never commit a test key; tests inject one at build time with `DWELL_TEST_UPDATE_PUBKEY` under `test-hooks`.

## Comments

Explain **why**, not what; skip the obvious; keep them short. If removing a comment wouldn't confuse a future reader, don't write it.

## Commits

Conventional Commits: `<type>(<scope>): <imperative summary>`. Types: feat, fix, chore, docs, refactor, test. Subject under 72 chars, the why in the body, one logical change per commit.

## Form UX

Do not disable submit/action buttons for validation failures. Keep the action clickable, then show the error and the concrete fix after the user presses it.
