# SWARM Protocol Specification (v1)

Three planes. The STUN server coordinates; media never touches it.

| Plane | Transport | Parties | Defined in |
|---|---|---|---|
| Control/REST | HTTPS :443 | browser + devices ↔ STUN | `swarm-core::rest` |
| Signaling/presence | WSS :443 `/api/v1/ws` | devices ↔ STUN | `swarm-core::signal` |
| Media | QUIC over hole-punched UDP | device ↔ device | `swarm-core::peer` |
| Media for Roku | HTTP at home, HTTPS away | Roku → media server | `apps/server/src/http_media.rs`, `roku_https.rs` |

## Servers, devices and swarms

Media servers are independent. One server can serve many devices, one device can use many servers, and servers never connect to or trust one another.

A *swarm* is one server's list of approved devices. The server creates it, and each device the server approves is added to it; approval on one server says nothing about any other. A device that uses several servers is therefore in several swarms at once, and presents their libraries as one. Users never see or choose between swarms: a TV shows **My Servers**, and the desktop app shows **My Devices**. "SWARM" refers to the network as a whole.

Either side can end it. `DELETE /api/v1/swarms/{id}/devices/{device_id}` is open to the device itself, to the swarm's media server, and to the signed-in owner of the swarm. It affects that server only. Whatever else happens to a server (its lease expiring, its account being removed, a device signing out of one account), a device keeps its access to every other server that approved it.

## Identity & trust

- **User session** — cookie session against the STUN web UI/API (Argon2id, opaque DB-backed, sliding expiry).
- **Device access_token** — opaque 256-bit bearer issued when an 8-digit, single-use, ~15-minute, swarm-scoped join code is redeemed at `POST /api/v1/devices/register`. Stored hashed server-side (revocation = delete row); stored encrypted on-device (OS keychain / Android Keystore).
- **Device certificate** — self-signed, generated on first run, key never leaves the device. Its SHA-256 fingerprint is submitted at registration (the TOFU moment) and re-confirmed inside `signal` offers/answers. Peer authorization = *shares ≥1 swarm AND presented cert's fingerprint matches the pinned roster entry*, enforced at QUIC accept. A media server authorizes only client devices this way, never another server it shares a swarm with, and closes a device's connections once it is no longer approved. No CA, no hostname verification.

### Public demo swarm

A deployment can open one media-server-owned swarm to anyone, so app reviewers and new users can try a TV app without a server of their own. It is off unless the service has `SWARM_DEMO_SWARM_ID` set to that swarm's id. Neither call needs authentication.

- `GET /api/v1/demo` returns `{ "available": true | false }` and is always `200`. It is `false` when the demo is off, its swarm has not been created yet, or it is at its member cap.
- `POST /api/v1/demo/join` accepts `{ "device": DeviceRegistration }` using the same registration as activation. The device type must be `client` or `both`. Success returns `200` with the usual `RegisterDeviceResponse` containing `access_token`, `device_id` and `swarm`. The TV continues with its normal post-activation flow.

| Status | `code` | When |
|---|---|---|
| `404` | `not_found` | The demo is off or its swarm does not exist |
| `429` | `rate_limited` | Too many joins from this address (30 per hour) |
| `503` | `demo_full` | The swarm holds `SWARM_DEMO_MAX_MEMBERS` demo members (default 500) |
| `400` | `bad_request`, `invalid_fingerprint`, `invalid_device_type`, `invalid_machine_id` or another registration error | The request is invalid or the matching record is protected |

A repeat join with the same `machine_id` refreshes one demo membership even at capacity. The new token replaces the old one. Anyone can supply a machine ID, so a join can refresh only a demo device with no private memberships, other swarm memberships or server ownership. It cannot change a private TV's token or pinned certificate.

A demo token grants no account access. The TV can list itself and the configured demo server, signal that server and leave the demo. Other swarms refuse the token. To add a private server, use a separate device record.

