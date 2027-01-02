# The client↔server contract

Transport-agnostic. Fire TV reaches most of this over QUIC (`PeerRequest`/`PeerResponseHeader`
JSON-over-stream, `clients/tv-android/core/.../peer/Contracts.kt`) via its loopback proxy;
Roku and any future HTTP-only client reach the **identical** path/payload shape over plain
HTTP(S) through `apps/server/src/http_media.rs`, whose whole reason to exist is "same
protocol, different envelope" (`resolve_for_client` and the QUIC dispatch's
`resolve_for_transport` both funnel into the same `MediaService`). Read this file, then
read whichever of the two transport docs matches your platform's capability
(`crates/swarm-p2p` for QUIC, `apps/server/src/http_media.rs` for HTTP) — don't re-derive
either from scratch.

Everything below is keyed by **path**, not by transport. `{base}` = the loopback proxy URL
prefix on Fire TV, or `http://{home address}:8546` or, away from home, `https://{public IPv4}:{port}` on Roku.

## Rendezvous (STUN) REST — `apps/stun-server`, always plain HTTPS + JSON

| Method | Path | Auth | Purpose |
|---|---|---|---|
| POST | `/api/v1/devices/register` | none | First-time device registration with a join code → `access_token` |
| POST | `/api/v1/activations` | optional bearer | Start an activation (device shows a code, owner approves) |
| GET | `/api/v1/activations/{id}` | bearer = poll token | Poll activation status: `pending` / `approved` / `expired` |
| GET | `/api/v1/demo` | none | `200` with `{"available":false}` if the demo is unconfigured or full, and `{"available":true}` when it can accept a join |
| POST | `/api/v1/demo/join` | none | `{"device": DeviceRegistration}` returns `200` with the standard `RegisterDeviceResponse`. The same machine ID refreshes the existing membership and gets a fresh token. |
| POST | `/api/v1/swarms/join` | bearer = access token | Legacy: join by 8-char code. Clients add a server through an activation instead |
| GET | `/api/v1/swarms/{id}/devices` | bearer | One server's approved devices, with `metadata`. A client reads this for each server that approved it; `403` means that server removed it |
| DELETE | `/api/v1/swarms/{id}/devices/{deviceId}` | bearer | Remove a device from one server: the device itself, or the swarm's media server |
| PATCH | `/api/v1/devices/{id}/metadata` | bearer | Publish routing metadata (`http_media_port`, …) |
| POST | `/api/v1/devices/roku-address` | bearer, media server only | `{"address": "ip:port", "ca_pem": "…"}`. The service connects there from outside and, if the server proves itself with a certificate from that authority, lists the address for five minutes. `{}` withdraws it. Answers `{"verified": bool}` |

Demo join errors use the standard `ApiError` shape. The service returns `404 not_found`
when the demo is unconfigured, `429 rate_limited` when the caller exceeds the join limit,
`503 demo_full` when it reaches capacity, and `400` for invalid registration.

**Demo over HTTPS (Roku, no client certificate).** The client makes a random 256-bit secret
(64 lowercase hex), joins with `cert_fingerprint = SHA-256(secret)`, and reads the roster
until the one `server` device has `metadata.http_url` (a bare `https://` origin). It sends
`Authorization: Bearer <secret>` to that address, and never sends the service's
`access_token` there. The secret works only while its hash is on the demo server's synced
roster, so retry a `401` for up to 35 s after joining. Only `/play`, `/stop`, `/stream`,
`/media`, `/hls`, `/catalog/*`, `/art` and `/subtitles` exist on that address; pairing,
likes, problem reports, notifications and `/health` do not. Reading the roster on each
launch keeps the membership alive; `401`/`403` from it means the membership expired.

`SwarmDevice.metadata` is a free-form string map — this is how a server publishes its
reachability (`peer_addr`, and for Roku `http_media_port`, `http_media_proof`, `roku_url` and `roku_ca`) without a schema change. A client should read metadata defensively (missing keys are
normal) and never assume every key a Fire TV expects is present for every device.

