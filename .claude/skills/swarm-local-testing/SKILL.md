---
name: swarm-local-testing
description: Use when manually testing SWARM on a real Fire TV with the installed media server or run_now.sh. Covers GUI-owned server lifecycle, managed activation, LAN pairing, build variants, deployment, logs, and network policy.
---

# Running SWARM locally on a real TV

For manual playback, hover previews, or performance checks, use the installed
SWARM Server and the TV's saved LAN pairing. A new TV can pair directly with
the installed server. Use `./scripts/run_now.sh` for the local rendezvous
development stack or suites that require ephemeral test pairing. It starts
two products:

- the internet-style SWARM rendezvous service locally; and
- one native media-server GUI, whose `ServerCore` is the media server.

There is no separate headless `swarm-serverd`. Starting a second media server
causes duplicate LAN discovery entries and tests the wrong product lifecycle.
Closing the GUI window hides it to the tray; **Quit SWARM** stops it. Ctrl+C in
the `run_now.sh` terminal stops both processes and frees their TCP/UDP ports.

```bash
./scripts/run_now.sh
```

The script passes `SWARM_RENDEZVOUS_URL` to the GUI. In a debug build the
SWARM account sign-in uses it too; a release build always signs in at
`https://stun.swarm-media.tv` and ignores the override. A debug build can skip
sign-in entirely with `SWARM_ACCOUNT_GATE=off`. Signing out (or the account
being disabled) stops the server at once; sign in again to resume it. The media server creates
and owns its managed swarm automatically. `.run/` stores local rendezvous
SQLite state only; GUI settings, identity, library data, and media roots live
in the platform app-data directory and intentionally survive script restarts.

## Connect a TV

Managed activation is the normal remote-network flow:

1. Open SWARM on the TV. With no server yet, the first screen shows a code. To
   add one more, choose **Add another server**.
2. Open the media server's **My Devices** tab.
3. Enter the TV's code and approve it, or use **Add a device** on the account page. A new code replaces one that runs out.
4. The client stores the connection and opens the library.

Each server approves the TV separately. To use two, repeat this with the
second; both appear under **My Servers** and their libraries are shown as one.

The SWARM service transports activation and rendezvous, but users should not
need to know the implementation term STUN. The legacy account/swarm/join-code
web UI remains a compatibility fallback, not the first-run path.

The TV shows no list of servers to add. When the SWARM service can't be reached,
a server on the same network gives the code instead, for itself only; enter it on
the same My Devices page, or on the account page while that server is online. With neither, the TV offers **Enter IP address**. To see
these, build with `-PswarmRendezvousUrl=https://stun.invalid`.

LAN transport takes precedence when the same server is also available through
SWARM, and does not require the internet rendezvous service after trust is
established.

Debug and optimized `uat` APKs expose a **Testing** tab in TV Settings. Its explicit toggle enables
a non-persistent 10-minute session, shows a red banner on every screen, and
uses visible code `00000000`. For manual use, choose **Enter IP address** on the
TV, then enter that code in the desktop UI. `tv_e2e_suite.sh` uses the safer unattended path: an
authorized-adb launch extra plus a random host-only control token auto-approves
an isolated testing certificate. Turning the mode off removes the connection;
startup destroys any leftover testing key, and the server grant independently
expires. This capability is not available in release builds.

## LAN URL and VPN diagnosis

The script prints local and LAN SWARM-service URLs. `127.0.0.1` on a TV means
the TV itself; use the printed LAN address from another device. A full-tunnel
VPN can make a routing probe select a `utun` address, so the script prefers
physical interfaces (`en0`, `en1`, `eth0`). If it still selects the wrong one,
inspect `ifconfig`/the default route and prove reachability from another LAN
device rather than trusting a plausible IP.

```bash
curl -s -o /dev/null -w "%{http_code}\n" http://<LAN_IP>:8080/health
```

## Real Fire TV deployment and logs

Use `./scripts/deploy_fire_tv.sh [ip] [-f]` to build, install the correct ABI
split, force-stop the old app, launch the fully qualified activity, and poll
for a delayed crash. With no `ip` and no single device already in
`adb devices`, it scans the LAN for Amazon Fire TVs (port 5555), lists each
as `name | ip`, and prompts for which one (or all) to deploy to. Use
`./scripts/tv_logs.sh [ip]` for a live filtered log or `-d` for a one-time
dump. The TV needs ADB debugging enabled and its one-time authorization
prompt accepted.

Deployment defaults to the optimized `uat` APK. Use `--debug` when the TV
must contact a plain HTTP or WS development endpoint on another machine.
The optimized and release APKs allow HTTP to `127.0.0.1` for the on-device
media proxy. See the playback checks in `swarm-real-device-debugging` after
changes to the build or networking policy.

For launcher-icon work, assemble and install the APK: Fire TV masks/crops icons
differently from a desktop image viewer. For long playback tests, confirm the
screensaver stays suppressed while video or music is actively playing and is
allowed again after pause/close.

## Useful overrides

- `SWARM_STUN_PORT` (default `8080`): local rendezvous HTTP port.
- `SWARM_GUI_PEER_PORT` (default `8544`): GUI media-server QUIC port.
- `SWARM_RUN_DIR` (default `.run`): local rendezvous state directory.
- `RUST_LOG` (default `info`): raise to `debug` for signaling/punch issues.

Do not use the removed `SWARM_PEER_PORT`, `SWARM_MEDIA_ROOT`,
`SWARM_STUN_CODE`, or headless startup flow with `run_now.sh`; choose roots and
pair clients in the GUI.
