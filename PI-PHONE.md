# pi-phone's fork

This is pi-phone's fork of [badlogic/pi-roam-computer-use](https://github.com/badlogic/pi-roam-computer-use) (MIT), a real
GitHub fork. pi-phone does not run the plugin: it runs the drivers, as a machine tool (`cu-driver`) pinned by tag and SHA-256,
and speaks `docs/protocol.md` to them itself (PP-688, PP-690). We decide when to take upstream's changes.

Rules: every change of ours reaches `main` through a small pull request that does one thing; upstream's history is never
rewritten (we merge upstream, never rebase on it).

## Our patches against upstream

Each line: what, the pull request and its commits, why, and whether it went upstream.

| Patch | PR, commits | Why | Upstream |
| --- | --- | --- | --- |
| Windows reads while locked: `apps`, `tree`, `screenshot` answer marked `locked: true` (in a refusal too); `press`, `type`, `key`, `click`, `scroll`, `close_menu`, `view` stay refused with `locked` | #1: `9de7f43` (the test, failing on upstream), `1d06d6d` (the change, `driver-windows-v2-pp.1`) | pi-phone's owner decided on 2026-12-27 that a locked computer can still be read, and then unlocked with Chrome Remote Desktop; upstream refuses all but `status`, `permissions`, `ping` on purpose | Not sent: a choice of pi-phone's, against upstream's design |
| macOS driver version `driver-v7-pp.1` | #1: `c7114a8` | Our build of upstream's driver-v7; the release check wants the hello to say the tag | Not for upstream |
| macOS jobs on `macos-15-intel` | #2: `1a7bca8` | GitHub gave this fork no `macos-15` (arm64) runner on 2026-12-27 ("capacity constraints", twice cancelled after 15 min); the build makes arm64 and x86_64 code either way | Not for upstream |
| The macOS build holds up nothing: in CI only when run by hand (Actions > CI > Run workflow), and `continue-on-error` there and in the macOS release | #8: `180e72c` | GitHub's macOS runners may come late or never for this fork, and there is no Mac to run the driver on yet | Not for upstream |
| This file (was FORK.md) | #3: `eaa65d7` | Our patches and how to take upstream, in one place | Not for upstream |
| Release notes name the upstream tag (the tag without `-pp.<n>`), its commit and the fork's commit | #4: `d4be955` | Each release says what of upstream it is | Not for upstream |
| Weekly upstream check (`.github/workflows/pi-phone-upstream.yml`): one issue "Sync upstream" | #5: `7f673eb` | To hear of upstream's changes; it never merges. Tried by hand on 2026-12-27: nothing new on `main`; from an old commit (`as_of`) it opened issue #6 and updated it on a second run | Not for upstream |

| The Linux driver, `driver-linux/` (`driver-linux-v1`), its workflow (`driver-linux.yml`), its CI job, and the protocol's scenarios shared by every driver (`scripts/conformance.mjs`), run in CI against the Linux and the Windows driver | branch `pp/driver-linux` (PP-693) | Upstream has no Linux driver; pi-phone's owner works mostly on Linux machines | Not sent: upstream may want it, once it has run for a while |

`git log --no-merges upstream/main..main` lists every commit of ours.

## The Linux driver

`driver-linux/` is pi-phone's own driver, in Rust like the Windows one, on the same protocol (`docs/protocol.md`, "Linux").
It is one static file (musl) per architecture, x64 and arm64, built from pure Rust crates: `zbus` for AT-SPI over D-Bus,
`x11rb` for X11, `png`. Wayland is not supported yet.

- **Elements:** AT-SPI over the accessibility bus. A `ref` is the app's bus name and the object's path, the same while it
  lives. Roles are named as on macOS, as the Windows driver names them.
- **Background first:** `press` is the element's own action (or its list's selection); `type` its editable text; a
  pop-up button's or a menu's item is chosen without opening it (`choose`, `menu: "File > Clear"`), and what it would
  open is listed the same way; `scroll` sets the value of the nearest scroll bars; `key` is done through the field with
  the focus (characters, Backspace, Delete, the arrows left and right, Home, End, Ctrl+A) or the element named (Return
  and Space press it). X gives keys only to the window in front, and GTK and Qt take none sent to a window alone, so any
  other key needs `mayDisturb`.
