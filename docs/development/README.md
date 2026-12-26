# Development guide

How to run, change and test SWARM on one computer. Run every command from the main folder of this
repository.

## Run everything on your computer

```bash
scripts/run_now.sh
```

This starts a local SWARM service and the SWARM Server app, and keeps going until you press `Ctrl+C`. It
closes anything left over from an earlier run first. In the window that opens, choose a media folder.

SWARM Server asks you to sign in with a SWARM account. To skip that in this development build, run
`SWARM_ACCOUNT_GATE=off scripts/run_now.sh`.

It prints two addresses. Other devices need the **LAN** one, such as `http://192.168.x.x:8080`. If that
address looks wrong, a VPN is the usual reason.

This is a development build that changes whenever you build the code. For everyday use, install
[SWARM Server](../media-server/README.md) instead.

## Install on a Fire TV

1. On the TV, open **Settings → My Fire TV → About** and select the device name about seven times. Then turn
   on **ADB debugging** in the new **Developer Options**.
2. Install the app, and accept the prompt on the TV:

   ```bash
   export SWARM_RENDEZVOUS_URL=https://stun.swarm-media.tv
   scripts/deploy_fire_tv.sh
   ```

   It finds your TVs and asks which one. You can also add the TV's address, as in
   `scripts/deploy_fire_tv.sh 192.168.0.148`.

   To use the local service from `run_now.sh` instead, leave out the `export` line and add `--debug`.

3. On the TV, pick your server, or choose **Connect through SWARM**. Enter the code it shows in SWARM Server
   under **My Devices**.

The address is on the TV under **Settings → My Fire TV → About → Network**. The script installs over the
existing app, so the TV stays connected, then checks that the app keeps running. Add `-f` to follow its log.

Use the normal build to judge speed and playback. The `--debug` build is slower.

For phones, see the [phone install guide](../mobile-install/README.md). For Roku, see the
[Roku guide](../../clients/tv-roku/README.md).

## Build and test

| Part | Command |
|---|---|
| All Rust code | `cargo test --workspace` |
| SWARM service | `cargo run -p stun-server` |
| SWARM Server | `cargo run -p swarm-server` |
| SWARM Server package | `cd apps/server && npm install && npm run build` |
| Fire TV app | [Fire TV notes](../../clients/tv-android/README.md#build) |
| Phone and tablet apps | [Phone and tablet notes](../../clients/mobile/README.md#build-and-test) |
| Roku app | [Roku guide](../../clients/tv-roku/README.md#build) |

Building SWARM Server needs CMake. The Android builds need JDK 17.

Do not change `fingerprint.rs` without regenerating its test values. It has to match the original Python
version byte for byte.

### Test on a real Fire TV

Start `scripts/run_now.sh` in one terminal and leave it running. In another, run everything and file an issue if something
fails:

```bash
scripts/tests/full_uat_suite.sh --github-issue
```

`scripts/tests/media_server_uat_tests.sh` tests only the server and needs no TV.

The options and each suite are in [Fire TV testing](../../scripts/tests/TV_TESTING.md). Do not change what
these suites test without permission.

## How it works

1. Each server keeps its own list of approved devices. An app can use several servers and shows them as one
   library.
2. At home, the app finds the server on the network. The owner approves it once with an 8-digit code, and
   both sides remember each other's certificate.
3. Away from home, the SWARM service introduces the two. They then connect directly, through a port on the
   router or by hole punching. There is no relay, so some networks block it.
4. The app plays the original file when it can. Otherwise the server converts it.

The details are in the [protocol](../PROTOCOL.md) and the [system guide](../guide/README.md).

## What is where

| Folder | What it is | Built with |
|---|---|---|
| `apps/server` | SWARM Server, the desktop app | Rust, Tauri, FFmpeg |
| `apps/stun-server` | The online SWARM service | Rust, Axum |
| `clients/tv-android` | Fire TV app | Kotlin, Compose for TV |
| `clients/tv-roku` | Roku app | BrighterScript |
| `clients/mobile` | Android, iPhone and iPad apps | Kotlin and Compose Multiplatform |
| `crates/swarm-core` | Shared data types and file fingerprints | Rust |
| `crates/swarm-p2p` | Encrypted connections, hole punching and router setup | Rust |
| `crates/swarm-connect` | Connects two devices, for the server and iOS | Rust |
| `crates/swarm-stun-client` | Talks to the SWARM service | Rust |
| `crates/swarm-media` | Library scanning, artwork and video conversion | Rust |
| `crates/swarm-mobile` | The connection code as an [iOS library](../../crates/swarm-mobile/README.md) | Rust |
| `openapi` | The service's API description and generated Kotlin client | |
| `deploy` | [Hosting, the website and the demo server](../../deploy/README.md) | |
| `tests` | [Network tests](../../tests/integration/README.md) and checks on the system guide | |
| `docs/reference` | Design notes, and the original code some parts came from | |
