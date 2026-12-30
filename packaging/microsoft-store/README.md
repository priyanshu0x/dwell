# Dwell on the Microsoft Store

The [Dwell Interactive Screensaver product](https://partner.microsoft.com/en-us/dashboard/products/9N4WC9H0P637/overview)
belongs to NxtBigByte. Keep the identity and publisher in
[AppxManifest.xml](AppxManifest.xml) in sync with Partner Center. The
application name in the Windows package is `Dwell`. The submitted build is
an x64 desktop package for Windows 10 build 19041 or later.

## Build an upload

Use a Linux build host with Rust, the GNU Windows x64 toolchain, MinGW-w64
GCC and binutils, Python 3, ImageMagick 7, and
[Microsoft's MSIX SDK](https://github.com/microsoft/msix-packaging).
Put `makemsix` on PATH or set `MAKEMSIX` to its absolute path.

Run the setup commands once.

```sh
rustup target add x86_64-pc-windows-gnu
cargo install --locked cargo-about --version 0.9.3 --features cli
```

Run the release command from the repository root.

```sh
python3 packaging/microsoft-store/package.py
```

The script builds the two Windows executables with `microsoft-store`,
generates the icon and Windows resources, collects notices and font
licenses, then packs, extracts and checks each payload file and block.
It writes the unsigned MSIX, checksum and square logo to
`target/microsoft-store/`. Upload the MSIX to Partner Center. Microsoft
signs the distributed package. Treat the checksum as specific to that
build and keep the uploaded file for later comparisons.

For subsequent uploads, increment [version.txt](version.txt) first. It
sets the version shown in the Store app and the first three parts of
the package version. Packaging appends the reserved final zero.
Standalone releases keep the version in Cargo.toml.

## Store behavior

- Launching from Start opens the dashboard. The optional login task
  starts `DwellStartup.exe`, which runs the adjacent `Dwell.exe --daemon`.
  It is disabled on install. The packaged app uses Windows StartupTask
  and the package's LocalState directory.
- The Store handles updates. The standalone updater, update handoff,
  rollback records and copy-based install and uninstall commands are
  inactive in Store builds.
- The packaged desktop app uses `runFullTrust` for its tray, idle checks,
  shortcut, normal desktop windows and recovery supervisor. It runs as
  the signed-in user. `globalMediaControl` supports Now Playing and
  `internetClient` supports connected widgets.
- The Store layout picker includes [Desk](../../examples/desktop/settings.json).
  A fresh launch selects it on displays reporting at least 20 inches.
  A smaller or unidentified screen keeps the Sidecar default.
- The app exposes the [privacy policy](../../PRIVACY.md) under General.
  Keep the published URL current when data handling changes. The About
  window links to bundled notices and includes the Slint attribution.

## Release checks

```sh
cargo test --locked
cargo test --locked --features test-hooks --test desktop_cli
cargo check --locked --release --target x86_64-pc-windows-gnu --features microsoft-store --tests
```

Use an isolated Windows profile for the launch, hide, sign-in, media,
update and removal checks. Confirm the dashboard itself opens and the
crash log stays clear. A running supervisor alone cannot prove this.
Check both sides of the 20-inch boundary, a playing browser video and
manual opening during video.

Capture Store imagery using sample tasks and original cover art in an
isolated profile. The optional `test-hooks` profile supports off-screen
captures. Its executable must stay separate from the upload. Check the
rating questionnaire again if the app gains new content or services.

## Assets and notices

The Inter Tight files are from the
[upstream static fonts](https://github.com/rsms/inter-gf-tight/tree/c194f94c60b569b47876811321f5ef1f0c2614a2/fonts/ttf).
The app includes the [Inter Tight](../../ui/fonts/InterTight-OFL.txt),
[JetBrains Mono](../../ui/fonts/JetBrainsMono-OFL.txt) and
[Ubuntu](../../ui/fonts/Ubuntu-LICENCE.txt) licenses. The packager
copies Slint's royalty-free license directly from the locked crate
because cargo-about reports that custom license separately.