- **`mayDisturb`:** the computer's own mouse and keyboard (XTest), in a pause of the person's input: `click`, a key into
  the window brought to the front for it, a context menu, the wheel where nothing offers a scroll bar, Escape for
  `close_menu`. The pointer and the window in front are put back after.
- **Pictures:** one window through Composite, also while another covers it.
- **Rules as the Windows driver's:** the app in front (`_NET_ACTIVE_WINDOW`, or the focus without a window manager) is
  refused (`in_use`); the surroundings are read before and after; the person's input (XScreenSaver's idle time, the
  driver's own told apart) makes input of the driver's own `busy`; a locked screen (logind's `LockedHint`, a screen saver
  on the session bus) is still read, marked `locked: true`, and never acted on, as the owner decided for Windows too.
- **Its desktop:** started over SSH, it takes `DISPLAY`, `XAUTHORITY` and the buses from the newest program of the same
  user that has a display, so a sandbox's Xvfb with a session bus works as ocu's did.

Tests: `cargo test` (unit), `driver-linux/test/conformance.sh <driver>` (the protocol's scenarios, twice: with the
desktop in the environment and without it), `driver-linux/test/linux.sh <driver>` (a locked screen, a covered window,
Wayland, no desktop, keys in the background, `mayDisturb` without a window manager). Each runs in a desktop of its own
(`driver-linux/test/desktop.sh`: Xvfb, `dbus-run-session`, openbox) on the GTK fixture (`driver-linux/test/fixture.py`),
whose Windows twin is `driver-windows/test/fixture.ps1`.

A release: raise `DRIVER` in `driver-linux/src/wire.rs` (`driver-linux-v2`), tag the same once CI passes on `main`, push
the tag. `driver-linux.yml` builds x64 and arm64 without a cache, checks both, runs the scenarios on both, and publishes
the files with their `.sha256`; then put the tag and the hashes into pi-phone's `CU_DRIVER_TOOL` (`linux-x64`,
`linux-arm64`).

## Taking upstream's changes

A workflow (`.github/workflows/pi-phone-upstream.yml`) looks every Monday, or when run by hand, whether upstream has new
commits or driver tags, and then opens (or updates) one issue "Sync upstream" with the list. It never merges.

1. Merge upstream into a branch, through a pull request:
   - `git fetch upstream --tags && git checkout -b pp/sync-upstream origin/main && git merge upstream/main`, keep our
     patches above where they conflict, push, open a pull request against `main`; or
   - GitHub's **Sync fork** button on the fork's page (only when it says there is no conflict; it merges into `main`
     directly, so look at CI after).
2. When a driver changed, raise our version to the new upstream one plus our patch number: `DRIVER` in
   `driver-windows/src/wire.rs` (`driver-windows-v3-pp.1` after upstream's `driver-windows-v3`), `driverVersion` in
   `driver/wire.swift` (`driver-v8-pp.1`). Same upstream version, only our patches changed: raise `pp.<n>`.
3. Once CI passes on `main`, tag and push: `git tag driver-windows-v3-pp.1 && git push origin refs/tags/driver-windows-v3-pp.1`.
   The workflow builds without a cache, checks that the driver says that version, and publishes a pre-release with the file,
   its `.sha256`, and notes naming the upstream tag it is built from (the tag without `-pp.<n>`) and its commit.
4. In pi-phone, put the new tag and the SHA-256 the release shows into `CU_DRIVER_TOOL` (`src/server/machine-tools.ts`),
   raise its `version` (the set, `pp.2`), and update the patch table here.

## Releases

| Tag | Upstream tag | SHA-256 |
| --- | --- | --- |
| `driver-windows-v2-pp.1` | `driver-windows-v2` | `b4f4d38ad12efa28e3389194c816d8a0d2681e8d6fb23296113938d98f177d99` |
| `driver-v7-pp.1` | `driver-v7` | `de58d07a310fa1a145310f858c66f062e2967fbcfb5db9eebcf3443d510ac999` |
| `driver-linux-v1` | none: pi-phone's own | x64 `8bad6e31ddeed93d1c42d099b34438378b337418e65d385fae5a976b0d591ddc`, arm64 `c4850ef7868b35482036666559ed33bfd70bb2e07c7f850e6f2c0057d3db5102` |