- `POST /api/v1/activations` returns `401` for a demo token. The TV retries without the token and uses the new credentials after approval.
- `POST /api/v1/swarms/join` returns `403` for a demo token. The code remains available for `POST /api/v1/devices/register`.

The cleanup sweep removes a demo membership after seven days of inactivity and preserves all other memberships.

### STUN-free LAN discovery and pairing

Media servers also advertise `_swarm-peer._udp.local.` over mDNS with their QUIC port, certificate fingerprint, and local pairing port. Android and iOS clients browse that service with DNS-SD and construct the same pinned `SwarmDevice` shape used by a STUN roster; catalog and playback traffic therefore continue over the existing mutually authenticated QUIC transport and never pass through the pairing socket.

Discovery is not authorization. The client asks the server for an eight-digit, single-use code and shows it to the viewer. The owner enters the code under My Devices on the computer and approves the device, or does the same on the account page at stun.swarm-media.tv. The client submits its name and certificate fingerprint from a private/link-local source address and polls for approval. The server persists that fingerprint in `server-state.sqlite` and adds it to `AllowedPeers`. Later launches can connect directly to the rediscovered server without STUN or another code. Revoking the local peer removes it from both persistent storage and the live allow-list.

### Working away from home after pairing at home

The SWARM service never hears of a pairing made at home, so it can't connect the two later. The device therefore upgrades itself once both reach the service, with no second code for the owner:

1. While connected at home and with nothing playing, the device asks `/activation/remote`. This costs no code. Only `204` means go on. An older server answers `404` and keeps working at home.
2. It gets a code from `POST /api/v1/activations`, with its existing sign-in if it has one, and asks `/activation/remote/{code}` over the same pinned connection.
3. The server looks the code up with `expected_fingerprint` and approves it with the header `x-swarm-peer-fingerprint`, both set to the certificate **of that connection**. The service refuses a code made for any other certificate. A service too old to know `expected_fingerprint` rejects the lookup, so nothing is approved.
4. The device reads the result from `GET /api/v1/activations/{id}`, then the new list. It saves the approval only if that list names the certificate it pinned at home. Otherwise it leaves the list and stays as it was.

| Status | Meaning | Device |
|---|---|---|
| `204` | Ready, or approved | Goes on |
| `400` | Not an eight-digit code | Tries later |
| `403` | Not for this device: not paired here, taken off the service's list, or another device's code | Tries later |
| `404` | The server is older, or runs in demo mode | Tries later |
| `429` | Asked again within 30 seconds | Tries later |
| `503` | Not now: no link to the service, remote access off, or the request didn't come from the home network | Tries later |

Waits start at two minutes and triple up to six hours, because the service gives an address 20 codes an hour. A device that already has servers on the service, the public demo included, never replaces its sign-in for this.

A device with both approvals is one entry in My Devices, and removing it there ends both. One taken off on the service's side (the account website, or by the device itself) keeps its approval at home but is not upgraded again until its owner approves it again.

## Signaling session

1. Device opens WSS, sends `hello {protocol_version, access_token, device_id, capabilities?}`.
2. Server validates and replies `hello_ack {session_id, observed_addr, reflector_ports}`.
3. Server pushes `presence` deltas for devices sharing ≥1 swarm. Server apps fold `streaming {transcode_capacity, active_sessions, hw_accel}` into their presence.
4. `ping`/`pong` keepalive (client-driven, ~30s). Reconnect with capped exponential backoff.
5. `signal {to, payload}` messages are relayed only between devices that share a swarm; the server stamps `from` and never interprets `payload` beyond routing.

### Questions from the account website

These are messages between the service and a server only. They are separate from `signal`, so a device cannot have one relayed.

- `website_ready {server_id}`: the server supports these questions. It sends this after a heartbeat reply that contains `website_approval`, so an older service never sees it. The service asks nothing before it.
- `website_request {request_id, server_id, operation}`: `lookup {code}`, `approve {activation_id}`, `remove {device}` or `sync` (fetch the device list now). A lookup does not use up the code.
- `website_reply {request_id, result}`: `found {activation_id, name, roku}`, `approved {device}`, `done`, `missing`, `disabled` or `failed`. It never carries a pairing secret or token.

