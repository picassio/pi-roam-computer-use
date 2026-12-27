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

`git log --no-merges upstream/main..main` lists every commit of ours.

Linux has no driver yet: PP-693 adds `driver-linux` (Rust, AT-SPI and X11) on the same protocol, with its workflow and
`driver-linux-v<n>` tags.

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
