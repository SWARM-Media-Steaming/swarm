# Reusable TV-app rules (Roku hard-won, portable to the next TV client)

Distilled from building `clients/tv-roku` to parity with the Fire TV
client against real hardware (onn. Roku TV, OS 16.0.4, Dec 2026). Each
rule earned its place via a real on-device failure; the fix location is
named so the next TV app can apply it up front.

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
8. **`Instr()` is 1-based: not-found is 0, so the test is `> 0`, never
   `>= 0`** (the latter matches everything — `BrowseScreen` search).

## Roku APIs as documented (not as guessed)

9. **Auth is Digest, not Basic.** The dev installer speaks only Digest
   (`curl --digest`); browsers negotiate it silently, scripts must ask
   (`scripts/deploy_roku.sh`).
10. **`roDatagramSocket` has no `SetPort`.** Bind via `roSocketAddress`
    + `SetAddress`, join with `JoinGroup`, address sends with an
    `roSocketAddress` (`MdnsDiscoveryTask.bs`).
11. **`Send`/`Receive` take 3 args** — `(data, startIndex, length)`
    (`ifSocket`).
12. **`roUrlTransfer` has no `GetResponseCode`.** That method lives on
    the `roUrlEvent` from the `Async*` calls; use `AsyncGetToString` /
    `AsyncPostFromString` + `wait` on a dedicated message port, with an
    explicit timeout so a dead server fails the call instead of hanging
    the Task (`source/Http.bs`).
13. **`roByteArray.ToHexString()`** is the cheapest way to hex-encode a
    JSON payload for `?payload=` endpoints (`BuzzTask.bs`).
14. **Native `KeyboardDialog`** is the submit-only search UI: `title`,
    `buttons`, observe `buttonSelected`, show via
    `m.top.getScene().dialog` (`BrowseScreen.openSearch`).

## Platform limits to design around

15. **UI canvas is 1280×720** (upscaled on FHD panels). Lay out for 720p
    and let the OS scale; FHD-pixel designs overflow (`CatalogScreen`
    rescale).
16. **No rounded rects, no border-only drawing, no circles.** Focus
    rings and permanent borders are slightly-larger rects drawn *first*
    (behind the fill) so their edges peek out (`TabButton`: ring, then
    edge, then fill). Icon circles (settings gear) must be PNG assets.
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
    screens apply O(n) view filters; remounts reuse the AppState
    session bundle instead of refetching.

## Test rig (no hands on the remote needed for these)

20. **Screenshots:** dev-installer `plugin_inspect` → `Screenshot`
    submit → `GET pkgs/dev.jpg` (Digest auth). See `/tmp/roku_shot.sh`.
21. **Logs:** BrightScript console on port 8085; only one connection at
    a time — stop watchers before reading.
22. **Fire TV reference:** `adb connect <ip>:5555`, `input keyevent`,
    `screencap`/`pull`, `logcat`. The adb daemon drops between batches;
    reconnect each batch. Fire TV is reference-only: never change it for
    parity.
23. **ECP input is unavailable in `limited` mode** (every keypress 403s).
    On-device button testing needs the physical remote until the TV's
    network control is set to full access.
