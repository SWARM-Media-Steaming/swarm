# Platform notes — Roku

`clients/tv-roku`. BrighterScript (`.bs`, compiles to `.brs`) + SceneGraph XML, built with
`bsc`/`ropm`/`roku-deploy`, unit-tested with `rooibos`. No QUIC, no custom transports — the
whole client speaks plain HTTPS to `apps/server/src/http_media.rs` (see
`http-client-contract.md`) plus the STUN REST API.

## Portable-concept ↔ platform-primitive map

| Portable concept | Roku primitive |
|---|---|
| Observable app state | One SceneGraph node (`AppState.xml`/`.bs`) with fields per piece of state; screens `observeField`/`observeFieldScoped` |
| Async I/O | Task nodes (`HttpTask`, `CatalogTask`, `PlaybackTask`, `ServerCodeTask`, `ServerCheckTask`, `StartupTask`) — the render thread must never block |
| Screen focus/D-pad | `setFocus(true)`, `focusable` fields, `onKeyEvent()` handlers |
| Durable relational storage | **None available** — `roRegistrySection`, ~32KB for the whole app, flat string KV only. See "Storage" below. |
| Durable flat KV storage | `roRegistrySection`, JSON-encoded blobs per key, LRU-capped where unbounded on Fire TV |
| Secrets | Same registry (Roku's registry is not readable off-device by another app or a file browser the way a rooted Android's filesystem is) |
| Device identity | No persistent hardware cert equivalent — see "Identity & pairing" below |
| Catalog cache | `cachefs:/` (OS-evictable, do not rely on it surviving) |
| Image loading | `Poster` node straight from the server, with the bearer token in an `roHttpAgent` (see "Artwork" below) |
| Video/audio playback | `Video` node + `ContentNode` |
| Transport (remote) | Plain HTTPS to a TLS-passthrough relay (server-side work, see the server-side skill/plan for issue #54) |
| Transport (LAN) | Plain HTTP/HTTPS, address from hand-rolled mDNS over `roDatagramSocket` |
| Media→player bridge | **None needed** — `Video` node consumes the server's HTTP(S) URLs directly |
| Capability probe | `roDeviceInfo.CanDecodeVideo()`/`GetVideoMode()`/`GetDisplayProperties()` |

## Hard platform constraints (read before designing anything)

### Storage: the registry is small, flat, and per-channel

Roku allows about 32KB, compressed, for the whole app's registry, shared by every
`roRegistrySection`. There is no relational store,
no query language, no migrations framework. Consequences for the port:
- Split state into multiple sections by concern (`swarm.auth`, `swarm.conn`,
  `swarm.settings`, `swarm.watch`, `swarm.lists`, `swarm.notify`) rather than one big blob, so
  a corrupt section doesn't take down every other kind of state. Sections do **not** have
  separate budgets.
- Anything **unbounded on Fire TV** (watch state keyed by fingerprint, likes, watchlist,
  resolved-notification tombstones) needs an explicit LRU cap on Roku — this is a real,
  intentional platform deviation, not an oversight. Record the cap value once chosen in the
  feature-inventory row for "on-device state persistence."
- The entry caps (500 watch, 500 likes, 300 watchlist, 100 notifications) are upper bounds,
  not what fits. Full lists with realistic records are about 140KB of JSON, about 41KB
  compressed (estimated with zlib, not measured on a device) (#786).
- `Registry.bs` keeps 4KB free using `roRegistry.GetSpaceAvailable()`, checks every write and
  flush, and on failure restores the earlier value, makes room and tries once more. It drops
  notifications, then finished titles, then unfinished titles, then likes and watchlist,
  oldest first. It never removes the pairing, token or settings. Save through its helpers.
- If a save still fails, or could not fit whatever was dropped, all history is kept. Values
  that come from a server have a maximum length, because a hostile server could otherwise
  push out the history with one large certificate, token or title.
- Measure a value with `FormatJson` before limiting it, keys included: Roku writes each
  non-ASCII character as six (`\u00e9`). The test interpreter does not, so tests stand in for it.
- Name `SortBy` fields in lowercase. The test interpreter did not sort by a mixed-case name.
- The catalog manifest stays in `cachefs:/`, not the registry — it is
  reconstructable from the server, so OS eviction under memory pressure is an acceptable
  (if annoying) failure mode; a lost auth token or watch-state row is not.

### Saved catalog (#778)

`cachefs:/catalog.json` (`source/CatalogStore.bs`) holds the *prepared* catalog: each
trimmed entry once, with the grouped and sorted views stored as positions, so a launch
skips trimming, grouping and sorting. It is rejected unless the format version, server
fingerprint and Kid Mode rules match; bump `FormatVersion` whenever the trimmed fields,
grouping or layout change. `CatalogTask` sends it first (`savedResult`), then downloads
only if the thumbprint differs. Forgetting the server or a lapsed demo deletes it.

- LAN answers are plain HTTP and can be forged, and screens read entry fields unchecked: a
  value of the wrong type crashes the app, at every launch once it is saved. `Prepare` drops
  such values and entries. A new trimmed field needs its type in `entryFields`.
- A catalog that needed that is shown but never saved, because its thumbprint may be the
  real one and the gap would then look up to date. `Load` checks the fields again.
- `Load` leaves a mark beside the copy (`catalog.json.opening`), and `BrowseScreen` removes
  it once the page has shown the server's answer. A mark still there at the next launch
  means the app hung, crashed or was closed first, so the copy is dropped and the library
  downloads again. This is what recovers from a copy no check anticipated.
- Never go through the library once per genre on the page: a catalog can list thousands.
  `Prepare` counts the titles in each genre, and only a genre that fills a shelf is filtered.
- When the thumbprint changed but the manifest gets no answer, the page shows the usual
  unreachable message. The saved copy stays on screen only if the server did answer.
- Ask for gzip with `roUrlTransfer.EnableEncodings(true)`; it only unpacks a response
  labelled `Content-Encoding: gzip`.
- `AppState.catalogTask` keeps one load in flight across screen remounts, and
  `catalogUnverified` makes the next mount check a saved copy that was never confirmed.
- An update rebuilds the page and restores focus by title, not by position.
- Genre shelves are worked out with the bundle (`movieGenreShelves`, `showGenreShelves`),
  also when a saved copy is loaded, and are not written to the file.
- `BrowseScreen` keeps one page per tab until the catalog changes, and search matches are
  grouped by `SearchTask` (#783). See `TV-RULES.md`, "Library page speed".
- Not yet measured on a Roku: load time (including the field check) and peak memory at
  13,000 entries, when the old and new catalogs are briefly both in memory.

### One copy of the library (#785)

Roku [copies arrays and associative arrays in full](https://developer.roku.com/dev/docs/data-management)
each time they pass through a field, in either direction, and a value listed in several
places is copied once per place. Object sharing only survives inside one component.

- `components/app/MediaLibrary` holds the only library, in its own `m`. MainScene hands it
  out as `AppState.mediaLibrary`. Never put entries or grouped lists back in a field.
- Screens use `callFunc`, which also copies its argument and answer, so each question
  answers with something small: one title, one show, a shelf's first cards or one grid page.
  Show and artist cards carry a `ref` that `libraryGroup` turns back into the group.
- `CatalogTask` answers with a packed bundle (`CatalogStore.Pack`: each entry once, views
  as positions). `libraryAdopt` reads it from the task node, so no screen holds it.
- `setRef`, `getRef` and `moveIntoField` need Roku OS 15, so they are not used.
- Pause suggestions are scored after playback starts, a slice per `suggestTimer` tick,
  once per title. The next episode and the Seasons button are looked up while the
  stream loads. Pausing asks the library nothing.
- A newer library can arrive while a screen is open, so never remember a title by its
  position in a list.
- Not yet measured on a Roku: memory at 13,000 entries, the time of one suggestion slice
  and of the first search, grid or next-episode question.

### Artwork: straight from the server, never through a file

`/art/*` requires a bearer token. A `Poster` sends it when it has an `roHttpAgent` with that
header: always load pictures with `Swarm.Http.ShowPicture(poster, url, token)`.

Until December 2026 an `ArtworkTask` saved each picture in `cachefs:/artwork` first, because
these notes claimed that a `Poster` cannot send headers. That lost pictures: on a TV with Roku
OS 16.0.4 `AsyncGetToFile` answered 200, yet the file was not in `cachefs` afterwards, although
1 MB could still be written there. The same titles stayed blank at every launch. Why Roku loses
those files is not known, so do not bring the file step back.

`ArtworkImage` (`components/widgets`) is Fire TV's `ArtworkImage`: placeholder at once,
picture over it when loaded, a failed one asked for again after 0.7, 1.4 and 2.1 seconds. Use
it, or a tile built on it, for every new picture card. A retry gets a new address (`&try=1`), so
Roku cannot answer it from memory.

### Scene pictures while winding

`PlayerScreen` shows the server's `/frame/{entry_key}/{secs}` in two `Poster`s, on top of
each other: one shows, the next loads behind it. Changing `uri` while a `Poster` still loads
throws that load away, so only one loads at a time, always the newest place, or a held button
would show nothing. After three failures in a row the app stops asking (older server).

Measured on an onn. Roku TV (H809X, Roku OS 16.0.4), direct play and HLS: a held button got a
new picture about every 0.15 seconds. About 800 fast skips never got the player stuck. With
the server frozen mid-seek, `Video` stayed `buffering` with no error for over 20 seconds,
which is why `stuckTimer` exists.

### Discovery: no mDNS API

Roku has no equivalent of `NsdManager`/Bonjour browsing built in. `_swarm-peer._udp.local.`
discovery has to be hand-rolled: join `224.0.0.251:5353` on a `roDatagramSocket`, send/parse
raw DNS-SD PTR/SRV/TXT records. Validate TXT fields exactly as strictly as
`LanDiscoveryManager.parse` does on Fire TV (fingerprint must be exactly 64 lowercase hex
chars, ports must parse into `1..65535`) — a malformed/spoofed mDNS record on the LAN is not
a hypothetical concern, it's the same threat model the Fire TV client already defends
against. A manual "enter server address" fallback is required regardless (and doubles as
the entry point for a relay-reached remote server, once that ships).

### Server-side status (as of this writing)

`apps/server/src/http_media.rs` now runs **two** listeners: the original
plain-HTTP one (`http_media_bind`, default `:8546`) and a second **TLS**
listener (`http_media_tls_bind`, default `:8547`) terminated with a leaf
issued fresh at every server start from a dedicated, persisted HTTP CA
(`swarm_p2p::http_tls` — deliberately separate from the QUIC peer identity
cert; see that module's doc comment). `/pair/poll`'s `Approved` response
carries the CA's PEM in an additive `http_ca_pem` field, so a device that
just paired learns its trust anchor at the same moment it learns its bearer
token. `lan.rs`'s mDNS TXT record advertises the TLS port as
`http_media_tls_port` (only present once the listener actually started).
Proven end-to-end in `apps/server/tests/http_media.rs`'s
`pair_over_http_learns_ca_then_media_is_reachable_over_pinned_tls` test: a
`reqwest` client trusting only the returned CA PEM successfully negotiates
and range-fetches real media over the TLS listener, while a client that
doesn't trust it fails at the handshake itself.

**What this does and doesn't solve**: this gets a Roku client TLS-secured
reach to a server it can already route to (same LAN, or a manually
port-forwarded remote address) — a real improvement over plaintext HTTP.
The port SWARM Server opens on the home router by itself (#711) does not help
here: it leads only to the QUIC listener, and the HTTP ports are never opened.
It does **not** yet solve *discovery/routing* to a server the client has no
network path to at all (the genuinely off-LAN, no-port-forward case), which
was scoped in planning as a TLS-passthrough relay through the hosted STUN
service. That relay (a pooled-port TCP passthrough on the STUN server, an
opt-in outbound tunnel from the media server, `relay_addr` published via
device metadata) is **not implemented yet** — tracked as a real gap, not
silently dropped. Until it lands, Roku should be built and shipped as
**LAN-first** (mDNS discovery, or manual host entry for a reachable
address/port-forward), with remote-relay reach as a clearly separate,
later increment. Update this note and `feature-inventory.md`'s
corresponding row the moment the relay actually ships.

### Identity & pairing: no persistent client certificate

Fire TV generates a long-lived self-signed identity cert at first launch and submits its
fingerprint at registration. Roku has no equivalent trust primitive to generate/store
client-side. The HTTP pairing flow (`/pair/begin`/`/pair/poll`) was designed for exactly
this — it mints a **server-issued bearer token** instead of relying on a client-presented
certificate. Roku's "identity" is just that opaque token, persisted in the registry; there
is no client keypair to manage at all. Do not try to port the Fire TV identity-cert
machinery — it solves a problem (QUIC mTLS peer identity) Roku's transport doesn't have.

**The public demo is the exception (#677).** There the "token" is a random secret the TV
makes itself and registers as its demo fingerprint (see the HTTP contract). It comes from
two `GetRandomUUID()` values hashed with `roEVPDigest`; never use `Rnd()` for it.

**HTTPS needs certificates set explicitly.** `roUrlTransfer` needs `SetCertificatesFile`
(`Swarm.Http` does this for `https://` URLs). `Video` and `Audio` need
`Swarm.Http.SecureMedia(node, content)` before `content` is assigned, or HTTPS streams and
subtitles fail.

### Video node capability constraints (validate on real hardware before building on top of them)

- The server's HLS output is **fMP4/CMAF, not MPEG-TS**, with `hls_playlist_type: EVENT`
  (a playlist that grows during a live transcode, then gets `#EXT-X-ENDLIST`). Confirm the
  target minimum Roku OS version's `Video` node handles both of these correctly — this is
  flagged as the single highest-risk technical assumption in the initial build.
- `HttpHeaders`/`HttpAgent` on a `ContentNode` must be confirmed to propagate to **HLS
  segment fetches**, not just the initial master-playlist request — a bearer token that
  only reaches the manifest but not the `.m4s` segments would silently break every HLS
  playback path while direct-play (single-request) kept working, which would be an easy
  false "it works" signal during early testing.
- `HTTPCertificatesFile` has no accompanying host-verification opt-out — this is exactly
  why the relay design issues a CA-signed leaf with real SANs rather than trying to pin a
  bare self-signed leaf (see the server-side relay design). Validate this against a
  throwaway CA/leaf and a plain `roUrlTransfer` GET *before* any relay-dependent client code
  is written on top of the assumption that it works.

### Capability profile and H.264 fallback (#779)

- `Swarm.Capability.Baseline()` (H.264 High 4.2, 1080p, 20 Mbps, SDR) is the minimum.
  `FromDevice()` adds HEVC from `CanDecodeVideo()` (lower-case keys for older Roku OS),
  4K and 60 Mbps only with level 5.x **and** a `2160p`/`4320p` video mode, and HDR only
  with `main 10` and a boolean true from `GetDisplayProperties().Hdr10`. A 4K mode is
  the size, a frame rate (24, 25, 30, 50 or 60) and an optional `b10`, `b12` or `Dv`;
  unrecognised video modes keep the baseline size and bitrate.
- `PlaybackTask` asks once per app launch, off the render thread, and keeps the answer in
  `m.global`. Previews and music send the baseline.
- With a wider profile, a video that fails to start (or the server answering 5xx), or a
  later `errorCode` -3 or -5, releases the session and retries **once** from the same
  position with the baseline. A seek counts from the moment it is issued (`seekPlayer`), so
  a failure while it buffers retries at the new place: after the intro for Skip intro, at
  zero for a direct rewind to the start, at the session offset for HLS. That title stays on
  the baseline until the app closes.
- The retry waits until the server confirms the release. `PlaybackTask` sends a failed
  `/stop` once more. If that fails too, the player shows the normal error instead of
  reserving a second session, and leaving the player tries the release again.
- A network interruption during playback uses the current profile and the last position.
  For video, wait for the release before asking for a new session. During recovery the
  task retries transport failures and temporary 5xx responses at one-second intervals.
  A second interruption within two minutes ends recovery.
- Not yet verified on hardware: HEVC 1080p and 4K 10-bit, HDR on HDR and SDR screens,
  resume and seek in each, and an older Roku without HEVC.

## Architecture decisions specific to this port

- **BrighterScript, not raw BrightScript** — compile-time checking (types, unreachable
  code, unresolved symbols) comparable to what Kotlin/KSP gives the Fire TV build, given
  there's no equivalent of Android Studio's live inspection for `.brs`.
- **Task nodes are the coroutine equivalent.** Every network call, every registry write of
  meaningful size, and mDNS socket I/O runs in a Task, never on the render thread.
- **One `AppState` node mirrors the Fire TV `UiState` sealed hierarchy** field-for-field in
  spirit: current screen + its data, `previous` reference for back-navigation, and the same
  set of global flows (notifications, minimized player, kid-mode settings, etc.) as
  observable fields instead of `StateFlow`s. The library is the exception: it lives in
  `MediaLibrary`, not in a field. Screens read `AppState` fields and call
  intent-equivalent functions; they never own transport/storage logic directly — same
  discipline as `MainActivity`/`SwarmViewModel`'s split.

## Open items / update this file as they resolve

- [ ] Confirm fMP4/CMAF + EVENT playlist HLS playback on real target hardware.
- [ ] Confirm `HttpHeaders` reaches HLS segment requests, not just the manifest.
- [ ] Confirm CA-signed-leaf + `HTTPCertificatesFile` satisfies hostname verification for
      the relay path.
- [ ] Confirm on a real Roku how `GetSpaceAvailable()` counts compressed data and how a full
      registry fails.
- [ ] Confirm the `ArtworkTask` pool keeps a 5-wide scrolling grid populated acceptably;
      revisit the query-token fallback idea only if it doesn't.

## Hardware parity observations

Backyard 55 is the onn. Roku used for the ECP regression suite. The TV
exposes its location separately from its model-derived device name. The
Fire TV reference is Michael's 4th TV, operated through ADB to capture
screen layout and remote behavior.

The real catalog exposes different behavior from compiler-only checks.
Audio-only HLS yielded media player error `-3` for a tested track. The native
Audio node advanced through the same FLAC source once the Roku requested
a supported direct-play container. Treat additional HLS and direct
formats as separate test cases.

See [TV-RULES.md](../../../../../clients/tv-roku/TV-RULES.md) for scene
lifecycle, artwork geometry, remote focus, and test setup.
