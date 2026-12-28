# Reusable TV-app rules (Roku hard-won, portable to the next TV client)

Distilled during the Fire TV parity work on an onn. Roku TV running
Roku OS 16.0.4. The code references show how the client applies the rules.

## SceneGraph lifecycle

1. **`init()` runs at `CreateObject`, before the creator sets fields.**
   Never read injected fields (`appState`, `screenData`) in `init()` —
   they are still `invalid`. Cache child nodes in `init()`; do
   data-dependent work in `onChange` handlers on the fields
   (`onAppStateSet`/`onScreenDataSet`), gated on both being valid, run
   once (`m.populated` flag). See `BrowseScreen`, `MovieDetailScreen`,
   `PlayerScreen`; precedent: `ToastHost`'s `onAppStateSet`.
2. **Set navigation data before the navigation signal.** `AppState`
   must assign `screenData` before `currentScreen`, or the mounted
   screen observes the previous screen's data (`AppState.bs`).
3. **Task output observers fire spuriously with `invalid`.** Every
   `ObserveField` callback on a Task result field must ignore the
   `invalid` firing (`CatalogScreen`, `PlayerScreen`, `DashboardScreen`).

## BrightScript language traps (the compiler won't save you)

4. **Locals must not share a namespace function's name.**
   BrighterScript mangles `Movies()` and a local `movies` to one symbol;
   the local silently resolves to the function at runtime (`'Dot'
   Operator ... invalid`). Audit: no local may equal any function name
   in scope (`CatalogGrouping.bs`: `movies`→`movieList`,
   `seasons`→`seasonGroups`).
5. **`tab` (and friends) are reserved.** `Tab()` is a builtin; a
   parameter named `tab` is a compile error. Prefer `tabName`.
6. **`sub` vs `function` mismatch is a compile error**, but only
   surfaces at deploy time — match `end sub`/`end function` to the
   declaration after every signature edit (`BuzzScreen`).
7. **Nodes cannot be `=`-compared** (`Type Mismatch ... roSGNode and
   roSGNode`). Thread a string id alongside any node you must branch
   on (`BrowseScreen` shelf builders).
8. **Global `Instr()` and string `.Instr()` use different indices.**
   Global `Instr()` returns 0 when absent. String `.Instr()` returns
   -1 when absent and 0 for a prefix match. Use `>= 0` for string
   containment and cover prefix matches with a device search test.

## Roku APIs as documented (not as guessed)

9. **Auth is Digest, not Basic.** The dev installer speaks only Digest
   (`curl --digest`); browsers negotiate it silently, scripts must ask
   (`scripts/deploy_roku.sh`).
10. **`roDatagramSocket` has no `SetPort`.** Bind via `roSocketAddress`
    + `SetAddress`, join with `JoinGroup`, address sends with an
    `roSocketAddress` (`source/Mdns.bs`).
11. **`Send`/`Receive` take 3 args** — `(data, startIndex, length)`
    (`ifSocket`).
12. **`roUrlTransfer` has no `GetResponseCode`.** That method lives on
    the `roUrlEvent` from the `Async*` calls; use `AsyncGetToString` /
    `AsyncPostFromString` + `wait` on a dedicated message port, with an
    explicit timeout so a dead server fails the call instead of hanging
    the Task (`source/Http.bs`).
13. **`roByteArray.ToHexString()`** is the cheapest way to hex-encode a
    JSON payload for `?payload=` endpoints (`BuzzTask.bs`).
14. **`StandardKeyboardDialog`** is the submit-only search UI (Roku's store
    refuses the older `KeyboardDialog` and `PinDialog`): `title`,
    `buttons`, observe `buttonSelected`, show via
    `m.top.getScene().dialog` (`BrowseScreen.openSearch`). Reopen with the
    applied query so edits are easy. Keep the catalog tab suspended while
    showing cross-kind ranked shelves, restore the selected result after
    details, and return to the original tab when the query is cleared.

## Platform limits to design around

15. **UI canvas is 1280×720** (upscaled on FHD panels). Lay out for 720p
    and let the OS scale; FHD-pixel designs overflow (`CatalogScreen`
    rescale).
16. **Draw focus rings behind the fill.** Slightly larger rectangles
    provide a visible border on all supported devices. Roku OS 16+ can
    round the rectangles using an Effect node when the GPU supports it.
17. **Memory ceiling kills fat channels** (`EXIT_CHANNEL_MEM_LIMIT_FG`).
    Trim server payloads to the fields the client reads, in the Task
    thread, and release the untrimmed tree before transferring the
    result (`CatalogTask` trims 13k entries; one screen mounts one fetch
    — guard re-entry with a flag).
