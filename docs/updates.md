# Updates

**Who this is for:** anyone who wants to know how updates are found,
checked and installed, and the owner publishing a release. The short
version for users is in the guide: [Updates](guide.md#updates).

The [Microsoft Store edition](../packaging/microsoft-store/README.md)
uses Store-managed updates. Its desktop app ignores standalone update
records, never schedules a release check, and opens the Store from the
Updates tab and tray menu.

Standalone Dwell updates itself from this project's GitHub releases
(`priyanshu0x/dwell`, named once, in `src/update/github.rs`). A new version
is downloaded, checked against its signature, installed and started without
a click, at a moment when it disturbs nothing. With `updates.autoInstall`
off it is offered in the tray instead and waits for one click.

## Checking

- About 2–5 minutes after Dwell starts (unless it checked in the last six
  hours), then about four times a day (6 h + up to 1 h). The first check is
  early so a PC that is on for an hour still updates, and late enough to
  stay out of the login rush; four a day gets a fix to a running PC the same
  day. A check that could not be made (offline, a fullscreen app) is tried
  again an hour later. Only when Windows says the
  internet is reachable and not over a data limit, and never while a
  fullscreen app is in front. *Check for updates…* in the tray checks now
  and always answers (up to date, not configured, couldn't reach GitHub).
- One request: `GET https://api.github.com/repos/priyanshu0x/dwell/releases/latest`
  (or `/releases?per_page=10` with pre-releases on). The only things sent
  are the URL and a `User-Agent: Dwell/<version>` header: no account, no
  machine or install id. Anonymous GitHub API calls are limited to 60 an
  hour per IP address; Dwell makes about four a day.
- Versions are compared as semantic versions against Cargo.toml's.
  Pre-releases are ignored unless `updates.prerelease` is on. A release
  needs an asset ending in `-windows-x64.exe` and the same name plus
  `.sig`, or it isn't offered.

`updates` in settings.json:

| Field | Default | Meaning |
|---|---|---|
| `autoCheck` | `true` | The background checks. Off: only *Check for updates…* asks. |
| `prerelease` | `false` | Offer pre-releases too. |
| `autoInstall` | `true` | Install a found update without a click (still only at a good moment, below). A file without the field gets the default. Off: wait for the click. |

## What you see

- By default, nothing until it is done: the update is downloaded, verified
  and installed at the next good moment, Dwell restarts into it, hidden, the
  way it was, and about 15 s after the new version starts one notification
  says "Updated to v0.2.0". Meanwhile the tray item reads "Downloading
  v0.2.0 … 40%" or "Update to v0.2.0 (installs when the dashboard is
  hidden)" for anyone who looks. *Check for updates…* still answers ("Dwell
  0.2.0 is available. It installs by itself at the next quiet moment.").
- With `autoInstall` off: a notification "Dwell 0.2.0 is available" with
  the first ~280 characters of the release notes (as plain text: markup is
  stripped, nothing is rendered), once per version. The tray menu gets
  **Update to v0.2.0…**, the tooltip "Update available: v0.2.0", and the
  dashboard a line with an **UPDATE** button. Clicking it downloads,
  verifies and installs as above.
- **When it installs.** Never while the dashboard is shown (clicking
  UPDATE on the dashboard hides it first; one left behind another app on
  its own monitor hides itself after a minute), while a pomodoro focus round is
  running (the tray says "installs when the focus round ends"; a restart
  would bring the round back paused), or while a fullscreen app is in front.
  Breaks don't hold it up: they carry on through a restart.
- If a step fails, a notification says what and why; nothing was changed.
- The settings screen's Updates tab has **CHECK FOR UPDATES**; the line
  under it is `Updater::status_line` (checking, up to date, available,
  downloading with a percentage, what an install is waiting for, or why a
  step failed), refreshed after every updater tick while the screen is open.

## A newer exe opened by hand

Someone downloads `dwell-x.y.z-windows-x64.exe` from the releases page and
double-clicks it while an older Dwell runs. That file is the app, not an
installer. `update::handover` (called for a launch with no arguments that
finds Dwell already running):

1. lists the other running `dwell*.exe` files and asks each for its
   version (`version --json`); one older than this file is the target;
2. runs the target's own `update check --json`; with nothing on offer the
   launch shows the dashboard as before;
3. runs the target's own `update install` and shows a message box saying
   the running Dwell is updating itself; a second box only if that fails.

The downloaded file is never copied over the installed one: it has no
signature next to it, and the running copy trusts only what it verified
itself. So what gets installed is the newest signed release, even when that
is not the downloaded file's version.

## Downloads that meet

The tray's Update and `dwell update install` can fetch the same version at
the same moment (two processes, one `updates\` folder). Each download
writes `dwell-<version>.exe.<pid>.part`; a version already staged and intact
is not fetched again; whoever renames second keeps the first one's file if
it verifies. `prune` leaves a `.part` younger than an hour alone, as it may
belong to a download in another process. Before 0.1.2 both wrote one
`.part`, and one of them failed with the file gone.

## Integrity

Installing an update is running code from the internet, so it has to be
the owner's code.

Each release carries `dwell-<v>-windows-x64.exe.sig`, a signed statement
(and the same for each other system's file: `dwell-<v>-linux-x64.sig`,
`dwell-<v>-linux-arm64.sig`; a build only ever looks for its own system's
pair, and a system with no pair in a release is not offered that release):

```text
dwell-update-v1
version: 0.2.0
size: 19154432
sha256: <hex>
signature: <base64 Ed25519 signature of the four lines above>
```

Before installing, Dwell checks, in order:

1. The statement's signature against the public keys compiled into this
   build (`TRUSTED_KEYS` in `src/update/sign.rs`). Unsigned, malformed or
   wrongly signed: refused.
2. The signed version equals the release's tag and is **newer** than the
   running version: downgrades and re-installs are refused, and an old
   signed exe can't be relabelled as a new release, because the version is
   inside what is signed.
3. The download (to `updates\` in the data directory, capped at the signed
   size and at 64 MB, HTTPS only, redirects included) has exactly the
   signed size and SHA-256. Otherwise it is deleted.
4. Right before installing, the signature and hash are checked again (the
   file sat on disk), the new exe is run once as `dwell version --json` and
   must say the signed version, and the copy placed next to the current exe
   is hashed once more.

**What the signature protects against:** a compromised GitHub account or
release page, a tampered asset or CDN, a hostile network (TLS is checked
too, but even a broken TLS can't forge a signature), an attacker offering an
older vulnerable version. All of them would need the private key.

**What it does not protect against:** theft of the private key (whoever
has it can ship anything; keep it as described below); a malicious change
committed to the source and then built and signed by the owner; malware
already running as you (it can replace `dwell.exe` directly, update or not).
It isn't Authenticode either: Windows SmartScreen may still warn about the
first download of an unsigned-by-Microsoft's-standards exe.

The Ed25519 code is [`ed25519-compact`](https://crates.io/crates/ed25519-compact)
(pure Rust, no dependencies, no C toolchain; default features off, keys
from Windows' `BCryptGenRandom`). SHA-256 is Windows' CNG, already used for
custom widget fingerprints. Size effect: see the README.

Builds from this repository trust the owner's release key (added on
2026-12-08). A build whose `TRUSTED_KEYS` is empty (an older build, or a
fork that removed it) trusts no key: *Check for updates…* says "Updates are
not configured in this build", no request is made, and nothing can be
installed. Until the first release is published, a check says "no published
release found (HTTP 404)".

## Installing, restarting, rolling back

(On Linux the steps are the same without the `.exe`: `dwell.new`,
`dwell.previous`, `dwell.failed`, whatever the file itself is called, and
the new file is made executable. The folder must be yours to write:
`~/.local/bin`, not `/usr/bin`.)

Windows won't overwrite a running exe but will rename one. Install:

1. copy the verified download next to the exe as `dwell.new.exe`, hash it;
2. rename `dwell.exe` to `dwell.previous.exe` (an older previous version
   is deleted, or renamed aside if an old supervisor still runs from it);
3. rename `dwell.new.exe` to `dwell.exe`;
4. write `update-install.json` (phase `trial`) and exit with code 11.

The supervisor ([recovery](recovery.md)) then starts the new `dwell.exe` on
**trial**: it must run 15 s without crashing (it reports "healthy" through
the breadcrumb page). If it crashes or exits with an error before that, or
hasn't got there after 90 s, the supervisor renames it to `dwell.failed.exe`,
puts `dwell.previous.exe` back as `dwell.exe`, records `rolled-back` with
the reason, logs it in the crash log and starts the old version, which says
"Dwell 0.2.0 didn't start, so Dwell went back to 0.1.0" and doesn't offer
that version again automatically. A trial that is cut short by a quit or
logoff runs again at the next start.

The supervisor keeps running from the old exe (now `dwell.previous.exe`)
until the next login or restart; that is why the previous version is kept
and only older leftovers (`dwell.failed.exe`, `dwell.new.exe`,
`dwell.old-*.exe`) are removed at the next start. The daemon is the new
version at once. The two talk through exit codes and the breadcrumb page,
which are versioned (`PROTOCOL` in `src/recovery/supervisor.rs`) and must
stay compatible.

Start at login keeps working: the Run key names `dwell.exe`, which is the
same path after the swap (Dwell rewrites the value at start if it is set).
A safe mode or quarantine from the old version is cleared by an update
(a new version is a fresh chance); quarantined custom widgets stay off.

**When the exe's folder can't be written** (Program Files, a read-only
share) or **Controlled Folder Access** blocks the write, the install stops
before changing anything and says: move `dwell.exe` to a folder of your
own, such as `%LOCALAPPDATA%\Programs\Dwell`, or allow it under Windows
Security > Ransomware protection > Allow an app.

## Command line

```text
dwell update check   [--json] [--prerelease]
dwell update install [--json] [--prerelease]
dwell version        [--json]
```

`install` downloads and verifies; if a Dwell daemon is running it hands the
verified files to it (a named event) and that daemon installs at its next
good moment and restarts; otherwise it swaps the exe itself, and the next
start runs the trial. JSON output looks like
`{"ok": true, "configured": true, "current": "0.1.0", "available": true, "version": "0.2.0", "notes": "..."}`;
`{"ok": false, "configured": false, "error": "Updates are not configured in this build."}`
when there is no key. Exit codes: 0 ok, 1 failed, 2 usage.

## Releasing (owner)

Once:

1. `.\scripts\release.ps1 -Keygen`. It writes the private key to
   `%USERPROFILE%\.dwell-release\update-signing.key` (outside the
   repository; it refuses a path inside it), readable only by your account,
   and prints the public key.
2. Paste the public key into `TRUSTED_KEYS` in `src/update/sign.rs` and
   commit. Builds from before this commit can't update themselves; ship
   this build by hand once.
3. Back the key file up somewhere offline. Losing it means the next
   version must be installed by hand by everyone.

Each release:

1. Bump `version` in Cargo.toml, commit, tag `v<version>`.
2. `.\scripts\release.ps1`: builds the release exe, signs it, checks the
   new exe accepts its own signature, and writes
   `dwell-<v>-windows-x64.exe`, `.sig`, `SHA256SUMS.txt` and a
   `RELEASE_NOTES.md` template to `%LOCALAPPDATA%\dwell-rs\release\v<v>`.
3. Create the GitHub release for the tag, upload the exe, the `.sig` and
   `SHA256SUMS.txt`, paste the notes (main change first), publish.

**Linux.** `scripts/release.ps1` builds and signs the Windows exe only.
The workflow below also builds `dwell-<v>-linux-x64` into the draft,
unsigned. To publish it: download it, run
`dwell update sign --key <key file> --version <v> <the file>` on your
machine (any
system's Dwell can sign any file), and upload the file with its `.sig`.
Until a release has that pair, Linux installs are told they are up to
date.

`.github/workflows/release.yml` builds the exe on a tag push and
attaches it, unsigned, to a draft release. To use it: download that exe,
`.\scripts\release.ps1 -Exe <it>`, upload the `.sig` (and the signed
script's SHA256SUMS), publish. Signing stays on your machine.

## Testing without GitHub

Builds with the `test-hooks` feature (never a normal build) read
`DWELL_UPDATE_URL` at run time in place of `https://api.github.com` (and
then allow plain HTTP, for a local server), `DWELL_TEST_UPDATE_PUBKEY` at
build time as an extra trusted key, and `DWELL_TEST_VERSION` at build time
as their version. A normal build ignores all three: the code reading them
isn't compiled in. Build them apart from the normal output with
`cargo build --profile testhooks --features test-hooks`.
