# pi-phone's fork

This is pi-phone's fork of [badlogic/pi-roam-computer-use](https://github.com/badlogic/pi-roam-computer-use) (MIT). pi-phone
does not run the plugin: it runs the drivers, as a machine tool (`cu-driver`) pinned by tag and SHA-256, and speaks
`docs/protocol.md` to them itself. We decide when to take upstream's changes (PP-688, PP-690).

## What differs from upstream

- **Windows reads while locked** (`driver-windows-v2-pp.1`): `apps`, `tree` and `screenshot` answer while the screen is
  locked or shows a prompt for an administrator, marked `locked: true`, in a refusal too. `press`, `type`, `key`, `click`,
  `scroll`, `close_menu` and `view` stay refused with `locked`. The owner's decision of 2026-12-27; upstream refuses
  everything but `status`, `permissions` and `ping`.
- **macOS** (`driver-v7-pp.1`): upstream's driver-v7, built here; only its version differs. It builds and is checked on
  `macos-15-intel`: GitHub did not give this repository a `macos-15` (arm64) runner on 2026-12-27 ("not acquired ...
  capacity constraints", twice). The build makes the arm64 and x86_64 code either way (`scripts/build-driver.sh`).
- **Linux**: no driver yet. PP-693 adds `driver-linux` (Rust, AT-SPI and X11) on the same protocol, with its workflow and
  `driver-linux-v<n>` tags.

## Releases

Our tags carry `-pp.<n>` after upstream's version they are built from, so they never clash with upstream's tags when we
take its changes: `driver-windows-v2-pp.1`, `driver-v7-pp.1`, later `driver-linux-v1`.

1. Set the version to the new tag: `DRIVER` in `driver-windows/src/wire.rs`, or `driverVersion` in `driver/wire.swift`.
   Commit, through a pull request whose CI passes (`cargo fmt`, `clippy`, `cargo test` and the built driver's check on
   Windows; the build and check on macOS).
2. `git tag driver-windows-v2-pp.2 && git push origin refs/tags/driver-windows-v2-pp.2`: the workflow builds the driver
   without a cache, checks that it says that version, and publishes a pre-release with the file and its `.sha256`.
3. In pi-phone, put the tag and the SHA-256 the release shows into `CU_DRIVER_TOOL` (`src/server/machine-tools.ts`).

## Taking upstream

`git fetch upstream && git merge upstream/main`, keep the changes above, raise our versions, and release as above.