18. **mDNS responders split record sets across packets.** Accumulate
    PTR/SRV/TXT/A across the whole listen window and resolve at the end
    (`Swarm.Mdns` `CreateDiscoveryState`/`AccumulateMessage`/
    `ServersFromState`); re-send the query mid-window; use a 6s window.
    Also: the query packet must be byte-exact (a missing QNAME root
    terminator = 39 bytes, silently ignored by responders).
19. **Video needs `Content-Length` up front.** A lengthless chunked
    direct-play response buffers until the player's connect timeout
    (`errorCode=-2`). The server must send it (Fire TV's loopback proxy
    already did — `apps/server/src/http_media.rs` now sets it from the
    known body length).

## More traps (second round)

24. **BS1104 shadowing is project-wide.** Adding a function named
    `watchlistKey` in one component made pre-existing same-name params
    in `Registry.bs` fail the build. Keep every function name unique
    across the whole project; never name a local/param after any
    function anywhere.
25. **`Rectangle` has `width`/`height`, never `.size`.** Setting `.size`
    is a runtime member error — audit every programmatic node.
26. **`bsc` validates; the device compiles again.** Syntax errors like a
    reserved-word param (`tab`) or `sub`/`end function` mismatch surface
    in `bsc`, but node API misuse (rules 10–12) only dies on hardware.
    Always finish with a deploy + launch + console-log check.
27. **Send integers for integer fields.** BrightScript floats serialize
    as `0.0`, and axum rejects a float for a `u64` with 422 — which hit
    intermittently depending on whether the value happened to be `0` or
    `0.0` (`PlaybackTask` truncates `start_position_secs` with `Int()`).
