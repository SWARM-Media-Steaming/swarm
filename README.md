# SWARM

A free, secure, strictly peer-to-peer media streaming suite — Plex-like, but your media never touches a cloud. People who own their music and video stream it from their own machines to their own devices, end-to-end encrypted. The hosted STUN server coordinates devices and relays hole-punch signaling only; it cannot see or decrypt media.

Media server owners can [link a SWARM account](docs/guide/managed-platform.md)
to manage servers and remote devices. TVs still pair with a code.

## TL;DR — test the Fire TV client against a local STUN + media server

Everything runs on this one machine; the Fire TV just needs to be on the same Wi-Fi/LAN. No mocks — these are the same real binaries the automated tests spawn as subprocesses, just left running.

**1. Start everything:**
```bash
./scripts/run_now.sh
```
Builds and runs two real processes together: the hosted-style SWARM service and the desktop media-server app (a window should open). The desktop app is the media server; there is no second headless server. Closing its window hides it to the system tray so streaming continues, and the app asks the operating system to keep the computer awake until **Quit SWARM** is selected in the tray menu. `Ctrl+C` stops both development processes together. Some laptops restrict blocking lid-close sleep (for example, based on power or external-display state), so the operating system's hardware policy still applies in those configurations.

**2. Configure the desktop media server:**
In the window `run_now.sh` opened, choose a media folder. With the development SWARM service URL supplied by the script, the desktop app securely creates and owns its swarm automatically. The service remains infrastructure rather than something an ordinary user has to configure.

**3. Install the TV client:**
```bash
./scripts/deploy_fire_tv.sh --debug 192.168.0.148    # use --debug for the local HTTP rendezvous flow above
```
First time only: enable Developer Options on the Fire TV (**Settings → My Fire TV → About**, click the device name row ~7 times), then turn on **ADB debugging** under the new Developer Options entry, and accept the "Allow USB debugging?" prompt on the TV.

On a first-run TV choose **Connect through SWARM**. From an already-connected TV use the settings button, then **Add Server → Show activation code**. The TV displays a short-lived activation code without asking for a service URL.

**4. Approve the TV:**
Open the desktop app's **My Devices** page, enter the activation code, verify the TV name shown, and approve it. The TV detects approval automatically and opens the library. LAN-discovered servers can still be paired directly without using the internet service.

**5. Test it:** on the Fire TV, browse the merged catalog, play a movie, an episode, and a music track, and check movie and show hover previews. The Fire TV should now be listed under **My Devices** in the desktop app.

