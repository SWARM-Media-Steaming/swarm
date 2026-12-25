# Feature-parity inventory

The living tracking artifact for [[swarm-cross-client-parity]]. One row per user-visible
SWARM behavior, status per client. Update this file **in the same change** that alters the
behavior on any client — see [[swarm-cross-client-parity]]'s checklist for the procedure.

Status values: **Complete** (matches Fire TV's behavior exactly) · **Partial** (present but
missing a documented piece) · **Not implemented** · **Deviation** (intentionally different,
reason recorded in the Notes column or the deviation table at the bottom).

Fire TV is the reference column — its rows are "Complete" by definition except where noted
as a deviation candidate itself (rare: only if a Roku/future-platform limitation forces a
Fire TV change too, which should be rare and deliberate).

The Roku app covers the LAN connection, catalog, Browse All grids, movie
details, show and music drill-downs, and video and music playback. The
[device suite](../../../../clients/tv-roku/tests/device_parity.py) checks
these workflows on Backyard 55. The rows below track the remaining
differences from Fire TV.

## Core connectivity

| Feature | Fire TV | Roku | Notes |
|---|---|---|---|
| STUN registration / activation code flow | Complete | Not implemented | Roku Settings validates and stores the service URL. Swarm membership and activation still need a Roku-compatible service and transport flow. |
| Demo server onboarding | Complete when the service reports availability | Complete when the service reports availability (#677) | Same button, screens and messages (`DashboardScreen`, `DemoTask`, `source/Demo.bs`). Fire TV reaches the demo over QUIC; Roku over HTTPS with a secret whose hash is its demo membership. Needs the demo server's HTTPS front end. Real-device check against the live demo is still required before Roku submission. |
| Use several media servers at once | Complete | Not implemented | **Gap, tracked** (#597). Fire TV loads the device list of every server that approved it, plus servers paired on the LAN, and lists each once by certificate in **My Servers** (`mergeRosters`, `myServerRows`). There is no switching. Roku keeps one saved connection. Any Roku work must keep servers independent: adding, removing or losing one never affects another. |
| Add / remove one server | Complete | Partial | Fire TV removes a server through SWARM and on the LAN in one step, leaving the rest alone. Roku forgets its single paired server, demo or normal, from the first screen or **Settings > LAN servers** (#687). |
| LAN discovery (mDNS) | Complete (`NsdManager`) | Complete | `Swarm.Mdns` and `MdnsDiscoveryTask` use DNS-SD over `roDatagramSocket`. The Backyard 55 discovered and listed the paired server in Settings. |
| LAN pairing | Complete (raw NDJSON, `lan.rs`) | Complete | `PairingTask` implements `/pair/begin`+`/pair/poll` end-to-end, folded into `DashboardScreen` as a modal state (matching Fire TV's `LanPairingOverlay` pattern) rather than a separate top-level screen |
| Remote (off-LAN) server reach | Complete (QUIC hole-punch, and at the same time straight to a port open on the server's router when it offers one, #711) | Demo server only | **Gap, tracked** for users' own servers: the server issues TLS (CA + leaf, `http_media_tls_bind`/`:8547`), but the relay that would let Roku *reach* a server with no direct network path is not built. The public demo server is the one exception: it has a public HTTPS address (#677). The router port (#711) changes nothing here: it carries only QUIC, which Roku can't speak, and the server never opens its HTTP ports. |
| Manual server address entry | N/A (Fire TV always has LAN+STUN) | Not implemented | Deferred — needs a Keyboard-overlay component not yet built. Real gap for the "mDNS didn't work" fallback case. |
| Disconnect / reconnect a server | Complete (per server) | Partial | "Forget this server" on the first screen and in **Settings > LAN servers**, one implementation (`AppState.forgetServer`, #687), which stops playback and returns to the first screen with no history. Fire TV checked for #687: **Remove this server** stays reachable from the library through My Servers, so no change there. There is only ever one saved connection at a time (v1 simplification — Fire TV supports multiple known LAN servers), so reconnect/switch-between-servers doesn't apply yet |
| Dashboard presence refresh (10s poll) | Complete | Not implemented | |
| SWARM service outage vs. server offline messaging | Complete — a failed roster fetch shows "Can't reach the SWARM service" (`Dashboard.serviceUnreachable`), a server that is off is listed as offline, one the TV failed to reach as unreachable, and only a TV with no servers is told to add one; servers this TV can see over mDNS stay online through a roster outage | Not implemented | **Gap, tracked with "Remote (off-LAN) server reach"**: Roku never reads the SWARM roster today, so it cannot hit this failure. Whoever builds Roku's SWARM path must show the same distinct messages (service down / server offline / no servers yet) — one "no servers" line for all three sent people debugging the wrong thing. |
| LAN server status wording, and Browse when a paired server is found | Complete | Partial | Roku Settings labels discovered servers Connected or Available and routes selection into the LAN pairing flow. Fire TV also distinguishes Offline and Disconnected. |
| Device/app-build testing mode (debug builds) | Complete | Not implemented | Lower priority — dev/QA convenience, not user-facing |
| Back on the home screen exits | Complete | Complete | Fire TV asks once before closing. Roku closes straight away when there is no previous screen, including the library opened at startup (#687). Fire TV checked for #687: Back from the library shows the exit confirmation or returns to My Servers, so it has no dead end. |

## Catalog & browsing

| Feature | Fire TV | Roku | Notes |
|---|---|---|---|
| Merged multi-server catalog | Complete | Not implemented | Roku v1 talks to exactly one paired server (see "Use several media servers at once" above). Fire TV loads servers side by side, shows each as it arrives, names any it can't reach, and falls back to another server that holds the same file. |
| Movies shelf | Complete (+ genre sub-shelves; top-level row titled "Top Rated") | Complete | Movies has ranked category tiles, Recently Added, Top Rated, and the first three populated genre shelves. Each poster row supports Browse All. Continue Watching and Watchlist appear when populated. |
| Shows shelf (grouped) | Complete (+ genre sub-shelves; top-level row titled "Top Rated") | Complete | Shows mirrors Movies and groups the catalog by series. Each genre needs six distinct shows before it gets a shelf. |
| Music/artist shelf (grouped) | Complete (+ genre sub-shelves; top-level row titled "Top Rated") | Partial | Portrait artist cards show album count and lead to the album/track browser. Dedicated genre rows are pending. |
| Continue Watching row (cap 6) | Complete | Complete | Latest first, capped at six, grouped by show on the Shows tab. Opens playback paused at the saved position. |
| Watchlist row | Complete | Complete | Movies and Shows have separate alphabetized rows. Watched titles are omitted. |
| Recently Added row (server `added_at_ms`, newest first) | Complete | Complete | Portrait shelves on all tabs. Shows and artists are ranked by their newest episode or track. Hidden when the selected view has no dated assets. |
| Netflix-style top bar (search icon, Movies default, Shows, Music) + category-tile first row (genres ranked by asset count, no artwork, no "liked", no "Categories" section label — #352); replaced the filter sidebar in #324 | Complete | Complete | Catalog buttons, genre tiles and shelves use the measured Fire TV proportions. Roku uses shader-based corner radii when the device supports them. Genre tiles open the full grid. |
| Search (submit-only, not live-filter; opened from the top-bar search icon as a popup, spans all kinds) | Complete | Partial | Submit-only search spans Movies/Shows/Music, including raw and scraped titles, artists, albums, and show names. The selected tab is suspended while the query is active. Results use Top Rated shelves for movies, shows, and artists, with genre shelves when six or more matching cards qualify. Clear restores the selected tab. Roku uses its native keyboard. |
| "Browse All" grids (alphabetical) | Complete | Partial | Five-column lazy grids for movies, shows and artists, sorted alphabetically with leading “The” omitted from the sort key. The origin title and selection survive Back. Hover previews are pending. |
| Genre-filtered full grid | Complete | Complete | Selecting a genre opens its titled Browse All grid and preserves the focused tile when returning. |
| Live catalog change-feed (long-poll delta) | Complete | Not implemented | `CatalogTask` does one full `/catalog/manifest` fetch per screen visit, no `.gz`, no `/catalog/changes` delta polling — documented v1 simplification, real bandwidth cost on a large library |
| Catalog cache (offline/warm-start paint) | Complete (files) | Not implemented | Every catalog visit is a fresh network fetch |
| Hover/browse preview playback | Complete | Partial | Movies and shows warm the stream at two seconds and start at four seconds or when ready, whichever is later. Both shelves and grids use the shared preview node. Shelves move neighboring cards aside and grids keep their slots while the preview expands from the corresponding left, center or right anchor. Roku applies the width change without Fire TV’s transition animation. |
| Movie detail screen | Complete | Partial | Fire TV layout, year, genres, cast, overview, action buttons and Extras appear on the Roku. The real-device suite opens details and checks key controls. Visual and behavior comparisons remain for report and playback. |
| Movie detail Extras | Complete | Complete | Both clients group by `parent_entry_key`. Roku extras are playable buttons (kind • title, up to ten, horizontal scroll), matching Fire TV's play-from-detail. |
| Show → season → episode navigation | Complete | Partial | Seasons, Specials, and a Featurettes entry when present on the left. The continuous episode and extras list is on the right. Hardware smoke coverage checks both panes and Back; featurette and special fixtures still need dedicated assertions. |
| Artist → album → track navigation | Complete | Complete | The highlighted album controls the cover and right-side track list. The hardware test enters tracks and starts the Roku music player. |

## Playback

| Feature | Fire TV | Roku | Notes |
|---|---|---|---|
| Direct-play (Range-served bytes) | Complete | Partial | The hardware suite confirms advancing video and direct FLAC audio. Broader container, codec and resume coverage is pending. |
| HLS adaptive/remux playback | Complete | Partial | Implemented (`streamFormat="hls"`); fMP4/CMAF + `EVENT` playlist compatibility is the single highest flagged risk — validate on real Roku hardware first, see platform-notes/roku.md |
| Resume from saved position | Complete | Complete | Same HLS-offset-vs-direct-`PlayStart` split as Fire TV, same 95% watched threshold, same "watched always restarts at 0" rule |
| Session negotiation discipline (`/stop` on every teardown) | Complete | Complete | `PlaybackTask`'s `stop` operation fires on every exit path (Back, playback finished) in `PlayerScreen.teardown()` |
| Capability profile sent with negotiation | Real device probe, union-with-baseline | Partial | `Swarm.Capability.Baseline()` is always the static baseline — no real `roDeviceInfo` decode probe yet. Safe by construction (under-advertising only costs an unnecessary server transcode) but not yet optimal |
| Pause overlay (metadata, cast, recommendations, playback bar) | Complete | Partial | Icon transport row, audio and subtitle selectors, episode Seasons and Next, report picker, and locally ranked More like this. The Roku uses native track selection, keeps 15-second seeks paused and coalesces repeat presses. Audio Boost is unavailable on Roku outputs and seek thumbnail previews are pending. |
| Rewind/fast-forward scrubbing (15 s steps, hold to scrub, timeline bar + scene preview) | Complete | Partial | Roku's pause overlay updates the timeline in 15-second steps and coalesces repeat presses. The device test verifies the HLS player stays paused after a seek. Scene thumbnails remain pending. |
| Skip intro / recap / credits markers | Complete | Complete | Both clients read `skip_segments`. Skip intro and movie "Skip credits" still need a marker with a real end. The "Credits" / "Recap" labels accept an open-ended credits marker inside the shared end window (last 10 minutes and past halfway, #536). Roku has no separate recap button; Fire TV doesn't either — recap is a label. |
| "Up next" continue overlay + countdown autoplay | Complete | Complete | Same trigger/order/dismiss rules (#541). Roku's card now includes the next-episode artwork thumbnail (backdrop, poster fallback). |
| Next-episode preload | Complete | Not implemented | |
| Buffering-triggered quality recovery | Complete | Not implemented | |
| Audio/subtitle track selection | Complete | Partial | Roku uses native Video tracks and attaches server WebVTT sidecars. The device suite covers the pause screen and Seasons navigation; choosing specific source tracks still needs dedicated fixture coverage. |
| Session-expiry recovery (renegotiate on stale 404) | Complete | Not implemented | |
| Music playback screen (lyrics, shuffle, repeat) | Complete | Partial | Dedicated SceneGraph Audio player with FLAC/MP3 capabilities, track queue, album shuffle, previous/next, like, artwork, and lyrics when supplied in the negotiation response. Library-wide shuffle, repeat and additional format coverage are pending. |
| Music minimize to mini-player (Back semantics) | Complete | Partial | Back minimizes and the dock can reopen or stop the same Audio node. Roku also accepts the remote Play button to reopen it; the dock receives directional focus from the end of catalog rows or the track list. |
| Music track preload / gapless auto-advance | Complete | Not implemented | |
| Client-error reporting on playback failure | Complete | Not implemented | `/errors/report` is documented in http-client-contract.md but no client call site exists yet |
| Audio focus (never heard over another app) | Complete | Complete | Fire TV (#691): every player uses Media3 focus handling. Permanent loss or a refused request leaves playback paused; brief loss pauses or ducks and recovers; pause, stop and close release focus; silent previews take none. Roku needs no code: its OS runs one channel at a time and has no background audio from other apps, so the defect cannot occur. |

## Device preferences & state

| Feature | Fire TV | Roku | Notes |
|---|---|---|---|
| Settings: server URL, device name | Complete (editable) | Partial | General edits the local device name and saves a reachable HTTPS SWARM service URL. LAN servers lists discovered servers and routes selection into pairing. The URL check covers service health; Roku activation, STUN signaling, and off-LAN playback are pending. |
| Kid Mode (PIN, rules, single-chokepoint filter) | Complete | Partial | The Family tab protects media-type, genre and rating rules behind a four-digit PIN. The Catalog Task applies the rules before grouping assets, which also gates search, previews, grids and recommendations. The hardware test opens the PIN dialog; applying and reverting a rule still needs dedicated coverage. |
| Watch state persistence (95% threshold) | Complete | Deviation | Roku and Fire TV record the normalized show title, season, and episode so saved progress survives a replacement encode. Roku caps watch state at 500 entries and uses it to populate Continue Watching. |
| Watchlist persistence | Complete | Deviation | `Swarm.Registry` watchlist functions implemented (movie-only key shape so far, `"movie:<fingerprint>"`), **LRU-capped at 300 entries** |
| Likes persistence | Complete | Deviation | `Swarm.Registry.IsLiked`/`SetLiked` + best-effort server round-trip (`LikeTask`), **LRU-capped at 500 entries** |
| Resolved-problem notifications inbox | Complete | Partial | The Notifications tab loads and dismisses server notifications and shows the count on its tab. The paired hardware test reaches the empty inbox. A known resolved-report fixture is pending. |
| Client-error reporting (auto + user-initiated) | Complete | Not implemented | |
| Client-error local retry queue (cap ~20) | Complete | Not implemented | |

## Images

| Feature | Fire TV | Roku | Notes |
|---|---|---|---|
| Authenticated artwork fetch | Complete | Complete (Deviation in mechanism) | `ArtworkTask` fetches via `roUrlTransfer` (bearer header) into `cachefs:/artwork/`, `PosterTile` reads the local file — `Poster` has no HTTP-header support, so this bridge is required, not optional |
| Artwork TTL cache (30 days, refresh-on-hit-only) | Complete | Deviation | v1 is unconditional "reuse if the cachefs file already exists," no TTL/expiry bookkeeping — `cachefs:/` is already OS-evictable, so this degrades gracefully but never proactively refreshes stale art |
| Artwork retry + fallback (artist photo → album cover) | Complete | Not implemented | A failed fetch just leaves the placeholder showing, no retry/backoff |
| Shelf-scroll artwork prefetch (bounded pool) | Complete (`PREFETCH_AHEAD = 4`) | Not implemented | Each visible `PosterTile` fetches its own artwork independently, naturally bounded by how many tiles exist (10/shelf) rather than an explicit 4-concurrent pool |
| Branded placeholder art (always drawn under real art) | Complete | Partial | `PosterTile` shows a flat colored rectangle placeholder, not the branded mascot/movie-camera art (no ported image assets yet) |

## UX chrome

| Feature | Fire TV | Roku | Notes |
|---|---|---|---|
| Shared palette / button interaction language | Complete | Complete | `Theme.bs` ports every `Swarm*` hex value exactly; `SwarmButton` implements the white/cyan/gold sequence |
| Toast/notification host (3 severities, cap 4) | Complete | Complete | `ToastHost`/`ToastRow`, same durations (4/5/7s), same cap, same auto-dismiss-and-remove-self behavior; visual polish (slide/fade animation) not yet ported |
| Ask Buzz recommendation flow | Complete | Partial | The hardware suite opens and exits the mode picker. Roku renders server-driven recommendations and hands playback to the selected item. Voice assets and automated recommendation assertions remain pending. |
| Loading indicator + themed message rotation | Complete (50-message rotation + GIF) | Partial | `LoadingScreen` shows one static message, no rotation, no animated asset |
| Exit-confirm modal | Complete | Not implemented | |
| Keep-awake during active playback only | Complete | Not implemented | No explicit keep-awake call yet (worth checking whether the `Video` node's own playing state already covers this on Roku before adding one) |
| Pause when HDMI is disconnected, TV switches input or turns off, and stay paused (#692) | Complete (`OnHdmiOutputRemoved`; no HDMI output, e.g. a TV with Fire TV built in, is never affected) | Not implemented | Roku has no HDMI handling. Not confirmed on hardware whether Roku OS already stops playback, so it was left unchanged; if it does not, `roHdmiStatus` is the likely hook |
| Two-tier catalog Back (scroll to top bar, then exit) | Complete | N/A | No top bar/search yet in this pass |
| Two-tier player Back (video pause-then-exit; music minimize) | Complete | Complete | Video opens the pause overlay before exiting. Music Back minimizes, and Close stops playback. |

## Server/protocol surface consumed by the client

| Feature | Fire TV transport | Roku transport | Notes |
|---|---|---|---|
| Catalog/artwork/playback API | QUIC (`PeerRequest`) via loopback proxy | Plain HTTP to `http_media.rs` (`:8546`) | Same payload shapes both ways — see http-client-contract.md. Roku's TLS listener (`:8547`) is implemented server-side and the client persists `httpCaPem` from pairing, but v1's `Swarm.Http` calls all still default to the plain-HTTP path — the pinned-TLS call path (`GetPinned`/`PostJsonPinned`) exists but is not yet the one actually used end-to-end |
| Pairing | Raw NDJSON (`lan.rs`) or STUN activation | `/pair/begin` + `/pair/poll` | Different protocols, same product outcome — fully implemented on Roku |
| Capability profile | `MediaCodecList`/`Display` probe | Static baseline only | See "Capability profile sent with negotiation" above |

---

## Recorded intentional platform-specific deviations

A deviation is only "intentional" once it has a row here with a reason. An
undocumented difference discovered later during a parity review must either become a bug
(fix it) or get promoted to a documented deviation (record why) — it can never stay silent.

| Behavior | Fire TV | Roku | Why |
|---|---|---|---|
| Remote/off-LAN server transport | QUIC hole-punch or the server's open router port | Public demo only: HTTPS to its published address. Users' own servers: not yet built (planned: TLS-passthrough relay) | No QUIC in BrightScript; a relay is the only way to preserve the "server never sees plaintext" promise for a device with no other path to a server (see plan/issue #54) |
| Demo identity | Certificate fingerprint; QUIC | SHA-256 of a random 256-bit secret registered as the fingerprint; the secret is the demo server's bearer token | Roku has no client certificate |
| LAN pairing protocol | Raw NDJSON over TCP (`lan.rs`) | HTTP JSON (`/pair/begin`/`/pair/poll`) | Roku has no client cert to present; the HTTP flow mints a bearer token instead |
| Server discovery mechanism | `NsdManager` (OS mDNS) | Hand-rolled DNS-SD over `roDatagramSocket` | No mDNS API on Roku |
| Durable per-item state (watch/likes/watchlist/notifications) | Unbounded (Room/SharedPreferences) | LRU-capped (registry ~32KB/section; 500/500/300/100 entry caps respectively) | Roku registry has a hard size ceiling; Fire TV's storage does not |
| Media→player bridge | `PeerLoopbackProxy` (local HTTP↔QUIC translation) | None — `Video` node consumes server HTTP(S) URLs directly | Roku's player already speaks HTTP; the bridge only exists to work around QUIC |
| Client identity | Long-lived self-signed keypair, cert fingerprint pinned at registration | `roDeviceInfo.GetChannelClientId()` (device-level) + server-issued opaque bearer token (per pairing) | Roku's transport has no mTLS peer-identity concept to anchor a cert to |
| Transport controls UI | Media3 native `PlayerView` controller | Bare `Video` node, OK toggles play/pause | No built-in controller equivalent used yet; also avoids porting Fire TV's own #154-class "native controller keeps focus after hiding" bug class by construction |
| Artwork delivery to the image widget | Coil loads authenticated URL directly | Task fetches → `cachefs:/` → `Poster` reads local file | `Poster` has no HTTP header support |
| Show/artist selection in the catalog shelf | Opens season/episode or album/track navigation | Opens `SeasonsScreen` / `AlbumsScreen` (same two-pane layouts) | Former v1 scope cut (played first episode/track directly) now closed; both intermediate screens built |

## How to update this file

1. Any change to a feature/behavior on any client: update that client's status cell in the
   same change.
2. Marking something a **Deviation** requires adding (or already having) a row in the
   deviation table above with a real reason — "ran out of time" is not a deviation reason,
   it's a **Not implemented** status plus a follow-up issue.
3. See [[swarm-cross-client-parity]] for the full procedure and the rule this file exists
   to serve.