28. **Group off-thread, filter views on-thread, cache the bundle.**
    Full regroups (especially any O(n^2) sort) on the render thread
    freeze the UI for seconds on a 13k library and made Back navigation
    look stuck. `CatalogTask` precomputes groups/sorts/recents/genres;
    `MediaLibrary` holds the only copy
    and applies the view filters; remounts reuse it instead of
    refetching. A field copies everything put in it on every read, so
    never put the library in one: add a `callFunc` question that answers
    with only what the screen shows (#785). The bundle is also saved to
    `cachefs:/` for the next launch (`CatalogStore.bs`), with each entry
    stored once. Library-sized sorts use `SortByScoresDesc` (stable merge
    sort), never an insertion sort.

24. **Back with no history closes the app, in `AppState.popScreen`.** A
    saved connection opens the library as the first screen, and a screen that
    reports Back as handled keeps Roku from closing the app. `popScreen` sets
    `exitRequested` and `Main` closes the channel; don't handle this per
    screen. Forget a server only through `AppState.forgetServer` (#687).

29. **Advertise only what the device answers, and keep a way back.** A
    decoder or display check is a claim, not proof. Any profile wider than
    the H.264 baseline needs a one-time retry with the baseline when playback
    fails (`PlayerScreen.retryWithH264`, #779).

30. **Never pass `invalid` to a parameter typed `as string` or as a number.**
    It ends the app, and `bsc` does not see it. Moving onto the "Browse All"
    tile closed SWARM this way up to 0.4.59. On a sideloaded app such an error
    looks like a frozen picture that ignores the remote.
31. **`onChange` on an `appState` node field runs again whenever any field of
    AppState changes.** Code there that observes AppState must do it once, or
    every message is shown and every request is sent several times (`ToastHost`).
32. **A gradient Effect needs `gradientStops`.** Without them the first color
    covers everything. A Poster with a gradient picture is the safer way to
    darken a photo (`MovieDetailScreen`).

## Long lists (#777)

- **Read a registry-backed history once per screen.** Every `GetWatchState`
  call reads and parses the whole history on the render thread. A screen that
  looks up many entries takes `Swarm.Registry.WatchLookup()` once and uses
  `FindWatchState`, which applies the same matching rules. A screen is mounted
  again on return from the player, so the copy is read fresh.
- **Build only the rows near the screen.** Keep every row as plain data and
  create nodes for the visible window plus one row of margin
  (`SeasonsScreen.renderEpisodeWindow`). Focus changes restyle only the old
  and new row.
- Parity (#777): no change elsewhere. Fire TV, Android, iPhone and iPad
  already hold watch state in memory and draw these lists lazily. Nothing
  visible changes on Roku. Not measured or tried on a real Roku.

## Library page speed (#783)

- **A key press changes two controls at most.** `BrowseScreen` remembers the
  focused control and changes only it and the next one. A shelf is repositioned
  only when it scrolls or a preview opens or closes.
- **Keep tab pages.** Each tab is built once per screen and detached, not
  destroyed, when another is shown. A new catalog throws every page away.
- **Grouping happens on Task threads.** `CatalogTask` prepares the genre
  shelves and `SearchTask` groups search matches. Shelves cross threads as
  catalog positions, so no entry is copied twice. A search result counts only
  if its `seq` is that of the search on show.
- **Queue shelf artwork.** At most six fetches run at once, the tiles on screen
  first and three past them.
- Parity (#783): no change elsewhere. Fire TV, Android, iPhone and iPad draw
  lazy lists. Layout, order, previews and Kid Mode are unchanged. Not measured
  or tried on a real Roku.

## Test rig (no hands on the remote needed for these)

20. **Screenshots:** submit the Screenshot action to the developer
    installer at `/plugin_inspect`, then fetch `/pkgs/dev.jpg`. Both
    requests use the Roku developer login with HTTP Digest auth.
21. **Logs:** BrightScript console on port 8085; only one connection at
    a time — stop watchers before reading.
22. **Fire TV reference:** `adb connect <ip>:5555`, `input keyevent`,
    `screencap`/`pull`, `logcat`. The adb daemon drops between batches;
    reconnect each batch. Fire TV is reference-only: never change it for
    parity.
23. **ECP input is unavailable in limited mode.** Backyard 55 now accepts
    ECP keypresses. If keypresses start returning 403 again, check the Roku
    setting for control by mobile apps before investigating the test.

## Real-device parity checks

- Capture the reference TV at its actual output resolution and compare at a
  common canvas width. Fire TV's 130 × 195 dp shelf artwork and 12 dp gap
  translate to 173 × 260 Roku HD pixels with a 189 px card stride. Use the
  app's shared source artwork for both native splash and the first rendered
  frame so the handoff stays visually continuous.
- The first fixed part of the catalog is Search, Movies, Shows, Music, Ask
  Buzz and Settings. Each catalog shelf uses its own thumbnail aspect ratio,
  title and focus position. Restore the originating selection when closing
  a detail screen or full grid. Keep a navigation stack for paths such as
  category → grid → detail → player.
- Use one two-pane layout for season and album drill-downs. The selected
  group drives the right pane before it takes focus. Specials and bonus
  material keep their own identities so watch progress, sequential episode
  playback and autoplay continue to target real numbered episodes.
- Stream audio-only content through a native audio node. Advertise audio
  capabilities only with music negotiation and use the actual container
  for direct playback. Backyard 55 rejected the prior audio-only HLS path
  with player error `-3` and played the same FLAC track in direct mode.
  Keep one player instance alive through minimize and reopen. A late
  playback response after Close must release its reservation.
- On Roku OS 16+, use SceneGraph effects where supported for rounded shapes
  and gradients. Enable a Poster's shader support before assigning its URI.
  Use packaged transport icons, since this TV rendered several media
  Unicode glyphs as missing characters. Keep plain fills and borders for
  devices that lack shader support.
- Drive unattended regression tests over the TV's documented ECP endpoint.
  Assert the resulting SceneGraph screen and the media player's advancing
  position. Query the target's physical location before a deploy. The
  device name can be a generic model name while `user-device-location`
  identifies the room. Keep the reference Fire TV free of installs and
  settings mutations during a Roku parity pass.

## Browse preview and pause behavior

- Use the same preview timing for shelf and grid cards. A focused movie or
  show warms the stream after two seconds. Expand after four seconds when the
  stream is ready, then let up to 30 seconds play. The card then goes back to
  its artwork, as on Fire TV, and plays again only after focus has moved.
  Select a numbered season and episode for a show preview. Release a
  superseded stream even when its server response arrives after focus has
  moved.
- The SceneGraph Video node accepted `play` after `prebuffer` on Backyard 55.
  Its firmware rejected `start` during the preview test. Use an advancing
  media-player position to verify the preview, alongside visible expansion
  and cleanup after moving focus.
- Read watch and watchlist state once when building the quick-access rows.
  Keep Continue Watching and Watchlist independent of the genre chips.
  Movies and Shows have separate rows, and resume from Continue Watching
  lands on the pause overlay.
- A pause finder or report modal owns focus until it closes. Track selectors
  use the source track identifiers, and a coalesced 15-second seek stays
  paused. Seasons saves progress and takes the viewer back to the current
  episode in the show's browser. Keep finished and explicitly stopped
  session events distinct.

A paused Roku HLS stream can report `playing` after a seek even with
`autoplayAfterSeek` disabled. Keep the pause state authoritative until
the viewer selects Resume. Test the actual media-player state and elapsed
time after a seek so a visible pause overlay cannot hide resumed playback.