**A home server over HTTP (Roku).** The same idea at home. The client starts an activation at
the service with `cert_fingerprint = SHA-256(secret)`. Once somebody has entered the code, it
reads the roster and sends `Authorization: Bearer <secret>` to the server's private home
address, port `metadata.http_media_port`. Over plain HTTP it never sends the secret anywhere else,
and there only after the server proved itself (next paragraph). A
server accepts it while its hash is on the synced roster, so retry a `401` for up to 35 s. A
server without `http_media_port` in its metadata is older than this and needs a second code
from its own `/pair/begin`. The replies of `/pair/begin` carry `server_name` and
`server_fingerprint`, which older servers leave out.

**Is this my server? (Roku, #906.)** The secret works from the whole internet, and on another
network anybody can have the server's home address. So before the client sends the secret over
plain HTTP it posts `{"nonce", "device"}` to `/pair/prove` at that address, without a token:
`nonce` is 64 random hex digits, `F = SHA-256(secret)` in hex, and
`device = SHA-256("swarm-device/1:" + nonce + ":" + F)`. Its own server answers
`{"proof": SHA-256("swarm-server/1:" + nonce + ":" + F)}`. `401` means a server that does not let
this device in (yet), and any other proof a stranger. `404` is a server from before this question.
It still gets the secret at home, but only if this client's server never proved itself, never had
an address away from home and does not list `metadata.http_media_proof`. Otherwise "I am an older
server" is what a stranger would say. Never compare internet addresses instead: Roku often does
not know its own, and a server that is off lists none.

**The same server away from home (Roku, #906).** A roster read by an approved device (never by
a demo TV or the web account) can hold `metadata.roku_url`, a bare `https://<public IPv4>:<port>`
origin, and `metadata.roku_ca`, the PEM of that server's own certificate authority. Only the
service writes them, after it reached the address itself. The client sends the same secret there,
trusts that one authority for it and nothing else, and never turns verification off. Only the
demo address's routes exist there, with `/frame` and `/buzz`; pairing, likes, problem reports,
notifications and `/health` do not. A like is kept on the TV. Every refusal is a bare `401`, and after 20 in a minute the address
is shut out for up to a minute, so wait about 4 s between tries while a new approval arrives.

**From home-only to everywhere (Roku, #906).** A Roku with a token from `/pair/begin` asks
`POST /pair/service` with `{"code": ""}` on the home address: `400` means the server takes one,
`409` that it can't be reached from outside now, `404` that it is older. It then starts an
activation at the service and posts the real code. The server approves it by itself (`204`). The
TV only goes on if the list of whoever approved it names its own server with the `roku_ca` it was
given as `http_ca_pem` when it was paired: a stranger at that address can approve a code too. Once
the server proves that it knows the new secret, the TV saves
it, and at its next launch gives up the old token with `POST /pair/retire` (`204`, or `401` if it
was gone already). Both calls take the home token and exist only on the home network's listener.
A home token is good for one device on the list at a time: a second code replaces the first device.

**401 on any bearer call ⇒ drop the stored token and re-prompt for pairing.** Every client
must treat this the same way — a stale/revoked token is not a retryable error.

## Signaling (WSS) — QUIC-capable clients only

`wss://{stun-host}/api/v1/ws`, one JSON text frame per message, tagged on `"type"`
(`hello`/`hello_ack`/`ping`/`pong`/`presence`/`signal`/`bye`/`error`). An HTTP-only client
(Roku) has **no equivalent** — it never needs a live signaling session because it never
hole-punches. Skip this section entirely for such a platform; it is not a gap to fill in,
it's out of scope by construction. (Roku still reads the roster, see above.)

**Never signal for a server approved on the home network only.** The service never heard of the
pair and answers `not_swarm_mates`, which reads as "this device was refused". `CatalogSession`
skips the hole punch for a server marked `lan_only`, so away from home it is reported offline.
That mark goes once `AwayAccess` has the service's approval as well (#907, "Working away from
home after pairing at home" in `docs/PROTOCOL.md`).

**Candidates in a server's `answer`.** `lan` and `reflexive` addresses are punched. A
`forwarded` one is a port open on the server's router (#711): dial QUIC straight to it, with
the same pinned certificate, **at the same time as punching**, and keep whichever connects
first. Never wait for it to fail before punching, because the server punches for about four
seconds only. It is absent when the router can't open a port or the server is older. The
sequence is in `docs/PROTOCOL.md`; Fire TV's is `PunchConnect.kt`. It leads only to the QUIC
listener, never to the HTTP ports, so it is no use to an HTTP-only client.

The signaling service is shared with strangers on the public demo, so both ends bound it. The
service caps a frame at 64 KiB, ignores then disconnects a session that sends more than 120
frames per 10 s (disconnect at 3x), and holds at most 256 undelivered messages per session
(extra messages are dropped, never queued without limit). A client must likewise bound its own
receive queue (Fire TV keeps the newest 256 and ignores frames over 64 KiB) and, on the demo,
treat only a media server that is not itself as the demo server (`selectDemoServer`).

## Media-server surface — identical path space on both transports

Base examples: Fire TV's loopback proxy (`http://127.0.0.1:{port}/{serverId}{path}`) or
Roku's direct HTTP or HTTPS (`{base}{path}` with `Authorization: Bearer {token}`).

| Method | Path | Notes |
|---|---|---|
| GET | `/catalog/thumbprint` | `{thumbprint, entry_count}` — cheap "has anything changed" check |
| GET | `/catalog/manifest` (or `.gz`) | Full `CatalogManifest` — fall back to non-gz on 404. On HTTP(S) only, plain `/catalog/manifest` also answers `Accept-Encoding: gzip` with `Content-Encoding: gzip` (see below) |
| GET | `/catalog/changes?since={thumbprint}` (or `.gz`) | Long-poll delta: 200 = delta, **204 = quiet timeout**, 404 = unsupported, keep polling with a floor delay |
| POST | `/play/{entry_key}` | Body = `PlaybackPreferences` → `PlaybackPlan` JSON. **The** negotiation call. |
| GET | `/stream/{session_id}/media` | Direct-play bytes, full `Range`/206/`Content-Range` support |
| GET | `/media/{entry_key}` | Direct bytes without a live session (previews, etc.) |
| GET | `/hls/{session_id}/{*rest}` | HLS master + variant playlists + segments — must be a catch-all, nested paths are real (`v0/index.m3u8`, `v0/init.mp4`, `v0/segment_000123.m4s`) |
| GET | `/art/{entry_key}/{kind}?w={px}` | `kind` ∈ poster/cover/season/backdrop/artist. `If-None-Match` → 304. No width param = full-res. |
| GET | `/frame/{entry_key}/{secs}` | A 320 px JPEG of the scene at that second, in 5-second steps, for the preview shown while skipping. Works for direct play and HLS. 404 = no picture (past the end, music, demo server, older server): skip without one. |
| POST | `/stop/{session_id}` | **Must be called on every playback teardown path** — see state-model.md's session discipline |
| GET | `/subtitles/{entry_key}/{filename}` | WebVTT |
| POST | `/errors/report` | Body = `ClientErrorReport` → 204. Queue locally on failure, cap the queue, flush on next successful catalog connect. |
| GET | `/notifications/{device_id}` | Resolved problem-report notifications for this device |
| POST | `/notifications/{device_id}/{id}/dismiss` | Best-effort, fire-and-forget |
| GET | `/buzz?payload={hex}` | Ask Buzz. `payload` is the hex of a `BuzzRequest` JSON; answers `BuzzResponse`, or 204 after `play`. Over HTTP only in servers after 0.4.60 (404 before) |
| POST | `/likes/toggle` | Body = `LikeToggle{device_id, device_name, entry_key, liked}` — idempotent, desired end-state not a toggle-in-place |

**Compressed manifest.** There are two forms, for two kinds of client:
- `/catalog/manifest.gz` is a gzip *file*: `Content-Type: application/gzip`, no
  `Content-Encoding`. The client unpacks it itself (the QUIC clients).
- `/catalog/manifest` over HTTP(S) with `Accept-Encoding: gzip` is the same JSON with
  `Content-Encoding: gzip`, `Vary: Accept-Encoding` and the compressed `Content-Length`,
  which the HTTP library unpacks (Roku's `EnableEncodings`). `gzip;q=0` or no header gets
  the plain body, as does any older server.

**Saved copy.** A client may keep the catalog on disk and show it before asking. Compare
its `thumbprint` with `/catalog/thumbprint` and download only when they differ. Key the
copy by server fingerprint, Kid Mode rules and a format version, and never store the
access token in it. Check field types first, and do not save a manifest that fails. Drop a
copy the app did not get past last time, so a bad one cannot block every launch.

Movie extras carry `extra_type`, `extra_title`, and the owning movie's `parent_entry_key`.
Use the parent key for the detail screen and exclude entries with `extra_type` from movie
shelves. Use each extra's own `entry_key` to play it. A scan can attach a dated sibling folder
such as `Movie - Gag Reel (2020)` when the library has exactly one matching feature alongside
it. These extras have a catalog `relative_path` and may omit `extra_relative_path` because
they live outside the feature's folder.

Catalog entries carry an optional `added_at_ms` (unix millis) — the first-seen
timestamp, stable across rescans and metadata re-scrapes, backfilled from the
file's modified time for libraries indexed before the field existed. Clients
show a newest-first "Recently Added" row from it and hide the row when the
field is missing (older server). It is omitted from the JSON when unknown.

### `PlaybackPreferences` → `PlaybackPlan`

Request:
```json
{
  "capabilities": { "containers": [...], "video_codecs": [...], "audio_codecs": [...],
                     "max_width": N, "max_height": N, "max_bitrate": N, "hdr": bool },
  "start_position_secs": 0,
  "prefer_direct": true,
  "preview": false
}
```
`capabilities.containers` **must include `"hls"`** or the server returns 503 `Unsupported`
— a client that can only play HLS still has to advertise it wants HLS as a fallback
container even if it also wants direct play.

Response, `mode` decides everything downstream:
```json
{ "mode": "direct" | "hls", "path": "/stream/{id}/media" | "/hls/{id}/master.m3u8",
  "max_bitrate": N, "session_id": "...",
  "lyrics": {...}?, "subtitles": [{id, language, label, source, path}] }
```
- `mode = "direct"`: `resume_position_secs` goes into `start_position_secs` on the request
  (server seeks the file); the client plays from position 0 in its own player timeline
  and adds the resume offset back only for the "already watched N%" UI math.
- `mode = "hls"`: the server always starts the HLS stream at `start_position_secs`, so the
  client must track a **position offset** = the resume position, treat the player's own
  timeline as starting at 0, and add the offset back everywhere it reports/displays
  position. Getting this backwards double-applies or drops the resume offset — reproduce
  Fire TV's `resumePositionSecs`/`positionOffsetSecs` split exactly (see state-model.md).

**HLS output format** (`crates/swarm-media/src/transcode.rs`): fMP4/CMAF segments
(`.m4s` + `init.mp4`), **not MPEG-TS**. Copied HEVC video is tagged `hvc1`. `#EXT-X-PLAYLIST-TYPE:EVENT` — the playlist grows
while a live transcode is in progress and gets `#EXT-X-ENDLIST` appended when done; a
client's player must tolerate a growing event playlist, not assume VOD-style completeness
on first fetch. Startup (cold transcode) can take up to ~120s server-side — size any
client-side negotiation timeout comfortably above that (Fire TV uses 135s).

**Session discipline is not optional.** A `session_id` reserves server-side transcode
capacity/bandwidth. Exactly one negotiation in flight at a time per client; every
abandoned/superseded/torn-down session gets an explicit `POST /stop/{session_id}` rather
than left to idle-expire — a client that skips this will eventually see 429
`Bandwidth`/`Capacity` from its own leaked reservations. HTTP-only clients get **no**
cross-cancel protection the way QUIC peers do (`resolve_for_client` passes
`playback_owner = None`) — be extra disciplined about explicit stop calls on that path.

### Retry policy (reproduce exactly — this is tuned against real flaky-Wi-Fi/cold-start behavior)

| Operation | Policy |
|---|---|
| Catalog refresh per server | 3 attempts, ~500ms gap before attempts 2 & 3 |
| `preparePlayback` (`/play`) | 1 retry after evicting/reconnecting the transport |
| `/stop` | 1 retry after eviction |
| `/errors/report` | 2 attempts + eviction, then queue locally (cap ~20, drop oldest) |
| Activation / pairing status poll | every 2s, unbounded until expiry |
| Catalog change-feed long-poll | continuous, ~250ms floor delay between polls |
| Dashboard presence refresh | every 10s |
| Catalog load timeout (whole sequence) | 45s, then report a per-server client error and show a stale/cached result rather than blocking forever |
| Foreground playback negotiation timeout | 135s (server startup cap is ~120s) |
| Preview playback negotiation timeout | 15s (server preview cap is ~10s) |

### Error status → meaning (both transports)

- **429** → `Capacity`/`Bandwidth` exhaustion — not a bug, back off, don't hammer
- **400** → `MissingPreferences` or similar client-side mistake
- **404 on a direct-play or HLS stream mid-playback** → treat as an **expired session**, not a
  generic error: renegotiate a fresh session at the current absolute position rather than
  surfacing a hard error to the user (the server forgets sessions on restart or after several idle minutes).
  If playback is paused, or another app has the sound, wait until it resumes: the fresh
  session starts playing by itself
- **Temporary outage during playback** → retry the stream while the server reconnects. An update
  can restart the server during playback. A temporary 503 can precede the 404 for an expired
  session. Keep this recovery separate from codec fallback and stop when the viewer leaves.
- **anything else 4xx/5xx** → surface as a real error, report via `/errors/report`

## Capability profile

Every client must build a `CapabilityProfile` and merge it with a platform baseline using
**union, never subtraction** semantics: a failed probe degrades to exactly the baseline, it
never removes something a successful probe already established could work. See
state-model.md for the exact merge algorithm (ported field-for-field from
`CapabilityMapping.kt`, unit-tested there — reuse the same test cases for a new platform's
port). `containers` must always include `"hls"`. Clamp advertised resolution to the panel's
actual resolution — never advertise more than the screen can show.

A codec token is `codec[:profile][@level]`, such as `hevc:main10@5.1`. The server reads
only the **first** token for each codec. `@level` is the codec's usual level number for
HEVC too, although scans store ffprobe's raw `level_idc` form (5.1 is `"15.3"`); the
server converts it. `main10` in the token is required for 10-bit sources, and `hdr: true`
for PQ, HLG, Dolby Vision profiles 5 and 7, and Dolby Vision with an HDR10 or HLG
base layer. Otherwise the server converts the video. Older scans could report
SDR or leave HDR unknown when the transfer was missing or misleading. The next
scan checks those HEVC files for Dolby Vision once and saves the result.

## Artwork caching contract (client-side, but the rules are protocol-shaped)

- Cache key = server-id-scoped path + query, **excluding** any transient transport-routing
  detail (a loopback proxy port, a relay session token) — only `entry_key`, `kind`, `?v=`
  (the artwork ETag) and `?w=` (requested width) are part of the identity. Getting this
  wrong either cache-busts on every restart or serves stale art forever.
- TTL = 30 days by default (`AndroidAppSettingsStore.DEFAULT_ARTWORK_CACHE_MINUTES`), and
  the timestamp is only refreshed on a **successful** re-fetch — a cache hit must not slide
  the expiration, and a failed refresh must stay retryable next time.
- `If-None-Match` round-trips to the server's `ETag`; a 304 means "what you cached is still
  correct," not "fetch failed."

## What deliberately has no HTTP equivalent

`/pair/begin` and `/pair/poll` (the HTTP-only pairing flow in `http_media.rs`) have **no**
QUIC equivalent — a QUIC-capable peer authenticates by presenting a cert at the transport
layer and never needs to "pair" over the wire the way a credential-less HTTP device does.
Conversely, Fire TV's raw-NDJSON LAN pairing protocol (`lan.rs`, `pairing_port`) is a
**different, older** protocol that an HTTP-only client should never implement — use
`/pair/begin`/`/pair/poll` instead, discovered via the mDNS TXT key `http_media_port` (or
its TLS counterpart once shipped), not `pair_port`.