The service waits four seconds. Routes and limits are in the [platform architecture](reference/platform-architecture.md#adding-a-device-from-the-account-page).

## Reflexive address discovery (reflector)

UDP datagram `b"bind"` → JSON reply `{"ip": "<observed ip>", "port": <observed port>}` (≤512 bytes). Reflector listens on UDP/443 (primary) and UDP/3478 (fallback); live ports are advertised in `hello_ack`. Contract is byte-compatible with the retired Batocera.Drone Edge reflector.

## Connection establishment (initiator I → responder R)

1. Both sides gather candidates: `lan` (local interface addrs), `reflexive` (from the reflector, socket kept open), `forwarded` (one UDP port open on the server's router — server role only, see below).
2. I sends `signal{Offer {punch_id, candidates, cert_fingerprint}}`; R replies `signal{Answer {...}}`.
3. If the answer has a `forwarded` candidate, I dials QUIC straight to it **while also punching** (step 4). Not one after the other: R punches for about four seconds only, so waiting for a dead port to time out would cost the punch its chance. A `forwarded` address is never punched. The Android apps (Fire TV, phones and tablets) use whichever connects first. `swarm-connect`, which the iOS library uses, prefers the `forwarded` one when both work: a punched path that is ready sooner waits for it until one second after the start. There a wrong certificate behind the port also ends the attempt.
4. Simultaneous hole punch: both sides send `PUNCH_MAGIC` (`b"swarm-punch-v1"`) to every remote candidate, LAN first, 20 attempts × 200 ms, while listening on the reflector socket. First received magic → reply and report `signal{Punched {punch_id, ok: true}}`. Both sides proceed only after mutual confirmation (so neither switches while the other still waits).
5. QUIC handshake (TLS 1.3), over the punched 4-tuple or to the `forwarded` address. Both sides present their self-signed device certs; each verifies the peer's cert SHA-256 equals the pinned fingerprint. Any mismatch is fatal. The server offers no TLS session resumption or 0-RTT, so every connection presents the certificate and is checked against the approved device list; a removed device cannot return with a session it kept. Clients need nothing for this: without a session ticket they make a full handshake.
6. On total failure: surface the diagnostics UX (NAT type, UDP reachability, guidance: enable UPnP, port-forward, same LAN). The server also notes a device its network blocked in its notifications, once a day per device. There is **no relay** by design.

### The `forwarded` candidate

- **Where it comes from.** While remote access is set up, SWARM Server asks the home router to open one external UDP port to its QUIC listener, trying PCP, then NAT-PMP, then UPnP IGD. The mapping has a one-hour lease and is renewed; it is made again after a router restart, an address change or sleep, and removed on exit, when the switch is off and when remote access is turned off. A removal the router refuses or does not answer is tried again until it works or the lease has run out. A router that ignores the lease counts as one that can't do this. Another external port is used when the preferred one is taken. A port the user forwarded by hand can be entered in Settings and is published the same way, with the public address the reflector saw.
- **When it is left out.** Only a port believed to be reachable is published: the router's external address must be public and equal the address the reflector sees. A private or `100.64.0.0/10` address, or a mismatch, means a second router or a shared provider address. It is also left out for a peer whose certificate is not approved, and there is none in demo mode.
- **Who may use it.** The port leads to the same listener as every other connection, so the same mutual pinning and approved-device list apply. These connections count as remote for upload limits and statistics, even when a router rewrites their source to its own home address.
- **Compatibility.** `forwarded` has always been a valid candidate kind. An initiator that does not dial it directly punches it like any other address, which is harmless, and an answer without one is handled as before.

### Roku: HTTPS instead of QUIC

Roku can't use QUIC or punch holes, so away from home it connects by HTTPS to one TCP port open on the server's router (port 8548 on the computer).

- **The port.** It follows the same switch, lease, renewal, removal and public-address rules as the `forwarded` candidate. A port opened by hand for Roku is a setting of its own.
- **Publishing.** The server calls `POST /api/v1/devices/roku-address` with its public address and certificate authority. The service connects there from outside, only if the address is the one the call came from, and lists it for approved devices as `roku_url` and `roku_ca` when a certificate from that authority answers. The server repeats this every two minutes, after a change at once, and withdraws the address when the listener stops. Unconfirmed addresses lapse after five minutes. A server whose connections are taken up by strangers says so (`crowded`), and a failed check then does not withdraw the address early.
- **Sign-in.** The Roku sends its secret as a bearer token. Its SHA-256 is the fingerprint on the device list. The server accepts nothing else there.
- **At home.** The same secret goes over plain HTTP, so the server first proves with `POST /pair/prove` that it knows the secret's SHA-256. Only the home listeners answer that question.
- **Certificate.** It names the public IP address and the server's device ID (`<device id>.roku.invalid`, which only the service checks), is issued by the server's own authority and is replaced when the address changes. The Roku trusts that authority for that server and no other.

Route memory: persist the last successful candidate per peer and try it first next time — preference changes, the trusted candidate set never widens (Drone rule).

## Peer requests (over QUIC)

One request per bidirectional stream. Initiator writes one JSON line (`PeerRequest`), responder writes one JSON line (`PeerResponseHeader`) then `len` raw body bytes.

Routes:

| Path | Body | Notes |
|---|---|---|
| `/catalog/thumbprint` | `CatalogThumbprint` | whole-library version token |
| `/catalog/manifest[?since=<tp>]` | `CatalogManifest` | full or delta listing |
| `/catalog/manifest.gz` | gzip-compressed `CatalogManifest` | bandwidth-efficient full listing for memory-constrained clients |
| `/catalog/changes?since=<tp>` | `CatalogManifest` (delta, or full with `reset=true`) | long-poll: blocks up to ~20s for the library to change, then returns entries added/changed since `<tp>` plus `removed` keys; `204` if still quiet; `reset=true` full listing when `<tp>` predates the server's bounded snapshot history. Backs the TV live-update feed. |
| `/catalog/changes.gz?since=<tp>` | gzip-compressed | as above |
| `/art/{entry_key}/{poster\|season\|backdrop\|cover\|artist}` | image bytes | etag/`if_none_match` honored |
| `/frame/{entry_key}/{secs}` | JPEG, 320 px wide | the scene at that second (nearest earlier keyframe, 5-second steps), shown while skipping. 404 past the end, for music, on the demo server and on servers older than this path |
| `/play/{entry_key}` | `PlaybackPlan` | request carries `PlaybackPreferences`; reserves upload and chooses direct/HLS |
| `/stream/{session_id}/media` | file bytes | budgeted direct play; Range → 206 + `content_range` |
| `/media/{entry_key}` | file bytes | legacy/unnegotiated direct play; globally upload-paced |
| `/hls/{session_id}/master.m3u8` | multivariant playlist | ladder pruned by client limits and remaining server upload |
| `/hls/{session_id}/{rendition}/{file}` | playlist/fMP4 bytes | four-second CMAF/fMP4 HLS; resume offset was supplied during `/play` |
| `/errors/report` | empty (204) | request carries a client problem report for server-side triage; an `Artwork`-category report with an `entry_key` additionally triggers a targeted background re-scrape of that asset plus its show/album siblings for missing metadata and artwork (new art/metadata surfaces on TVs through the normal `/catalog/changes` feed and versioned `/art/*` URLs), throttled to one spawn per minute globally and one refresh per asset per 30 minutes — rapid repeats stay triage-only |
| `/notifications/{device_id}` | `ClientResolutionNotification[]` | resolved reports for that client that have not been dismissed |
| `/notifications/{device_id}/{error_id}/dismiss` | empty (204) | acknowledges and dismisses one resolved-problem notification |
| `/activation/remote[/{code}]` | empty | see [Working away from home after pairing at home](#working-away-from-home-after-pairing-at-home) |
| `/likes/toggle` | empty (204) | request carries an idempotent desired like state |

`entry_key` values must pass `entry_key::is_valid_entry_key` before any filesystem lookup. Session ids are random 128-bit values. Status vocabulary additionally uses 400 for missing playback preferences, 429 for exhausted session/upload capacity, and 503 for an unavailable/failed transcoder.

### Playback negotiation and upload budget

`PeerRequest.playback`, present only on `/play/*`, contains the client's
`CapabilityProfile`, integer resume position, and direct-play preference. A
successful `PlaybackPlan` returns `mode`, a session-scoped peer `path`, and
the session's hard `max_bitrate`. Capabilities travel directly over pinned
QUIC; the rendezvous service is not trusted with the playback decision.

The server computes `usable_upload = max_upload × (100 - reserve_percent) / 100`.
Every direct or HLS session reserves a conservative peak rate, and the sum of
live reservations may not exceed that shared pool. Response bodies are paced
to the reservation rather than bursting onto the uplink. Default ladder:

| Name | Maximum dimensions | Average video | Peak video | Stereo AAC |
|---|---:|---:|---:|---:|
| 1080p | 1920×1080 | 6 Mbps | 8 Mbps | 192 kbps |
| 720p | 1280×720 | 3 Mbps | 4 Mbps | 160 kbps |
| 480p | 854×480 | 1.4 Mbps | 2 Mbps | 128 kbps |
| 360p | 640×360 | 700 kbps | 1 Mbps | 96 kbps |

Rungs above the source, client limits, or remaining upload are omitted. Video
is H.264 High/4.1, yuv420p with aligned two-second keyframes; media segments
target four seconds. Music direct-plays when compatible and otherwise uses a
single 96–192 kbps stereo AAC HLS rendition. Idle sessions and their temporary
segments expire after five minutes; active file transfers cannot expire.

H.264 High/4.1 + AAC and fMP4/CMAF HLS were chosen specifically because every
target client (Fire TV's `MediaCodec`, ExoPlayer's HLS demuxer) hardware- or
natively-decodes them with no additional negotiation beyond this
`CapabilityProfile`/`PlaybackPlan` exchange — there is no separate
lower-bandwidth/faster-decode codec question left open. Validated end-to-end
on real Fire TV hardware: direct play and forced-HLS transcode both produce
correct, low-latency playback.

## Catalog identity

- `entry_key = sha256(lowercase(relative_path with / separators))[:24]` — per-server key. The same file usually has a different key on each server, and two different files can share one, so a key is only ever sent to the server it came from.
- `fingerprint` = `sample-fp-v1` (MD5 over size:u64-LE + whole file if ≤192 KiB, else head/middle/tail 64 KiB windows) — cross-server identity. Clients merge manifests on fingerprint; multiple servers holding the same fingerprint become alternate sources for one entry. Servers load independently: one that is slow or unreachable never holds back the rest, and is shown as unreachable.

## Source selection (client, at play time)

Best-first with fall-through on network error, abort on definitive (HTTP-style) error:
online (hard gate) → direct-play-compatible → LAN-tier route → last-successful-route recency → measured signaling RTT → minus transcode saturation. Mid-stream failure re-resolves to the next source at the current position.

That is the target. Fire TV today tries the reachable servers first (starting with the one whose details are shown) and moves to the next when one can't start playback; it doesn't yet rank by route or switch servers mid-stream.

## Versioning

`PROTOCOL_VERSION` (currently 1) travels in `hello`; the server rejects mismatches with `error {code: "protocol_version"}` so old apps get a clear update prompt. REST evolution: requests strict (`deny_unknown_fields`), responses extensible.
