# SWARM for Roku

The Roku app is built with BrighterScript and SceneGraph. It connects to a
SWARM server, at home or away, and provides Movies, Shows, Music, Search, Ask Buzz and
settings. With no saved server it shows a code to enter in SWARM Server, and
**Try the demo server** when the hosted demo is open. Before a change to the
listing or the package, read the
[Roku store rules](../../.claude/rules/roku-store.md). The Fire TV app is the reference for the
layout, artwork, navigation, and playback controls.

The [feature inventory](../../.claude/skills/swarm-client-platform-knowledge/references/feature-inventory.md)
tracks remaining differences. The [TV rules](TV-RULES.md) collect the common
design and hardware lessons for future clients.

## Build

```bash
cd clients/tv-roku
npm ci
npm run build
```

## Deploy to a real device

Enable Developer Mode on the Roku and set a developer password. From the
repository root, sideload the app using the Roku's IP address.

```bash
./scripts/deploy_roku.sh -l 192.168.0.232
```

The script prompts for the developer password if `SWARM_ROKU_PASSWORD` is
unset. The desktop server's Roku HTTP media port defaults to 8546 at home. Away from
home it is HTTPS on 8548, see the
[Roku notes](../../.claude/skills/swarm-client-platform-knowledge/references/platform-notes/roku.md#away-from-home-906).

## Package for the store

`scripts/package_roku.py` signs a release on a real Roku and saves the `.pkg`
file the store takes. See the [listing](../../assets/roku/listing.md#the-package).

## Test without a Roku

`npm test` in `clients/tv-roku` builds the app and runs the navigation,
player, capability profile and H.264 fallback logic in a headless
BrightScript runner.

## Test on Backyard 55

With Developer Mode enabled and the app paired to the desktop server, run
the ECP tests from the repository root.

```bash
python3 clients/tv-roku/tests/device_parity.py --host 192.168.0.232
```

The suite drives the real SWARM channel through Roku's External Control
Protocol. It checks movie and episode playback, both pause flows, hover
preview timing and playback, Continue Watching, Watchlist, genre navigation,
search results and query restoration, Music, Ask Buzz, the Settings tabs, and
Back leaving SWARM from a relaunched library. When the TV is connected to SWARM
Demo it also forgets that server from My Servers and reconnects; otherwise that
case is skipped, so a real pairing is never removed. Playback assertions
sample the device-reported position and require it to advance.

With `SWARM_ROKU_PASSWORD` set in the environment, add `--watch 300` to
sideload source changes automatically and rerun the tests five minutes after
each successful run. The watcher retries failures after 30 seconds and
validates the target's device name and Backyard location before every cycle.
It operates the Roku remote during each run.
