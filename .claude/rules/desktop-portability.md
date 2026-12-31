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
  Windows has drive letters, backslashes and `\\server\share`. A drive letter can
  be a network share too: ask `mapped_drive_group` in `settings.rs`. Paths in the
  database and the API use `/` everywhere.
- **File names.** Windows forbids `\ / : * ? " < > |`, line breaks, a dot or
  space at the end, and names such as `CON`. Pass titles through `sanitize` and
  `folder_name` in `reorganize.rs`.
- **Upper and lower case.** macOS and Windows usually ignore it in file names;
  Linux does not. "The target exists" can mean the source itself, so ask
  `is_same_path` in `swarm-media/src/roots.rs` before calling it a duplicate.
- **Whole drives.** A media folder can be `D:\` or a mounted disk. Every walk
  must skip `is_system_folder`: some of those folders cannot be read.
- **Text.** Files arrive with Windows line endings, a byte order mark, UTF-16 or
  Windows-1252. Read them with `swarm_core::text::decode`, not
  `read_to_string`.
- **`PATH`.** Read it with `std::env::split_paths` and write it with
  `std::env::join_paths`. The separator is `;` on Windows, and `:` is part of
  every drive letter.
- **Starting programs.** Run FFmpeg and FFprobe through `media_command` in
  `crates/swarm-media/src/probe.rs`, which finds them on each system and opens
  no console window on Windows. For any other program, handle the `.exe` name
  and the console window yourself, as `cli_command` in `ai.rs` does. npm installs
  `.cmd` files, which refuse arguments with line breaks: send text through stdin
  or a file. Do not rely on `sh`, `zsh`, `open` or `/usr/bin` outside a branch
  for that system.
- **Files in use.** Windows refuses to move, replace or delete an open file.
  Close it first, and retry where another process may still hold it, as
  `server_move/journal.rs` and `remove_session_dir` in `transcode.rs` do.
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

You will usually have one of the three systems. CI has the others: `test-rust`
runs every Rust test on Linux, and `test-server` in `release.yml` runs the
server's tests on Windows, and on macOS when the server changed. No installer is
built, for `main` or for an `ai-main` beta, until all of them pass. New tests are
picked up by themselves.

- Look at each system's result when you open a pull request.
- A test must run on all three. Put `#[cfg(unix)]` or `#[cfg(windows)]` only on
  what the system forces, not on a test that is merely easier to write for one.
- Under `cargo test` on Windows, `PATH` can be longer than `cmd.exe` can search
  (8,191 characters), so a stand-in `.cmd` must name the programs it runs by
  full path.
- CI tests the code, not the installer. Nobody has opened the packaged app on
  Windows or Linux unless you or a person did.

When you report the work, say which systems you tested, which you only reasoned
about, and any that still behave differently. Do not say it works on a system
that neither you nor CI ran it on.
