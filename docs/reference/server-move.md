# Moving a media server to another computer

**Settings → Backup** moves a server to another computer on the
same network without a backup file. The *source* runs the server now; the
*destination* takes over as the same server. Media files are never copied.

| Part | Where |
| --- | --- |
| Moving (library) | `apps/server/src/server_move/` |
| Commands, restart and the running app | `apps/server/src/gui_move.rs` |
| Screens | `apps/server/ui/move.js`, `#moveView` in `index.html` |
| Same-account check | `POST /api/v1/desktop-auth/move-proof` in `apps/stun-server` |

## Connection

The destination listens on TCP 8548 (`SWARM_TRANSFER_BIND` overrides it; another
port is used when it is taken) only while its receive screen shows a code, only
for LAN addresses, and until the first of: a correct code, five wrong ones, ten
minutes, Cancel, or the window closing. It announces itself as
`_swarm-transfer._tcp.local.`.

Do not design a protocol here. The code goes through SPAKE2 (the
[`spake2`](https://docs.rs/spake2) crate), and the resulting key is the
pre-shared key of a [Noise](https://noiseprotocol.org/noise.html)
`NNpsk0_25519_ChaChaPoly_SHA256` session. Recorded traffic gives nothing to
check guesses of the code against. The source proves the code first.

Both computers then ask the SWARM service whether they use one account. Each
sends its own sign-in and an id derived from the connection; the service
answers `waiting`, `matched` or `mismatched`. Neither has to believe the other,
and neither sends the other its account token. Nothing else in a move goes
through the service.

Never log codes, tokens or keys. `Code` has no `Display`, and its `Debug` is
redacted.

## What is copied

| Copied | Left behind |
| --- | --- |
| Library and state databases, as consistent snapshots | Movies, shows and music |
| Settings, API keys, secrets, swarm link | Share passwords (removed even from a share address somebody typed one into), a router port forwarded by hand (the router still sends it to the old computer) |
| Server certificate and key, HTTP certificate authority | The account sign-in; the destination keeps its own |
| Artwork, Whisper models, downloaded subtitles | Logs, transcodes, migration leftovers |

Stored paths are rewritten by the same code as a backup import
(`backup::prepare_replacement`), drive letters and separators included. Files
stream through in 60 KB pieces, so memory use does not grow with the library.

## The switch

| Step | Source | Destination |
| --- | --- | --- |
| Copying | Serves; scans and background work wait | Receives into `<data dir>.move-in/incoming` and verifies |
| Folders | Serves | The user picks a folder for each media folder |
| 1 | Writes `move-peer.json`, stops serving, sends what changed since | Stops its own server, if any |
| 2 | Waits | Builds `<data dir>.move-in/ready`, writes `state.json` (*prepared*) |
| 3 | Writes `move-out.json` (*handing over*), then says so | Waits |
| 4 | Waits | Records *committed*, then says so |
| 5 | Records *moved* and restarts, with its server off | Restarts and installs `ready` before anything opens |

Up to step 3 any failure leaves the source serving and the destination
unchanged. `move-out.json` on the source and `state.json` on the destination
each keep that computer's server from starting (`journal::blocks_start`), so
neither can come back by itself once the other may be running:

- Lost connection or power at step 3 or 4: both stay off and ask the user. A
  choice of "this computer" is refused while the other one answers as that
  server on the network.
- Failure after *committed*: installing is safe to repeat and is tried again at
  the next start.

From step 1 on both computers may hold a copy of the server, and one that is
off, asleep or out of reach cannot be told which one the user went with. Each
therefore keeps `move-peer.json`, and asks on the network whether the other
computer is running the server:

- before its own starts (`gui_move::refuse_to_start`). If so it stays off and
  leaves the choice to the user;
- every minute while its own runs (`gui_move::give_way`), because both may
  start at once or one may wake from sleep. If both run, the one the user chose
  last (`claimed_at_ms`, which a server adds to its LAN `info` answer) keeps
  running and the other stops.

`install_replacement` sets the destination's old data directory aside as
`<data dir>.pre-restore-…` by renaming it. When that held a server,
`moved-in.json` remembers it and Settings offers the way back.

## Why a move does not retire the source

`backup::retire_server` is for a copy that will not be used again. It deletes
the source's device token (`stun-token`), the swarm's owner claim
(`managed-swarm-claim`) and its platform registration (`platform-link`), and
`retire_server_offline` also clears the swarm link, managed identity and
dependents from `server-state.sqlite`. None of that can be undone without the
backup file. After a move the source must be able to take over again, so it
only gets `move-out.json`, and **Start this server again** turns that into
`move-peer.json`.

## Testing

- `cargo test -p swarm-server --lib server_move`: two computers with a wire
  between them that the tests record, corrupt and cut, and a computer that
  loses power at every step of the switch. `SWARM_MOVE_TEST_MB=1024` runs the
  memory test at full size.
- `cargo test -p swarm-server --bin swarm-server-app server_move`: the app's
  commands, on two isolated apps.
- `npm test` in `apps/server/ui/test`: the screens.
- `apps/stun-server/tests/e2e.rs`: the same-account check.

Real hardware still matters for discovery, firewalls, share prompts and playback
on paired TVs after a move between operating systems.