For normal LAN playback with the installed SWARM Server, use the optimized
APK that `./scripts/deploy_fire_tv.sh <tv-ip>` installs by default. See the
[Fire TV client README](clients/tv-android/README.md#deploy-and-test-on-a-fire-tv).

Already have something running from a previous session? `./scripts/run_now.sh` now self-heals — it kills anything still holding its ports before starting, so you never need to manually hunt down stale processes first.

Full details, env vars, and troubleshooting: [Manual end-to-end testing](#manual-end-to-end-testing-stun--server--real-fire-tv) below.

The apps:

| App | Where | Stack |
|---|---|---|
| **STUN server** (`apps/stun-server`) | hosted (Oracle Cloud free tier, Docker + Caddy on :443) | Rust, Axum, utoipa/Swagger, SQLite |
| **Server app** (`apps/server`) | your macOS/Linux/Windows machine with the media | Tauri (Rust core + web UI), FFmpeg/ffprobe runtime |
| **TV client** (`clients/tv-android`) | Fire TV (first), Amazon Appstore | Kotlin, Compose for TV, Media3/ExoPlayer |
| **Phone and tablet client** (`clients/mobile`) | Android, iPhone and iPad (unpublished) | Kotlin Multiplatform, Compose Multiplatform, Media3 and AVPlayer |

## TL;DR — put the SWARM app on your phone

**Android** (phone or tablet). You need [Android Studio](https://developer.android.com/studio), JDK 17
and a USB cable.

1. On the phone, open **Settings → About phone** and tap **Build number** seven times. Then turn on
   **USB debugging** under **Developer options**.
2. Plug the phone into your computer and accept the prompt on the phone.
3. Build and install the app:
   ```bash
   export ANDROID_HOME="$HOME/Library/Android/sdk" JAVA_HOME=/opt/homebrew/opt/openjdk@17
   cd clients/mobile
   ./gradlew :androidApp:installDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv
   ```
4. Open **SWARM** on the phone and pick your server, or tap **Get a code**. Enter the code it shows in
   SWARM Server on your computer, under **My Devices → Approve a device**.

**iPhone and iPad** (iOS 16 or later). You need an Apple silicon Mac, Xcode 26 or later, JDK 17, Android SDK
Platform 36, [Rust](https://rustup.rs/), an Apple Account (free is fine) and a USB cable.

1. Sign in under **Xcode → Settings → Accounts** and note your ten-character team ID.
2. Plug in the device, tap **Trust**, then turn on **Settings → Privacy & Security → Developer Mode**.
3. Build and install the app:
   ```bash
   export ANDROID_HOME="$HOME/Library/Android/sdk"
   export JAVA_HOME="$(/usr/libexec/java_home -v 17 2>/dev/null || echo /opt/homebrew/opt/openjdk@17)"
   export SWARM_APPLE_TEAM_ID="your team ID" SWARM_RENDEZVOUS_URL=https://stun.swarm-media.tv
   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
   scripts/deploy_ios.sh
   ```
4. Open **SWARM**, allow it to use the local network and pick your server, or tap **Get a code**. Enter the
   code it shows in SWARM Server on your computer, under **My Devices → Approve a device**.

With a free Apple Account the app stops opening after 7 days, so run the script again.

Full steps, updates and fixes: [Install SWARM on a phone](docs/mobile-install/README.md).

## TL;DR — run the automated test suites

Five scripts close the loop at different levels — from no-hardware backend
checks up to real Fire TV UI. Full detail (scenario catalogs, evidence
bundles, device targeting) is in `scripts/tests/TV_TESTING.md`; all are
change-controlled — read `.claude/skills/swarm-e2e-suite-lockdown/` before
editing any of their test logic.

```bash
cargo test --workspace                       # 0. plain Rust unit tests — no server, no hardware
./scripts/run_now.sh                         # 1. start the local media/STUN server (separate terminal — this blocks)

./scripts/tests/full_uat_suite.sh --github-issue   # 2. runs everything below in order, one consolidated report/issue
```

`full_uat_suite.sh` is the one-command entry point: it runs
`media_server_uat_tests.sh` → `tv_e2e_suite.sh` → `tv_uat_suite.sh` in
sequence, captures each one's own evidence, and — only when at least one
test actually failed, and only with `--github-issue` — files a single
GitHub issue with every suite's result (passes and failures both), instead
of each suite filing its own. `--skip-backend`/`--skip-e2e`/`--skip-uat`
narrow the run; `--include-resilience` adds the opt-in disruptive suite;
`--device <x>`/`--all` forward to the two hardware suites. Exit code `0`
only if nothing failed. Each wrapped script also still runs fine standalone
(useful for iterating on one layer):

```bash
./scripts/tests/media_server_uat_tests.sh          # media server backend UAT — no hardware, ~1 sec
./scripts/tests/tv_e2e_suite.sh                    # fast smoke test — no UI navigation, full device fan-out
./scripts/tests/tv_uat_suite.sh --github-issue     # full UAT — real Fire TV UI, ~16 scenarios, files its own issue on FAIL
./scripts/tests/tv_uat_resilience_suite.sh         # opt-in: disruptive transport drop/recovery, kept out of the above by design
```

`run_now.sh` runs in the foreground (`Ctrl+C` stops it) — start it once in
its own terminal/session and leave it running; every suite above only
health-checks the server, none of them start or stop it. Only the backend
suite needs no server and no hardware at all, so run it first on any
backend change.

## How it works

1. Each media server keeps its own list of approved devices (a **swarm** in the code). Servers are independent of one another; a TV can use several and shows them as one library.
2. The TV shows an 8-digit code and the server's owner approves it. The TV registers — submitting its metadata and its self-signed certificate fingerprint — and receives an access token (stored encrypted on-device).
3. A server and its approved devices find each other via STUN presence, exchange hole-punch candidates over WSS signaling, punch, and connect **directly** over QUIC with mutually pinned certificates. The server can also open one port on the home router (on by default, with a switch under Remote access) so devices can connect without punching. No relay exists; media flows only device-to-device.

On the same LAN, STUN is optional: the media server advertises itself over mDNS, the TV client lists it automatically, and a short-lived six-digit code establishes certificate trust the first time. Later LAN connections reuse that persisted trust and go directly over QUIC.
4. Clients merge the catalogs of every server that approved them (keyed on content fingerprints, so the same file on two servers is one entry with two sources) and pick the best source at play time. Direct play when the client can decode the file; otherwise the server transcodes to HLS with an adaptive bitrate ladder.

Full protocol: [docs/PROTOCOL.md](docs/PROTOCOL.md). Whole-system, audience-switching walkthrough (devices, media server, STUN server, LAN, security, technology choices, and the test strategy — toggle **User / Engineer**): [docs/guide/index.html](docs/guide/index.html), open it in a browser. Design lineage: patterns ported from [Batocera Fleet Federation / Batocera.Drone](../batocera-fleet-federation/) (pairing/pinning, transport selection, library delta-sync, transcode sessions); originals of the recovered protocol references are in [docs/reference/](docs/reference/).

## Repo layout

```
crates/swarm-core/         shared contracts (REST/WSS/peer), fingerprint, entry keys — no I/O
crates/swarm-p2p/          QUIC + pinning, identity certs, reflector client, hole punch, router port mapping (PCP, NAT-PMP, UPnP), loopback proxy
crates/swarm-media/        library scan/store/delta-sync, tags, ffprobe, scrapers, HLS transcode
crates/swarm-stun-client/  device-side STUN registration + WSS session
crates/swarm-connect/      signaling + hole punch into one "connect to this device" flow, for server and iOS
crates/swarm-mobile/       the connection code as an iOS library behind a C interface; see its own README
apps/stun-server/          the hosted rendezvous service
apps/server/               Tauri desktop media server
clients/tv-android/        Fire TV client — Gradle multi-module (:core, :app); see its own README
clients/mobile/            Android and iOS phone and tablet apps, share :core with Fire TV; see its own README
openapi/                   generated OpenAPI + generated Kotlin client (CI gate)
deploy/stun-server/        Docker + Compose + Caddy for the hosted STUN server
tests/integration/         docker-composed multi-node + simulated-NAT harness
tests/docs/                guardrails for docs/guide — runs in `cargo test --workspace`
docs/                      PROTOCOL.md, docs/guide/ (interactive system guide), recovered reference implementations
```

## Development

```bash
cargo test --workspace                # Rust workspace tests
cargo run -p stun-server              # run the SWARM rendezvous service locally
cargo run -p swarm-server             # run the desktop media server
cd apps/server && npm install && npm run build  # native desktop package
```

The fingerprint tests pin byte-for-byte compatibility with the original Python `sample-fp-v1` implementation — do not change `fingerprint.rs` without regenerating vectors against `batocera.drone/app/common/fingerprint.py`.

### Running the media server on Windows and Linux

- **Windows 11 (x64)**. Install the Windows setup executable or MSI from [Releases](https://github.com/SWARM-Media-Steaming/swarm/releases). Install FFmpeg 6 or later and ffprobe from the same build, with `libx264` enabled, and put their folder on your user `PATH`. Reopen SWARM after changing `PATH`. If Windows prompts for firewall access, allow SWARM on your private network so TVs on the same LAN can connect.
- **Ubuntu 24.04 (x86-64)**. Install the Debian package from Releases and install FFmpeg with `sudo apt install ffmpeg`. For a NAS, mount the SMB share to a filesystem path accessible to your desktop user and add that folder in SWARM.

On both systems, **Settings → Start SWARM when I sign in** starts the desktop app at user login. SWARM keeps serving after its window is hidden. Use the tray menu or open SWARM again to bring the window back.

### Running the media server as an always-on macOS service

`run_now.sh` is a dev harness — it runs a *debug* build out of `./target`, so
any `cargo build`/`cargo test` in the workspace rebuilds and disturbs the live
server (a playing TV then reports "server has gone offline"). For a machine
that should serve 24/7, install it instead:

```bash
./scripts/install_media_server.sh              # build release .app + LaunchAgent
./scripts/install_media_server.sh --status
./scripts/install_media_server.sh --uninstall
```

This builds `SWARM Server.app` (release), installs it to `~/Applications`
(outside `./target`, so repo builds never touch it), and registers a
LaunchAgent (`~/Library/LaunchAgents/app.swarm.server.plist`) that starts it at
login and relaunches it only if it *crashes* — Quit from the tray menu still
stops it, and `launchctl bootout gui/$UID/app.swarm.server` stops the service.
The library, TV pairings, and settings carry over (same `<app data dir>`). It
is LAN-only; internet access still needs a compiled-in `SWARM_RENDEZVOUS_URL`.

The desktop app persists media, scraper, streaming, transcoding, and AI settings in `<app data dir>/settings.json`. Technical overrides are `SWARM_PEER_BIND`, `SWARM_TRANSFER_BIND` (where [a move from another computer](docs/reference/server-move.md) arrives), `SWARM_RENDEZVOUS_URL` (the public SWARM service, which can also be compiled into a release), `SWARM_MAX_UPLOAD_MBPS`, `SWARM_UPLOAD_RESERVE_PERCENT`, `SWARM_MAX_STREAMS`, `SWARM_FFMPEG_PATH`, `SWARM_FFPROBE_PATH`, `SWARM_TRANSCODING_DISABLED`, `SWARM_VIDEO_ENCODER`, `SWARM_MAX_TRANSCODE_HEIGHT`, and `SWARM_HLS_SEGMENT_SECONDS`.

On macOS and Windows, use **Connect SMB** during setup or under
**Settings → Media roots**. Enter the NAS hostname, share name, and optional
username. Your operating system handles any password prompt. On Windows you
can also pick an existing mapped drive, and **Repair SMB** can reconnect a
share configured by its UNC network path. On Linux, manage share mounts
through the operating system.

TV builds receive the public service address at build time, keeping it out of the living-room UI: `SWARM_RENDEZVOUS_URL=https://swarm.example.com ./gradlew :app:assembleDebug` (or Gradle property `-PswarmRendezvousUrl=...`). On first connection the TV displays an eight-digit, ten-minute activation code; enter that code on the media server's **Swarm** page and approve the device shown. Existing account-created swarms and join codes remain available as a compatibility fallback.

Streaming bandwidth is a server-wide reservation pool. `SWARM_MAX_UPLOAD_MBPS`
(default `10`) is reduced by `SWARM_UPLOAD_RESERVE_PERCENT` (default `90`,
capped at `90`), and the peak rates reserved by every active playback must
fit in the remainder. `SWARM_MAX_STREAMS` defaults to `2`; `SWARM_FFMPEG_PATH`
selects the FFmpeg binary; `SWARM_TRANSCODING_DISABLED=1` disables HLS while
retaining compatible direct play. Example: at the defaults, a 10 Mbps uplink
leaves only a 1 Mbps pool — under the ~1.1 Mbps even the lowest (360p) HLS
rung needs, so raise `SWARM_MAX_UPLOAD_MBPS` to match your real uplink (or
lower `SWARM_UPLOAD_RESERVE_PERCENT`) if transcoded playback should fit.
Direct play (no transcode) has no such floor — it only needs the source
file's own bitrate to fit the pool.
FFmpeg and ffprobe must be installed on the media server. The server searches
`PATH`, the usual Homebrew and MacPorts directories, and WinGet’s executable
links. When either tool is missing or FFmpeg cannot encode, the banner at the
top of SWARM offers **Download FFmpeg**, an install command for the current
platform, and **Check again**. If you change `PATH`, quit and reopen SWARM. Set
`SWARM_FFMPEG_PATH` (and, if it lives elsewhere, `SWARM_FFPROBE_PATH`) to
override. When ffprobe cannot be located, scanned entries carry no codec facts
and transcoded playback silently drops audio.

A transcode only runs when the client genuinely can't play the source: when
the client's codec, resolution, bit depth, HDR, and level all fit, playback
is direct, and on LAN a source the client can decode but whose container or
audio track needs changing is remuxed with `-c:v copy` (no re-encode). The TV
client probes its own decoders (`MediaCodecList`) and display (HDR, panel
resolution) at startup and advertises the result, so an HEVC/4K/HDR-capable
Fire TV receives those sources untouched. When a transcode is unavoidable,
**Details → Transcoding** exposes: the video encoder (`SWARM_VIDEO_ENCODER` =
`auto` \| `hardware` \| `software`; `auto` tries VideoToolbox on macOS,
NVIDIA NVENC on Windows and Linux, or AMD AMF on Windows when available in
FFmpeg and supported by the installed driver. SWARM falls back to `libx264`
if hardware encoding cannot start), a
resolution ceiling (`SWARM_MAX_TRANSCODE_HEIGHT`, `0` = no cap), and the HLS
segment length (`SWARM_HLS_SEGMENT_SECONDS`, default `4`, minimum `2` —
shorter recovers from a stall faster). Multichannel audio the client lists is
copied or transcoded to AC-3 rather than always downmixed to stereo.

Local English subtitle generation is optional under **Details → Local
subtitles**. Enabling it downloads and verifies the official 466 MiB
`small.en` Whisper model on first use, then processes movies and episodes in
durable ten-minute sections. Completed sections survive a real app restart;
the worker also pauses automatically while a client is streaming. Its
always-visible progress panel is at the top of **Media**, and completed WebVTT
tracks appear in the TV player's normal subtitle controls. Source media never
leaves the media server. Building the desktop app requires CMake because
`whisper.cpp` is linked into the native binary; end users do not install a
separate transcription executable.

TV client (`clients/tv-android`, Gradle — see its own README for the full build/test story and what's deliberately not built yet):

```bash
export JAVA_HOME=/opt/homebrew/opt/openjdk@17
cd clients/tv-android
./gradlew :core:test          # wire contracts + STUN client + catalog merger — JDK only
./gradlew :app:assembleDebug  # full APK; needs local.properties -> an Android SDK
```

Phone and tablet apps ([build notes](clients/mobile/README.md) and [install guide](docs/mobile-install/README.md)).

Android with JDK 17 and Android SDK 36

```bash
cd clients/mobile
./gradlew :shared:testDebugUnitTest :androidApp:testDebugUnitTest
./gradlew :androidApp:assembleDebug
```

iPhone and iPad from the repository root on an Apple silicon Mac with Xcode 26 or later,
JDK 17, Android SDK 36 and both Rust iOS targets. Set `SWARM_APPLE_TEAM_ID` for
a connected device. The simulator runs without an Apple account.

```sh
scripts/deploy_ios.sh
scripts/deploy_ios.sh --simulator
```

Set `SWARM_RENDEZVOUS_URL=https://stun.swarm-media.tv` before building for the
demo and remote access. At home, select the server and enter the app's eight
digits under **My Devices** on the computer.

## Manual end-to-end testing (STUN + server + real Fire TV)

Two scripts in `scripts/` drive the full stack for hands-on testing — no
mocks, the same real binaries every automated test spawns as subprocesses
(see `.claude/skills/swarm-interop-test/`), just left running so you can
point a browser or a real device at them.

**1. Start the STUN server + media server(s):**
```bash
./scripts/run_now.sh
```
Builds and runs two real processes together: `swarm-stun-server` and the
Tauri desktop media server (`swarm-server-app`). The desktop process owns
both the UI and `ServerCore`; hiding the window does not stop streaming. Both
are bound to `0.0.0.0` (not just loopback) so a real device on your LAN
can reach them. Prints two SWARM service URLs — use the **LAN** one (e.g.
`http://192.168.x.x:8080`), not `127.0.0.1`, for anything other than a
browser on this same machine. If the LAN IP printed looks wrong, this
machine likely has a VPN active; see `.claude/skills/swarm-local-testing/`
for why and how the script already works around it.

In the GUI window the script opened, choose a media folder. The app
automatically creates and manages its own swarm because `run_now.sh` supplied
the rendezvous URL. On the TV choose **Connect through SWARM** on first run, or
**Add Server → Show Code** from an existing dashboard, then enter the displayed
short-lived code on the desktop app's **Swarm** page. The TV returns to its
existing dashboard if that flow is cancelled or the code request fails.

**2. Install the TV client on a real Fire TV:**
```bash
./scripts/deploy_fire_tv.sh                  # scans the LAN for Fire TVs and prompts which to deploy to
./scripts/deploy_fire_tv.sh 192.168.0.148    # or target an IP directly — Settings -> My Fire TV -> About -> Network
```
First time: enable Developer Options on the TV (**Settings → My Fire TV →
About**, click the device name row ~7 times), then turn on **ADB
debugging** under the new **Developer Options** entry, and accept the
one-time "Allow USB debugging?" prompt on the TV screen when it appears.

With no IP argument and no single device already in `adb devices`,
`deploy_fire_tv.sh` scans this Mac's LAN for hosts with adb's port open and
manufacturer `Amazon`, lists each as `name | ip`, and prompts for which one
(or all of them) to deploy to. It builds the optimized `uat` APK by default,
installs it in place via ADB, applies its baseline profile, and polls for
up to 16 seconds after launch for crashes. Add `-f` to tail logcat afterward
for a single target. Approve a new TV's activation code in the desktop app
to save its pairing.

Use `--debug` when the TV needs to reach the local plain HTTP or WS rendezvous
service started by `run_now.sh`. For playback and performance checks with a
saved LAN pairing, use the optimized APK against the installed media server.

## Releases and self-update

Every push to `main` runs the [CI workflow](.github/workflows/release.yml). When
the server, Fire TV, phone and tablet, and Roku tests pass, it publishes one GitHub release with
notes listing what changed, the signed Fire TV app (`.apk`), and the Roku package
(`.zip`, for a Roku in developer mode). A failed run is retried once.

- `server-v<version>`: the server, a shared dependency, or its release tooling
  changed since the last server release. It adds the installers below and becomes
  GitHub's latest release, which installed servers update from.
- `apps-v<version>`: only the TV apps. It is never marked latest.

Pushes to `ai-main` publish server betas. Server releases include:

- **Windows x64** — setup executable and MSI
- **Linux x86-64** — Debian package, AppImage, and RPM
- **macOS** — disk images for Apple Silicon and Intel

GitHub publishes the release after all four builds are ready and the updater
manifest contains their package signatures. SWARM checks the latest release
at startup and every six hours. In **Notify me** mode, **Upgrade** appears
above every tab. It downloads the signed update and restarts SWARM when
playback and transcoding are idle. Stable installations check Stable releases.
Beta installations also check for newer Beta releases. **Settings → Software
update → Check now** lists recent Stable and Beta versions for manual selection.

In **Automatically** mode, the banner appears after the update is staged.
On macOS and Linux the new version takes effect at the next restart. On
Windows, use **Quit SWARM** in the system tray to apply the downloaded update
when idle, then open SWARM again. Tauri uses the package matching the
installation (NSIS or MSI on Windows, AppImage, DEB or RPM on Linux). DEB and
RPM updates need package-manager privileges and can also be installed with
the system package manager. Fire TV client updates arrive through the Amazon
Appstore.

The macOS release workflow signs and notarizes the application when Apple
Developer ID signing is configured.

One-time setup: `scripts/ci/generate-signing-material.sh` generates the macOS
certificate, the server updater keypair, and the Android upload keystore, and
sets the repository secrets.

Publishing a Fire TV update to the Appstore remains an operator step. Download
the `.apk` from the newest GitHub release: one signed file for every Fire TV.
Upload it as a new release in the Amazon Developer Console, select the Fire
TV devices, and submit it for review. The listing's privacy policy is
`https://swarm-media.tv/privacy/`. Once Amazon approves the release, the Appstore
delivers it to installed Fire TVs.

Use this Amazon submission testing note once the hosted demo is available.

> SWARM plays media from the user's own computer. For review, choose *Try the demo server* on the first screen. No account is needed.

The Android app is built and tested by the same workflow, but not
published with a release. Its [README](clients/mobile/README.md#publish-on-google-play)
has the Google Play steps and draft listing.

To submit the Roku app, first confirm the hosted demo serves Roku
([demo runbook](deploy/demo/README.md#roku-https)) and test it on a real Roku on
a different network. Then:

1. Run `npm ci && npm run build` in `clients/tv-roku`.
2. Sideload it with `./scripts/deploy_roku.sh <roku-ip>`, then package the
   channel from the Roku developer installer (**Packager**) to get the signed
   `.pkg`.
3. In the Roku Developer Dashboard, upload the package to the SWARM channel,
   complete the listing and submit it for certification with the same testing
   note:

> SWARM plays media from the user's own computer. For review, choose *Try the demo server* on the first screen. No account is needed.

## Roadmap

Phases 0–6 with exit criteria are tracked in the project plan: contracts → STUN MVP → server library + LAN direct play → TV client MVP → cross-network hole punch → transcode/ABR → polish + Appstore submission. Direct/punched QUIC playback and upload-budgeted HLS negotiation are implemented; real-device throughput/decoder validation and product-level server bandwidth controls remain before Appstore submission.
