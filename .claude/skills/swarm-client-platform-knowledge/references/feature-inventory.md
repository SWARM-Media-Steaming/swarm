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

The Android column is the phone and tablet app in `clients/mobile` (#709). It
shares Fire TV's connection, catalog, Kid Mode and grouping code, and is tested
on fakes, on Robolectric and against a small Rust server. **It has not been run
on a real phone or tablet yet**, so read "Complete" there as "built and covered
by those tests". See [its platform notes](platform-notes/android-mobile.md).

The iOS column is the iPhone and iPad app (#740). It shares the Compose screens
and rules with Android. The iOS workflow runs the shared tests and a simulator
test with a pinned Rust peer. The entries describe the implementation, pending
simulator and hardware verification. See [iOS notes](platform-notes/ios.md).
Its reference is the Android column, not Fire TV: it must match the Android app
as closely as possible, and every difference needs a row in the deviation table
with a reason iOS forces. See the
[mobile parity rule](../../../rules/mobile-parity.md).

## Core connectivity

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Approval code from the SWARM service | Complete | Complete | Complete | Complete | The first screen shows a code by itself, with nothing to press, and so does adding another server. Any SWARM Server takes it, at home or away. The rules live once in `ServerCodes` (core): the code survives leaving the screen, a new one replaces an expired one, and when the service can't be reached a server on the home network gives the code instead. So these apps show no list of servers to add. Roku does the same in `ServerCodeTask`, with two differences its HTTP transport forces: it reaches a server only on the home network, and a server older than the roster secret (see the HTTP contract) asks for a second code of its own. |
| Code text names both places to enter it | Complete | Complete | Complete | Complete | "Enter this code in SWARM Server under My Devices, or at stun.swarm-media.tv." A code from a home server also names that server (#905). `ServerCode.instructions` (core) for Fire TV, Android, iPhone and iPad, `ServerCodeText.bs` for Roku. Approval on the account page needs nothing from the client: it is waiting for the same code either way. A Roku approved there still plays only on the home network, and the page says so. |
| Demo server onboarding | Complete when the service reports availability | Complete when the service reports availability (#677) | Complete when the service reports availability. Offered on the first screen and when adding a server until this device joins a server through SWARM, as on Fire TV | Complete when the service reports availability. Offered on the first screen and when adding a server until this device joins a server through SWARM, as on Fire TV | Same button, screens and messages (`DashboardScreen`, `DemoTask`, `source/Demo.bs`). Fire TV reaches the demo over QUIC; Roku over HTTPS with a secret whose hash is its demo membership. Needs the demo server's HTTPS front end. Real-device check against the live demo is still required before Roku submission. |
| Use several media servers at once | Complete | Not implemented | Complete | Complete | **Gap, tracked** (#597). Fire TV loads the device list of every server that approved it, plus servers paired on the LAN, and lists each once by certificate in **My Servers** (`mergeRosters`, `myServerRows`). There is no switching. Roku keeps one saved connection. Any Roku work must keep servers independent: adding, removing or losing one never affects another. |
| Add / remove one server | Complete | Partial | Complete | Complete | Fire TV removes a server through SWARM and on the LAN in one step, leaving the rest alone. Roku keeps one server: **Use another server** shows a code and replaces it only once the new one is connected, and **Remove this server** is on My Servers (#687). |
| LAN discovery (mDNS) | Complete (`NsdManager`) | Complete | Complete (`LanDiscoveryManager`, shared with Fire TV) | Bonjour with a Settings prompt on denial | `Swarm.Mdns` uses DNS-SD over `roDatagramSocket`. Roku asks it only when the SWARM service gives no code. |
| LAN pairing | Complete (raw NDJSON, `lan.rs`) | Complete | Complete | NDJSON through SwarmMobile | Roku uses `/pair/begin` and `/pair/poll` in `ServerCodeTask`, only when the SWARM service gives no code or an older server wants a code of its own. |
| A server approved at home also works away, without a second code | Complete | Not applicable | Complete | Complete | #907. The rules live once in `AwayAccess` (core) and each app supplies an `AwayAccessHost`. It runs in the background while connected at home with nothing playing, and waits longer after each failure. The phone apps show "Works on your home network only" and **Use away from home** only until it is done. A device whose only sign-in is the public demo isn't upgraded, because that would end the demo. Roku doesn't use this connection. |
| Remote (off-LAN) server reach | Complete (QUIC hole-punch, and at the same time straight to a port open on the server's router when it offers one, #711) | Demo server only | Complete, the same way as Fire TV (one shared `PunchConnect.kt`). Reconnects by itself after a change between Wi-Fi and mobile data and on return to the app | QUIC, forwarded port or punch, including DNS64 /96 | **Gap, tracked** for users' own servers: the server issues TLS (CA + leaf, `http_media_tls_bind`/`:8547`), but the relay that would let Roku *reach* a server with no direct network path is not built. The public demo server is the one exception: it has a public HTTPS address (#677). The router port (#711) changes nothing here: it carries only QUIC, which Roku can't speak, and the server never opens its HTTP ports. |
| Manual server address entry | Complete | Complete | Complete | Complete | Offered only while the device can't get a code: the service is out of reach and no server is found at home. Roku takes home addresses only. |
| Disconnect / reconnect a server | Complete (per server) | Partial | Complete (per server, reconnects by itself) | Complete (per server, reconnects by itself) | Roku has one saved server at a time, removed through `AppState.forgetServer` (#687), which stops playback and returns to the first screen with no history. Fire TV checked for #687: **Remove this server** stays reachable from the library through My Servers. |
| Dashboard presence refresh (10s poll) | Complete | Not implemented | Complete without the poll: the change feed shows at once when a server goes away, and one out of reach is tried again every 15 s and on return to the app | Complete without the poll: the change feed shows at once when a server goes away, and one out of reach is tried again every 15 s and on return to the app | |
| SWARM service outage vs. server offline messaging | Complete — a failed roster fetch shows "Can't reach the SWARM service" (`Dashboard.serviceUnreachable`), a server that is off is listed as offline, one the TV failed to reach as unreachable, and only a TV with no servers is told to add one; servers this TV can see over mDNS stay online through a roster outage | Not implemented | Complete | Complete | **Gap, tracked with "Remote (off-LAN) server reach"**: Roku never reads the SWARM roster today, so it cannot hit this failure. Whoever builds Roku's SWARM path must show the same distinct messages (service down / server offline / no servers yet) — one "no servers" line for all three sent people debugging the wrong thing. |
| Say why a server can't be reached: offline, service down, server off, **online but not answering**, **network blocking the connection**, or no longer approved | Not implemented | Not implemented | Complete | Complete | **Gap, tracked** (#709). The rules and wording are shared code (`core/connect/ConnectionFailure.kt`), so Fire TV needs only to collect the attempt's facts and show the message. Fire TV tells the service being down from a server being off, but reports a blocked network as an unreachable server. Roku has no remote connection to be blocked yet. "Offline" is only said when the service lists the server as offline or reports `peer_offline`, or a home-only server stays silent; a silent server listed as online is "online but didn't answer" (#808). |
| Reopen the SWARM service link when the device changes network | Not implemented | Not applicable | Complete | Complete | **Gap, recorded in #808**: Fire TV keeps one signaling session and watches no network changes for it, so a TV that moves networks (or whose session dies silently) can offer over a dead link. Roku has no signaling session. |
| Lower quality on mobile data (720p, 4 Mbps), with an "Original quality" setting | N/A | N/A | Complete | Complete | TVs have no mobile data. Applied after the real capabilities are known (`DataLimit.kt`). |
| Playback in the background | N/A | N/A | Complete (music) | Music with lock screen and headset controls | Lock screen, notification and headset controls through `MediaSessionService`. Video ends and keeps its place. |
| LAN server status wording, and Browse when a paired server is found | Complete | Partial | Complete | Complete | Roku's My Servers says Connected or Offline for its one server and offers Browse library when it answers. Fire TV also distinguishes Disconnected. |
| Device/app-build testing mode (debug builds) | Complete | Not implemented | Not implemented | Not implemented | Lower priority — dev/QA convenience, not user-facing |
| Back on the home screen exits | Complete | Complete | Complete, closes straight away (deviation) | Deviation (iOS swipe back within the app) | iOS leaves the app through the system Home gesture. |

## Catalog & browsing

On Android and iOS, shelf and grid cards use artwork, and screen readers hear the title and any details line.
The title appears inside the picture area while artwork loads or when it is unavailable.
Continue Watching keeps its progress bar and viewing details below the artwork.

On Roku a card in the library is only its picture, in every row and for films, shows
and music alike, at the owner's request (2026-12-28). Continue Watching adds just the
progress bar. A card without a picture has its title inside the box. Fire TV does the
same for films and shows, but still writes the artist and album count below music.

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Merged multi-server catalog | Complete | Not implemented | Complete | Complete | Roku v1 talks to exactly one paired server (see "Use several media servers at once" above). Fire TV loads servers side by side, shows each as it arrives, names any it can't reach, and falls back to another server that holds the same file. |
| Movies shelf | Complete (+ genre sub-shelves; top-level row titled "Top Rated") | Complete | Complete | Complete | Movies has ranked category tiles, Recently Added, Top Rated, and the first three populated genre shelves. Each poster row supports Browse All. Continue Watching and Watchlist appear when populated. |
| Shows shelf (grouped) | Complete (+ genre sub-shelves; top-level row titled "Top Rated") | Complete | Complete | Complete | Shows mirrors Movies and groups the catalog by series. Each genre needs six distinct shows before it gets a shelf. |
| Music/artist shelf (grouped) | Complete (+ genre sub-shelves; top-level row titled "Top Rated") | Partial | Complete | Complete | Portrait artist cards show album count and lead to the album/track browser. Dedicated genre rows are pending. |
| Continue Watching row (cap 6) | Complete | Complete | Complete, plays at once instead of opening paused (deviation) | Complete, plays at once instead of opening paused (deviation) | Latest first, capped at six, grouped by show on the Shows tab. Opens playback paused at the saved position. |
| Watchlist row | Complete | Complete | Complete | Complete | Movies and Shows have separate alphabetized rows. Watched titles are omitted. |
| Recently Added row (server `added_at_ms`, newest first) | Complete | Complete | Complete | Complete | Portrait shelves on all tabs. Shows and artists are ranked by their newest episode or track. Hidden when the selected view has no dated assets. |
| Netflix-style top bar (search icon, Movies default, Shows, Music) + category-tile first row (genres ranked by asset count, no artwork, no "liked", no "Categories" section label — #352); replaced the filter sidebar in #324 | Complete | Complete | Deviation (bottom navigation, or a side rail on wide screens). Genre chips head each tab | Deviation (bottom navigation, or a side rail on wide screens). Genre chips head each tab | Catalog buttons, genre tiles and shelves use the measured Fire TV proportions. Roku uses shader-based corner radii when the device supports them. Genre tiles open the full grid. |
| Search (submit-only, not live-filter; opened from the top-bar search icon as a popup, spans all kinds) | Complete | Partial | Partial: filters while typing (deviation), shows one shelf each for movies, shows and music and no genre shelves | Partial: filters while typing (deviation), shows one shelf each for movies, shows and music and no genre shelves | Submit-only search spans Movies/Shows/Music, including raw and scraped titles, artists, albums, and show names. The selected tab is suspended while the query is active. Results use Top Rated shelves for movies, shows, and artists, with genre shelves when six or more matching cards qualify. Clear restores the selected tab. Roku uses its native keyboard. |
| "Browse All" grids (alphabetical) | Complete | Partial | Complete, with columns that follow the width | Complete, with columns that follow the width | Five-column lazy grids for movies, shows and artists, sorted alphabetically with leading “The” omitted from the sort key. The origin title and selection survive Back. Hover previews are pending. |
| Genre-filtered full grid | Complete | Complete | Complete | Complete | Selecting a genre opens its titled Browse All grid and preserves the focused tile when returning. |
| Live catalog change-feed (long-poll delta) | Complete | Not implemented | Complete | Complete | No `/catalog/changes` polling while the app is open — documented v1 simplification. `CatalogTask` fetches the full manifest (gzip) only when the thumbprint differs from the saved copy |
| Catalog cache (offline/warm-start paint) | Complete (files) | Partial (warm start only) | Complete (`AndroidCatalogCache`, shared with Fire TV) | Files in the app’s cache directory | Roku keeps the prepared catalog in `cachefs:/`, shows it at launch and downloads again only when the thumbprint changes. It does not browse with no server |
| Saved library on screen before connecting at startup | Complete (#781): painted before any network answer for SWARM and home-network TVs, live data merges in place without moving focus, stays with the "Can't reach …" notice when no server answers, leaves when the service removed the TV or its demo ended | Partial: shows the stored catalog at launch, but not with no server | Partial: holds the first library load up to 4 seconds for the SWARM service (`SERVICE_HEAD_START_MS`) | As Android | **Gap, recorded by #781**: phones and Roku were left unchanged. Fire TV saves its last server list (`roster_server`) to find the library again, so a TV updated to this version paints early from its second start. |
| Hover/browse preview playback | Complete | Partial | Deviation (none: a touch screen has no hover) | Deviation (none: a touch screen has no hover) | Movies and shows warm the stream at two seconds and start at four seconds or when ready, whichever is later. Both shelves and grids use the shared preview node. Shelves move neighboring cards aside and grids keep their slots while the preview expands from the corresponding left, center or right anchor. After 30 seconds, or when the stream ends sooner, the card goes back to its artwork and stays there until focus moves. Roku applies the width change without Fire TV’s transition animation. |
| Movie detail screen | Complete | Partial | Complete | Complete | Fire TV layout, year, genres, cast, overview, action buttons and Extras appear on the Roku. The real-device suite opens details and checks key controls. Visual and behavior comparisons remain for report and playback. |
| Movie detail Extras | Complete | Complete | Complete | Complete | Both clients group by `parent_entry_key`. Roku extras are playable buttons (kind • title, up to ten, horizontal scroll), matching Fire TV's play-from-detail. |
| Show → season → episode navigation | Complete | Partial | Complete, as one page with season chips | Complete, as one page with season chips | Seasons, Specials, and a Featurettes entry when present on the left. The continuous episode and extras list is on the right. Hardware smoke coverage checks both panes and Back; featurette and special fixtures still need dedicated assertions. Long shows read watch history once and build only the episode rows near the screen (#777, not yet tried on a real Roku). |
| Artist → album → track navigation | Complete | Complete | Complete, as one page per artist | Complete, as one page per artist | The highlighted album controls the cover and right-side track list. The hardware test enters tracks and starts the Roku music player. |

## Playback

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Direct-play (Range-served bytes) | Complete | Partial | Complete | Complete | The hardware suite confirms advancing video and direct FLAC audio. Broader container, codec and resume coverage is pending. |
| HLS adaptive/remux playback | Complete | Partial | Complete | Complete | Implemented (`streamFormat="hls"`); fMP4/CMAF + `EVENT` playlist compatibility is the single highest flagged risk — validate on real Roku hardware first, see platform-notes/roku.md |
| Resume from saved position | Complete | Complete | Complete | Complete | Same HLS-offset-vs-direct-`PlayStart` split as Fire TV, same 95% watched threshold, same "watched always restarts at 0" rule |
| Resume after a server restart | Media3 retries and reopens expired sessions | Reopens the interrupted title once | Media3 retries and reopens expired sessions | AVPlayer checks for an expired session through the proxy | A server update can interrupt playback. Recover at the current position, keeping a paused video paused. Roku waits for the old video session's release before negotiating another. |
| Session negotiation discipline (`/stop` on every teardown) | Complete | Complete | Complete | Complete | `PlaybackTask`'s `stop` operation fires on every exit path (Back, playback finished) in `PlayerScreen.teardown()` |
| Capability profile sent with negotiation | Real device probe, union-with-baseline | Complete (not yet verified on hardware) | Real device probe on a phone baseline (no AC-3 unless the device decodes it), then the mobile data limit | Conservative AVPlayer profile, MP4 and HLS | Roku uses `roDeviceInfo` and the connected display to add HEVC, 4K and HDR. Its one-time H.264 retry keeps the seek position and applies to that title until the app closes (#779). |
| Pause overlay (metadata, cast, recommendations, playback bar) | Complete | Partial | Deviation (touch controls; no recommendations or Audio Boost) | Deviation (touch controls; no recommendations or Audio Boost) | Icon transport row, audio and subtitle selectors, episode Seasons and Next, report picker, and locally ranked More like this. The Roku uses native track selection, keeps 15-second seeks paused and coalesces repeat presses. Audio Boost is unavailable on Roku outputs and seek thumbnail previews are pending. |
| Rewind/fast-forward scrubbing (15 s steps, hold to scrub, timeline bar + scene preview) | Complete | Complete | Partial: 15 s buttons and a draggable bar, no scene preview | Partial: 15 s buttons and a draggable bar, no scene preview | Roku winds in 15-second steps while playing, with a timeline bar and hold to wind, and on the pause overlay. Instant replay goes back 12 seconds. Repeat presses make one seek. The device test verifies the HLS player stays paused after a seek. Scene pictures come from the server's `/frame/{entry_key}/{secs}`, for direct play and HLS, and also on the pause screen, on Fire TV and Roku. |
| Recovery from a player that froze for good | Complete | Complete, by other means | Not implemented | Not implemented | Fire TV restarts its own process and resumes at the same spot (`FrozenPlayback.kt`). Seen only on Fire TV, where the hung player keeps the TV's single Dolby output. The Android phone app could hang the same way, but this has not been seen. On iOS the system owns the player. On Roku it does too, so the app cannot restart it: a video that loads for 20 seconds after it has played gets a new session at the same place, and a second time within two minutes shows "This couldn't be played." |
| Skip intro / recap / credits markers | Complete | Complete | Complete | Complete | Both clients read `skip_segments`. Skip intro and movie "Skip credits" still need a marker with a real end. The "Credits" / "Recap" labels accept an open-ended credits marker inside the shared end window (last 10 minutes and past halfway, #536). Roku has no separate recap button; Fire TV doesn't either — recap is a label. |
| "Up next" continue overlay + countdown autoplay | Complete | Complete | Partial: same rules and countdown, the card has no artwork | Partial: same rules and countdown, the card has no artwork | Same trigger/order/dismiss rules (#541). Roku's card now includes the next-episode artwork thumbnail (backdrop, poster fallback). |
| Next-episode preload | Complete | Not implemented | Not implemented | Not implemented | |
| Starting quality of converted video depends on how the server was reached | Complete | Not implemented | Not implemented | Not implemented | Fire TV (#782): when the QUIC connection that negotiated the stream dialed a private, unique-local or link-local address, the player starts on the best rendition; otherwise, or when unknown, it assumes at most 2 Mbps (`initialBitrateEstimate`). Android phone: no starting assumption set, so Media3's own network-type and country estimate applies. iPhone/iPad: no starting hint, only `preferredPeakBitRate` = the server's ceiling, so AVPlayer chooses the first variant itself. Roku: its player's own default. The phone behavior was read from the code, not measured. |
| Buffering-triggered quality recovery | Complete | Not implemented | Not implemented | Not implemented | |
| Audio/subtitle track selection | Complete | Partial | Complete | AVFoundation and external WebVTT | Roku uses native Video tracks and attaches server WebVTT sidecars. The device suite covers the pause screen and Seasons navigation; choosing specific source tracks still needs dedicated fixture coverage. |
| Session-expiry recovery (renegotiate on stale 404) | Complete | Not implemented | Complete | Complete | |
| Music playback screen (lyrics, shuffle, repeat) | Complete | Partial | Complete | Complete | Dedicated SceneGraph Audio player with FLAC/MP3 capabilities, track queue, album shuffle, previous/next, like, artwork, and lyrics when supplied in the negotiation response. Library-wide shuffle, repeat and additional format coverage are pending. |
| Music minimize to mini-player (Back semantics) | Complete | Partial | Complete | Complete | Back minimizes and the dock can reopen or stop the same Audio node. Roku also accepts the remote Play button to reopen it; the dock receives directional focus from the end of catalog rows or the track list. |
| Music track preload / gapless auto-advance | Complete | Not implemented | Complete (prepared in the last 60 s of a song) | AVQueuePlayer | |
| Client-error reporting on playback failure | Complete | Not implemented | Complete | Complete | `/errors/report` is documented in http-client-contract.md but no client call site exists yet |
| Audio focus (never heard over another app) | Complete | Complete | Complete, and pauses when headphones are unplugged | AVAudioSession interruptions and route changes | Fire TV (#691): every player uses Media3 focus handling. Permanent loss or a refused request leaves playback paused; brief loss pauses or ducks and recovers; pause, stop and close release focus; silent previews take none. Roku needs no code: its OS runs one channel at a time and has no background audio from other apps, so the defect cannot occur. |

## Device preferences & state

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Settings: device name | Complete | Complete | Complete | Complete | The SWARM service address is built into every app (`https://stun.swarm-media.tv`) and isn't shown or editable. |
| Kid Mode (PIN, rules, single-chokepoint filter) | Complete | Partial | Complete. Widening a rule takes effect at once (deviation) | Complete. Widening a rule takes effect at once (deviation) | The Family tab protects media-type, genre and rating rules behind a four-digit PIN. The Catalog Task applies the rules before grouping assets, which also gates search, previews, grids and recommendations. The hardware test opens the PIN dialog; applying and reverting a rule still needs dedicated coverage. When a corrected rating newly blocks an open title, Fire TV and the phone apps leave its page; Fire TV also stops it if it is playing, which the phone apps do not do yet. New rules stop what they block, minimized music included, and cover the library behind it, on Fire TV and the phone apps. |
| Watch state persistence (95% threshold) | Complete | Deviation | Complete | Complete | Roku and Fire TV record the normalized show title, season, and episode so saved progress survives a replacement encode. Roku caps watch state at 500 entries, drops the least useful records when the registry is nearly full (#786), and uses it to populate Continue Watching. |
| Watchlist persistence | Complete | Deviation | Complete | Complete | `Swarm.Registry` watchlist functions implemented (movie-only key shape so far, `"movie:<fingerprint>"`), **LRU-capped at 300 entries** |
| Likes persistence | Complete | Deviation | Complete | Complete | `Swarm.Registry.IsLiked`/`SetLiked` + best-effort server round-trip (`LikeTask`), **LRU-capped at 500 entries** |
| Resolved-problem notifications inbox | Complete | Partial | Complete | Complete | The Notifications tab loads and dismisses server notifications and shows the count on its tab. The paired hardware test reaches the empty inbox. A known resolved-report fixture is pending. |
| Client-error reporting (auto + user-initiated) | Complete | Not implemented | Complete | Complete | The demo server refuses reports. The Android app says so and sends none. Fire TV still says the report is sent, queues it and drops its connection to the demo: **gap, tracked** (#709). |
| Client-error local retry queue (cap ~20) | Complete | Not implemented | Complete | Complete | Kept in memory, so closing the app drops it. |

## Images

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Authenticated artwork fetch | Complete | Complete | Complete | Coil via Rust proxy | Roku: `Swarm.Http.ShowPicture` gives the `Poster` an `roHttpAgent` with the bearer header. No picture goes through a file |
| Artwork TTL cache (30 days, refresh-on-hit-only) | Complete | Deviation | Deviation (kept by version tag, so changed art is fetched at once) | Deviation (kept by version tag, so changed art is fetched at once) | Roku keeps pictures as long as its own image cache does; the app stores none |
| Artwork retry + fallback (artist photo → album cover) | Complete | Partial: three retries, no fallback | Partial: an artist without a photo shows an album cover, no retry | Partial: an artist without a photo shows an album cover, no retry | Roku asks again after 0.7, 1.4 and 2.1 seconds, as Fire TV does, then keeps the placeholder |
| Shelf-scroll artwork prefetch (bounded pool) | Complete (`PREFETCH_AHEAD = 4`) | Complete | Not implemented | Not implemented | Roku loads at most six pictures at once, the tiles on screen first and three past them |
| Branded placeholder art (always drawn under real art) | Complete | Complete | Partial: the title on a plain card | Partial: the title on a plain card | Fire TV and Roku: a blue clapperboard and the title for films and shows. Music: a blue note and the artist on Roku, the bee on Fire TV |

## UX chrome

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Shared palette / button interaction language | Complete | Complete | Complete (white, gold while pressed, cyan for what is selected) | Complete (white, gold while pressed, cyan for what is selected) | `Theme.bs` ports every `Swarm*` hex value exactly; `SwarmButton` implements the white/cyan/gold sequence |
| Toast/notification host (3 severities, cap 4) | Complete | Complete | Complete | Complete | `ToastHost`/`ToastRow`, same durations (4/5/7s), same cap, same auto-dismiss-and-remove-self behavior; visual polish (slide/fade animation) not yet ported |
| Ask Buzz recommendation flow | Complete | Partial | Not implemented (left out of the first version, #709) | Not implemented (left out of the first version, #709) | The hardware suite opens and exits the mode picker. Roku renders server-driven recommendations and hands playback to the selected item. It asks `GET /buzz` over HTTP, which servers up to 0.4.60 do not answer. Voice assets and automated recommendation assertions remain pending. |
| Loading indicator + themed message rotation | Complete (50-message rotation + GIF) | Partial | Partial: a spinner, no themed messages | Partial: a spinner, no themed messages | `LoadingScreen` shows one static message, no rotation, no animated asset |
| First load of a library says it takes longer (`FIRST_LIBRARY_LOAD`), later ones do not | Complete | Complete | Complete | Complete | Shown only while there is no saved copy. On Fire TV also on the dashboard, where a home-network connection loads the whole library before opening it. Roku says it again after its system deletes the saved copy |
| Exit-confirm modal | Complete | Not implemented | N/A | N/A | |
| Keep-awake during active playback only | Complete | Not implemented | Complete (video only: music plays on with the screen off) | Complete (video only: music plays on with the screen off) | No explicit keep-awake call yet (worth checking whether the `Video` node's own playing state already covers this on Roku before adding one) |
| Pause when HDMI is disconnected, TV switches input or turns off, and stay paused (#692) | Complete (`OnHdmiOutputRemoved`; no HDMI output, e.g. a TV with Fire TV built in, is never affected) | Not implemented | N/A. Video ends and keeps its place when the app leaves the screen | N/A. Video ends and keeps its place when the app leaves the screen | Roku has no HDMI handling. Not confirmed on hardware whether Roku OS already stops playback, so it was left unchanged; if it does not, `roHdmiStatus` is the likely hook |
| Two-tier catalog Back (scroll to top bar, then exit) | Complete | Complete | N/A | N/A | On Roku, Back on the top bar with search results open goes to the library first |
| Two-tier player Back (video pause-then-exit; music minimize) | Complete | Deviation for video (one Back closes it, Roku certification 4.6). Music minimizes | Deviation for video (one Back closes it). Music minimizes | Deviation for video (one Back closes it). Music minimizes | On Fire TV, video opens the pause overlay before exiting. Music Back minimizes, and Close stops playback. |

## Server/protocol surface consumed by the client

| Feature | Fire TV transport | Roku transport | Android transport | iOS transport | Notes |
|---|---|---|---|---|---|
| Catalog/artwork/playback API | QUIC (`PeerRequest`) via loopback proxy | Plain HTTP to `http_media.rs` (`:8546`) | QUIC (`PeerRequest`) via loopback proxy, with a random secret in its URLs | QUIC through SwarmMobile | Same payload shapes both ways — see http-client-contract.md. Roku's TLS listener (`:8547`) is implemented server-side and the client persists `httpCaPem` from pairing, but v1's `Swarm.Http` calls all still default to the plain-HTTP path — the pinned-TLS call path (`GetPinned`/`PostJsonPinned`) exists but is not yet the one actually used end-to-end |
| Pairing | Raw NDJSON (`lan.rs`) or STUN activation | `/pair/begin` + `/pair/poll` | Raw NDJSON (`lan.rs`) or STUN activation | NDJSON or service activation | Different protocols, same product outcome — fully implemented on Roku |
| Capability profile | `MediaCodecList`/`Display` probe | `roDeviceInfo` probe, H.264 retry on failure | `MediaCodecList`/`Display` probe | AVPlayer baseline | See "Capability profile sent with negotiation" above |

---

## Store-review items (#769)

Checked on every client when Fire TV was prepared for the Amazon Appstore.
Only Fire TV (and Roku's demo button) changed; the other gaps are recorded here.

| Feature | Fire TV | Roku | Android | iOS | Notes |
|---|---|---|---|---|---|
| Demo button survives a failed check | Complete: retries at 1, 2, 4, 8, 16, then every 30 s while the setup screen is in front; at once on return to the app or network | Complete: the same waits, and at once when the network link returns. Roku has no background state to return from | Not implemented (checked once when the page opens) | Not implemented (same shared code) | The button's arrival never moves focus. |
| System media session (voice and system controls) | Complete: films, episodes, songs and the mini player; not previews | Not applicable: Roku OS sends transport commands to the app as key presses | Partial: music only (`MusicService`), not video | Partial: now-playing and remote commands in `Player.swift`; video behaviour not verified here | Never publishes a media address. |
| Media buttons with the mini player | Complete | Partial: Play only; fast forward and rewind do nothing while docked | Not applicable (no remote; headset and lock-screen buttons use the music session) | Not applicable (same) | |
| About page: version, privacy, support, licences, demo credits | Complete (Settings, About; generated at build time) | Not implemented | Not implemented | Partial: third-party licences listed; no demo credits | |

## Recorded intentional platform-specific deviations

A deviation is only "intentional" once it has a row here with a reason. An
undocumented difference discovered later during a parity review must either become a bug
(fix it) or get promoted to a documented deviation (record why) — it can never stay silent.
A dash marks a row that compares only the iPhone and Android apps.

| Behavior | Fire TV | Roku | Android | iOS | Why |
|---|---|---|---|---|---|
| Remote/off-LAN server transport | QUIC hole-punch or the server's open router port | Public demo only: HTTPS to its published address. Users' own servers: not yet built (planned: TLS-passthrough relay) | As Fire TV | QUIC with forwarded or punched paths | No QUIC in BrightScript; a relay is the only way to preserve the "server never sees plaintext" promise for a device with no other path to a server (see plan/issue #54) |
| Demo identity | Certificate fingerprint; QUIC | SHA-256 of a random 256-bit secret registered as the fingerprint; the secret is the demo server's bearer token | As Fire TV | Pinned certificate | Roku has no client certificate |
| First code shown | From the SWARM service, for any server; from a server at home when the service is out of reach | From the one server found at home. With two or more, the viewer picks one | As Fire TV | As Fire TV | Roku can't use the service's codes (see the transport row above). |
| LAN pairing protocol | Raw NDJSON over TCP (`lan.rs`) | HTTP JSON (`/pair/begin`/`/pair/poll`) | As Fire TV | NDJSON via SwarmMobile | Roku has no client cert to present. Its bearer token is a secret of its own, known to the server through the roster, or one minted by the HTTP flow |
| Server discovery mechanism | `NsdManager` (OS mDNS) | Hand-rolled DNS-SD over `roDatagramSocket` | As Fire TV | Bonjour | No mDNS API on Roku |
| Durable per-item state (watch/likes/watchlist/notifications) | Unbounded (Room/SharedPreferences) | Capped at 500/500/300/100 entries and by the registry's ~32KB for the whole app; the least useful records go first when space is short (#786) | Unbounded, except 100 resolved problems | Unbounded, except 100 resolved problems | Roku registry has a hard size ceiling; Fire TV's storage does not |
| Media→player bridge | `PeerLoopbackProxy` (local HTTP↔QUIC translation) | None — `Video` node consumes server HTTP(S) URLs directly | `PeerLoopbackProxy`, with a random secret per launch in its URLs | SwarmMobile secret loopback URL | Roku's player already speaks HTTP; the bridge only exists to work around QUIC |
| Client identity | Long-lived self-signed keypair, cert fingerprint pinned at registration | `roDeviceInfo.GetChannelClientId()` (device-level) + server-issued opaque bearer token (per pairing) | As Fire TV | PEM and token in device-only Keychain | Roku's transport has no mTLS peer-identity concept to anchor a cert to |
| Transport controls UI | Media3 native `PlayerView` controller | Bare `Video` node, OK toggles play/pause | Own touch controls over a bare Media3 surface | AVPlayerLayer and shared Compose controls | No built-in controller equivalent used yet; also avoids porting Fire TV's own #154-class "native controller keeps focus after hiding" bug class by construction |
| Artwork delivery to the image widget | Coil loads authenticated URL directly | `Poster` with an `roHttpAgent` | As Fire TV | Coil with Darwin networking | Roku's agent carries the bearer header |
| Show/artist selection in the catalog shelf | Opens season/episode or album/track navigation | Opens `SeasonsScreen` / `AlbumsScreen` (same two-pane layouts) | One scrolling page per show or artist | One scrolling page per show or artist | Former v1 scope cut (played first episode/track directly) now closed; both intermediate screens built |
| Browse previews | After four seconds of focus | As Fire TV | None | None | A touch screen has no hover or focus to start one. |
| Search | On submit | On submit | While typing | While typing | Submit-only protects D-pad focus in the text field. Touch has no focus to lose. |
| Top-level navigation | Top bar | Top bar | Bottom navigation, side rail from 600 dp wide | Bottom navigation, side rail from 600 dp wide | Within reach of a thumb, and what Android users expect. |
| Pause screen | Overlay with cast and recommendations | As Fire TV | Touch controls that hide after 4 s | Touch controls that hide after 4 s | A phone is too small for both, and details are one Back away. |
| Back from video | Pauses first, then exits | Closes it and keeps the place: its store wants one Back (4.6) | Closes it and keeps the place | Closes it and keeps the place | Pause is one tap on the picture. |
| Back on the home screen | Asks before closing | Closes | Closes | iOS handles leaving the app | Android closes the activity. iOS uses its own Home gesture. |
| Continue Watching | Opens paused at the saved place | As Fire TV | Plays from the saved place | Plays from the saved place | A tap on a card is a deliberate choice, unlike a click while moving focus. |
| Kid Mode, allowing more | After the next full catalog load | At the next load | At once | At once | The unfiltered library is kept in one private place (`Library`), and screens only ever see the filtered one. |
| Artwork freshness | 30-day expiry | Roku's own image cache | New address when the server's version tag changes | New address when the server's version tag changes | Changed art shows at once, and unchanged art is never fetched again. |
| Video when the app leaves the screen | Pauses | Ends (the OS closes the channel) | Ends and keeps the place | Stops and saves position | Frees the server's stream. Only music may play unseen. |
| Local network permission | — | — | None needed | Asks once. If refused, says how to allow it in iOS Settings, and a code still works | Apple requires the permission before an app can reach the home network. |
| Connection code | — | — | Kotlin `:core` | The server's Rust code (`swarm-mobile`) | iOS has no Java runtime, and Apple's Network framework can't take over the punched socket. |
| Return to the app | — | — | Reconnects by itself | Players also wait while the connection is checked, then continue from the same place | iOS closes sockets while an app is suspended. |
| Formats the app asks for | — | — | Real device probe | MP4 and HLS with H.264, AAC and MP3 | AVPlayer can't open MKV and other library formats, so the server converts them. |
| Stream that stops for good | — | — | Says it is trying again, then asks the viewer after 45 s | Checks the stream through the proxy before reporting failure | AVPlayer hides the response. A temporary outage can precede the expired-session answer that lets the shared player reopen the title. |
| Default device name | — | — | The phone's name or model | "iPhone" or "iPad" | Apple gives an app the personal device name only with a special entitlement. |
| Install file in each release | — | — | Signed APK, downloaded and installed on the phone | None; built and installed from a Mac | Apple does not allow installing a downloaded file this way. |
| Third-party licences in Settings | — | — | Not shown | Listed | The list is generated with the Rust connection library, which only the iOS app contains. |

## How to update this file

1. Any change to a feature/behavior on any client: update that client's status cell in the
   same change.
2. Marking something a **Deviation** requires adding (or already having) a row in the
   deviation table above with a real reason — "ran out of time" is not a deviation reason,
   it's a **Not implemented** status plus a follow-up issue.
3. See [[swarm-cross-client-parity]] for the full procedure and the rule this file exists
   to serve.
