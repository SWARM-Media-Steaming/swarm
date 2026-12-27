---
paths:
  - "apps/server/**"
  - "crates/**"
  - "Cargo.toml"
  - ".github/workflows/release.yml"
  - ".github/workflows/release-media-server.yml"
---

# SWARM Server works on macOS, Windows and Linux

Every release ships SWARM Server for macOS (Apple silicon and Intel), Windows
and Linux. A feature, fix or changed default is not done until it works on all
three. "It works on my Mac" covers one of them.

## Before you write it

Ask what the change does on each system. These are where they differ:

- **Paths.** Build them with `Path::join`, never by gluing strings with `/`.
  Windows has drive letters, backslashes and `\\server\share`. File names that
  SWARM creates must be legal on Windows, so pass titles through the existing
  `sanitize` helpers. macOS and Windows usually ignore case in file names; Linux
  does not.
- **`PATH`.** Read it with `std::env::split_paths` and write it with
  `std::env::join_paths`. The separator is `;` on Windows, and `:` is part of
  every drive letter.
- **Starting programs.** Run FFmpeg and FFprobe through `media_command` in
  `crates/swarm-media/src/probe.rs`, which finds them on each system and opens
  no console window on Windows. For any other program, handle the `.exe` name
  and the console window yourself. Do not rely on `sh`, `zsh`, `open` or
  `/usr/bin` outside a branch for that system.
- **Files in use.** Windows refuses to move, replace or delete an open file.
  Close it first, and retry where another process may still hold it, as
  `server_move/journal.rs` does.
- **Folders.** Get the data folder from `app_data_dir`. Do not hardcode `/tmp`,
  `$HOME` or `~/Library`.
- **Permissions, network shares, start at login, tray and updates** already
  behave differently on each system. Read the existing branches in
  `settings.rs` and `gui.rs` before adding to them.
- **Dependencies.** A new crate or native library must build on all three. If it
  needs a system package, add it to the CI and release workflows too.

## When the systems have to differ

- Prefer one implementation from the standard library or an existing crate. Use
  `cfg` only for what the system forces.
- Give every system an outcome. A `#[cfg(target_os = "macos")]` or
  `#[cfg(unix)]` block needs a matching branch for the rest: a real
  implementation, or a deliberate fallback that tells the user what to do. Never
  let a feature silently do nothing on one system.
- Keep the `cfg` part thin and put the logic in a plain function that takes its
  inputs, like `resolve_media_tool_from`. Then any computer can test every
  system's case.
- In the dashboard, use `desktopPlatform` in `ui/app.js` and the attributes it
  drives, such as `data-macos-only`. Do not show Mac wording or Mac steps to
  Windows and Linux users.

## Checking it

You will usually have one of the three systems. CI fills part of the gap, so
know what it leaves out:

- **Linux** runs the full Rust test suite (`test-rust`).
- **Windows** gets a compile check and only the tests that
  `test-desktop-portability` in `release.yml` names. A new Windows-only test
  never runs until you add it there.
- **macOS** runs no server tests in CI. The release build is the first to
  compile it, so check Mac-only code on a Mac.

A pull request runs the Linux and Windows jobs before the change reaches `main`.
Look at both results when you open one.

When you report the work, say which systems you tested, which you only reasoned
about, and any that still behave differently. Do not say it works on a system
that neither you nor CI ran it on.
