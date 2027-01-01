---
name: tv-client-ui-conventions
description: Use when building or changing any screen/composable in the Fire TV client (clients/tv-android/app/src/main/kotlin/app/swarm/tv/app/ui and MainActivity/SwarmViewModel's UiState). Covers the shared palette, explicit TV button focus colors, D-pad focus, player lifecycle, screen-awake behavior, subtitles, artwork/icon safe zones, loading, and layouts confirmed against a real 1080p Fire TV screen. For real-device debugging methodology, see swarm-real-device-debugging.
---

# TV client UI conventions

Established/refined across several rounds of live-device feedback on
`clients/tv-android/app`. Read this before adding or changing a screen —
several of these are silent failure modes: the code compiles, looks
right in a design tool, and is still wrong the moment a real D-pad
touches it.

## Theme: one shared palette across all three SWARM UIs

`ui/theme/Theme.kt`'s `Swarm*` colors are a deliberate port of the STUN
server's and Tauri media server's shared `:root` CSS variables (see
`media-server-dashboard-ui`) — same hex values, same names in spirit
(`SwarmBackground` = `--bg` = `#101828`, `SwarmAccent` = `--accent` =
`#00c2ff`, etc.), so all three apps read as one product. If you add a
new semantic color here, add the matching CSS variable on the server
side too (and vice versa) — don't let them drift.

Always reference the named `Swarm*` constants (`SwarmBackground`,
`SwarmSurface`, `SwarmSurfaceMuted`, `SwarmBorder`, `SwarmAccent`,
`SwarmAccentHot`, `SwarmGreen`, `SwarmText`, `SwarmMuted`), never a
hand-picked hex literal — a literal that happens to look fine in
isolation is how a screen quietly drifts off-palette.

## Custom-drawn content inside a TV `Button`: use tv-material3's `LocalContentColor`

A `Canvas`/drawn glyph inside a tv-material3 `Button` must read
`androidx.tv.material3.LocalContentColor`. The phone-Material
`androidx.compose.material3.LocalContentColor` has the same name, auto-imports
just as easily, and is never set by a TV `Button`, so it reads its default
(black). Confirmed live: every pause-screen glyph was black on the dark quiet
buttons and stayed black when focused, while the white Resume button hid the
bug.

## tv-material3 `Button`: the focused/pressed state trap

`ButtonDefaults.colors(...)` takes *separate* params per interaction
state: `containerColor`/`contentColor` (default/unfocused),
`focusedContainerColor`/`focusedContentColor`,
`pressedContainerColor`/`pressedContentColor`. **Passing only the first
pair silently falls back to tv-material3's own built-in defaults for
the other two** — colors that were never designed against this app's
dark palette and can clash badly (confirmed live: a chip with a
correct-looking default state turned near-black-text-on-gray the moment
D-pad focus landed on it, because only `containerColor`/`contentColor`
had been set).

This is a real, load-bearing gap, not a one-off — a repo-wide grep for
`ButtonDefaults.colors(` will find call sites that still only set the
default pair (they haven't been reported because users don't linger in
a focused state on those particular buttons the way they do scanning
across many chips). When you touch a `Button`, set all three pairs
explicitly:

```kotlin
colors = ButtonDefaults.colors(
    containerColor = if (isSelected) SwarmAccent else SwarmSurfaceMuted,
    contentColor = if (isSelected) Color(0xFF04263A) else SwarmText,
    focusedContainerColor = SwarmAccent,
    focusedContentColor = Color(0xFF04263A),
    pressedContainerColor = SwarmAccent,
    pressedContentColor = Color(0xFF04263A),
)
```

`Color(0xFF04263A)` (near-black navy) is this app's standing choice for
text-on-`SwarmAccent`, matching the server dashboard's own button
foreground (`#04263a`) — reuse it rather than inventing a new
on-accent color.

## D-pad focus trapping for overlays/modals

A `Box` overlay drawn on top of background content is only *visually*
modal — D-pad focus can still traverse straight through it into
whatever's behind it unless you explicitly trap focus. Confirmed live:
a genre-picker overlay looked correct but pressing down moved focus
onto the (still-visible-behind-it) content grid, leaving the overlay on
screen but functionally unreachable/stuck.

Fix: disable focus on the background content for as long as the
overlay is showing, via `Modifier.focusProperties { ... }` on the
background's root container. Only ever set it to `false`: a container's
value overrides its children's, so `canFocus = !showOverlay` would make a
button that blocks its own focus (a hidden one) reachable again:

```kotlin
Column(modifier = Modifier.focusProperties { if (showOverlay) canFocus = false }.[...]) { ... }
```

Pair this with `BackHandler(onBack = onDismiss)` on the overlay itself
so the physical Back button closes it — see "no on-screen
Cancel/Back buttons" below.

## Initial/re-focus: `FocusRequester` + `LaunchedEffect`

Every screen or overlay that should land D-pad focus somewhere specific
the moment it appears (not "whatever the system picks first," and not
"nothing," which strands the remote) uses the same pair:

```kotlin
val playFocusRequester = remember { FocusRequester() }
LaunchedEffect(entry) { playFocusRequester.requestFocus() }
// ...
Button(modifier = Modifier.focusRequester(playFocusRequester), ...)
```

Key the `LaunchedEffect` on whatever identifies "a fresh instance of
this content" (e.g. `entry`, or `url` for a re-used player screen
autoplaying into the next episode) — otherwise a recomposition that
doesn't represent real navigation can steal focus back unexpectedly, or
a genuine navigation can fail to re-request it.

A full screen with a single button is the exception: use `OnlyButton`
(`ui/components`). With a remote, Android selects that button by itself while
the screen is still being swapped in, before the button can notice, so the pair
above leaves it selected but white. A page with more buttons can do the same:
`SwarmDashboardScreen` blocks focus until it is `ready`, and `SeasonScreen`
always moves to the season row once while opening, even if its pane already has
focus. Robolectric starts in touch mode and hides this; `OkButtonTest` turns
that off and checks the drawn highlight.

## Avoid initial-state-flash: don't default state to the wrong screen

`SwarmViewModel`'s `UiState` sealed class has a real `Loading` state
that is the *actual* initial value of `_state`, shown only until
session restoration has concluded one way or the other. This exists
because of a confirmed live bug: `_state` used to default straight to
`PasscodeEntry`, which is indistinguishable from "you're signed out" —
so a device with a fully saved session still flashed the STUN
URL/passcode entry screen for however long `establishSignaling()` +
`loadRoster()`'s real network round trips took before snapping to
Dashboard. If you add a new top-level flow with its own "is there
saved state to resume" check, give it the same real `Loading` state
rather than defaulting to whatever screen is easiest to render first —
"looks right for a second, then jumps" is a real bug, not a cosmetic
one. (The media server dashboard has the same class of bug fixed the
same way, by a different mechanism — see `media-server-dashboard-ui`.)

## Shared loading indicator, and why its GIF has a solid background

`ui/components/SwarmLoadingIndicator` is the one loading spinner used
everywhere a loading state needs a visual (cold-start `Loading`,
browse-library loading, player buffering) — reuse it rather than a
bespoke spinner per screen, so "SWARM is thinking" always looks the
same.

Its backing assets are **flat solid-colored squares**, not transparent
ones. True single-color-key GIF transparency was attempted and
abandoned: hand-generating it via Pillow (matte color + shared-palette
quantization + an explicit `transparency=` index) did not reliably
preserve the key color at a consistent palette index across frames on
verification — some frames landed on a different index, or an RGBA
tuple a few values off from the matte, producing visible fringing.
Matching each GIF's flat background to whatever backdrop it actually
sits on is simpler and robust. Two variants exist for exactly this
reason: `res/drawable/loading.gif` (flat `SwarmBackground` navy — the
cold-start `Loading` state, `CatalogScreen`'s browse-loading state) and
`res/drawable/loading_black.gif` (flat black — `PlayerScreen`'s own
pure-black backdrop), selected via `SwarmLoadingIndicator`'s
`onBlackBackground: Boolean` param. Both were generated from the same
20-frame source animation — the black variant via a color-distance
threshold swap (any pixel within ~40 of the navy background RGB
becomes pure black, everything else untouched) rather than
regenerating the animation from scratch, so the mascot/pulse/timing
stay pixel-identical between variants. Adding a *third* backdrop color
somewhere new: reuse this same threshold-swap approach against
`loading.gif` (not `loading_black.gif`, to avoid compounding two lossy
requantization passes), and add a matching branch to
`SwarmLoadingIndicator` rather than a one-off `AsyncImage` at the new
call site.

## Layout: fit a real 1080p Fire TV screen, no scrolling for primary actions

Detail screens (`MovieDetailScreen`, etc.) are laid out to fit Play/
cast/actions on screen without scrolling — confirmed live as a real
bug: an earlier layout needed scrolling to reach Play, which is a bad
fit for a "press select to watch" D-pad flow. When adding fields to a
detail screen, prefer trimming/truncating (single-line cast list with
`TextOverflow.Ellipsis`, a fixed-height overview block with `maxLines`)
over letting the screen grow past one viewport.

A synopsis/description block spans the full screen width with a fixed
height (`Modifier.fillMaxWidth().height(100.dp)`, `maxLines` +
`TextOverflow.Ellipsis`), placed *below* the poster/info row rather
than squeezed into the narrow info column next to the poster — a
narrower column left it cramped to a few half-legible lines.

Full-bleed backdrop image behind everything (not a separate banner
stacked above the poster row) is this app's standing pattern for detail
screens, with a horizontal gradient scrim so poster/title/text stay
legible regardless of the backdrop art's own brightness — see
`MovieDetailScreen`'s `Brush.horizontalGradient` scrim for the exact
alpha stops to reuse.

## Show screen: two-pane season list + episode list (#495)

`SeasonScreen` keeps the show poster, title, Resume and Watchlist actions,
and season rows on the left. Resume plays the unfinished episode immediately
via `onPlay` (#496). The season rows follow `seasonPaneOrder`: numbered
seasons ascending, then Specials (season 0), then Unnumbered.

- The right pane uses one `LazyColumn` with a header for each season.
  Episode rows retain their thumbnail, watch progress, duration, title,
  and synopsis. Extras follow their season's episodes under an Extras heading.
- Up and Down move through episodes across season boundaries. The focused
  episode updates the highlighted season and scrolls its row into view.
  Syncing that highlight must leave episode focus and scroll position intact.
- Keep vertical focus inside each pane with `browsePaneFocusGroup()`. Group the
  whole season pane so Up from the first season can still reach the action buttons.
- Focusing a season on the left previews its section. Center or Right
  enters its episodes. Left or Back returns to the highlighted season.
  A second Back leaves the show. Scroll a lazy list to the destination
  before requesting focus on an off-screen row.
- `UiState.ShowSeasons.selectedSeason` records the active season while the
  episodes have focus, so playback returns to the correct season. A fresh
  browse starts on `defaultSeason` (the season with unfinished playback,
  otherwise the first regular season).

## Music browser: albums and tracks (#495)

`AlbumScreen` shares the show browser's left-pane row style. The artist
and selected album cover sit above the album list. Focusing an album
previews its tracks on the right. Center or Right enters the track list.
Left or Back returns to the active album, and a second Back leaves the
artist. Apply the same vertical focus boundary to both music panes. When any
track gains focus, record the active pane and track so Left and Back also work
after direct focus entry. Returning from the music player focuses the active track when it
is available in the album. Keep `ALBUM_CARD_PREFIX` and `TRACK_ROW_PREFIX`
on the actionable rows, and preserve playback and queue behavior.

## Catalog category tiles: no section label

`CatalogScreen`'s first-row category strip (`CategoryRow`) is only the
tiles themselves — do not put a "Categories" (or similar) `ShelfHeader`
above them. The outlined genre tiles already read as filters; the label
was removed in #352 as redundant chrome on Movies/Shows/Music.

## Browse All grids show the originating category name

`MovieShelfScreen` / `ShowShelfScreen` / `ArtistShelfScreen` are opened
from a shelf row's in-row "Browse All" tile (top-level Movies/Shows/Music
or a genre sub-shelf). Show that row's title at the top of the full grid
with the same muted, black-weight shelf-header treatment the catalog
pages use (#353) — `BrowseAllScreenTitle`. This is a label only: do not
add an on-screen Back button; physical Back still dismisses the screen.
Pass the title through `UiState.*Shelf` so a live catalog delta can
rebuild the same subset instead of widening a genre grid back to the
whole kind.

## Centered wrapping picker: `FlowRow`, not a fixed-column grid

For a "pick one of many short options" overlay (e.g. filter-by-genre),
use `androidx.compose.foundation.layout.FlowRow`
(`@ExperimentalLayoutApi`) with `Arrangement.spacedBy(_, Alignment.CenterHorizontally)`,
wrapped in `Modifier.heightIn(max = ...).verticalScroll(rememberScrollState())`
since `FlowRow` itself isn't lazy/scrollable. This was a deliberate
redesign away from a fixed-column `LazyVerticalGrid` for this use case
— a grid with many short, ragged-length labels reads as uncentered and
visually unbalanced; a wrapping "tag cloud" reads correctly regardless
of how many options there are or how their lengths vary. Reach for
`LazyVerticalGrid` instead when the items are uniform-sized tiles
(artwork cards) where a strict column grid is the right shape, not for
short variable-length text chips.

## No on-screen Cancel/Back buttons in overlays

A remote's physical Back button, wired via `BackHandler(onBack = ...)`,
replaces any on-screen "Cancel"/"Back" button in a modal or overlay —
don't add one. It's redundant D-pad real estate the user has to
navigate past, and every overlay in this app already gets a working
physical Back for free via `BackHandler`.

## Playback controls and lifecycle

Conventional action buttons everywhere use
`ui/components/SwarmButtonColors.kt`'s `swarmActionButtonColors()`: white at
rest with dark navy text, cyan when D-pad focused, and hot accent while
pressed. Do not reproduce `ButtonDefaults.colors` at call sites. Pause-screen
transport icons, picker icons, and Report a problem use
`swarmQuietButtonColors()` plus `swarmQuietButtonBorder(shape)`: the same focus
and press colors, with a mostly opaque dark rest state and a light outline so
they stay legible over bright paused frames. Selected shuffle/like/tab state
is communicated in the label or weight rather than by breaking this palette.
`SelectableChip` and number-pad keys are distinct semantic controls and
intentionally retain their own selected/keypad styling.

While video is playing, Media3 owns the on-surface transport controls rather
than Compose. Keep `applySwarmPlaybackControlColors` in `PlayerScreen` aligned
with the shared sequence by applying a stateful white/cyan/hot tint to its
native image buttons. The pause overlay is the exception (#537): its playback
bar is Compose (see below) and still seeks through the same coalesced path.

Music has two distinct exits: physical Back minimizes the active session, and
the visible **Close** button stops it. Do not add a visible Minimize button;
Back already provides that action. The compact mini-player is aligned at the
bottom-right and its root measures only its visible controls. Never wrap it in
a full-screen focusable overlay, because that blocks D-pad access to the UI
behind it.

Player ownership is hoisted in `MainActivity` so recomposing or minimizing a
screen does not accidentally create another ExoPlayer or leave an abandoned
transcode alive. Every close, skip, cancellation, and runtime error path must
release the previous player before negotiating another stream.

Build every player with `buildWithAudioFocus(contentType)`
(`PlaybackAudioFocus.kt`), never a bare `ExoPlayer.Builder.build()` (#691).
Media3 handles focus; the helper also releases it on pause and keeps streams
with no sound from taking it. Don't write another focus manager. A preview
starts only after its tracks are known, and minimized music resumes after a
preview only through `MusicPreviewHandoff`. Android tells SWARM that another app
took the sound only while a SWARM player holds focus, so while music is on hold
one always must: the paused music until a preview with sound starts, then that
preview until the music resumes, even after it closed. A closing preview must
therefore check `staysForMusicOnHold()` before it stops or releases its player.
If another app takes or borrows the sound before a preview has started, the
handoff's `onSoundLost` drops that preview, or it would take the sound back once
loaded.
Anything that starts playback without the viewer asking must hold while
playback is paused or another app has the sound (`Player.mayBeHeard`): the Up
next countdown does, an expired stream reopens only through `reopenIfExpired`,
and an ended song moves on only through `onEndedWhenHeard`. Don't act on
`STATE_ENDED` alone, because Media3 also ends a paused stream when the server
has no more of it.

## Rewind/fast-forward scrubbing (#498)

Every rewind/fast-forward input — D-pad left/right on the bare playing
surface, the remote's dedicated transport keys, Media3's native
controller buttons, and the pause overlay's rewind/fast-forward buttons —
moves by `PLAYBACK_SEEK_STEP_MS` (15 s). Holding a
button keeps stepping 15 s per key-repeat, paced by
`SCRUB_REPEAT_INTERVAL_MS` so Android's ~50 ms repeat cannot fly through a
whole movie. Every step must still go through `coalescedSeekTargetMs` and
the single quiet-window commit (#443) — never call `seekTo` per press.
Pause-bar seeks must not start playback; Resume is the play control. That
includes a seek past the transcoded HLS window: `FullDurationPlayer` reads
`playWhenReady` before pausing and passes it to `seekPlayback(..., startPaused)`,
so the re-negotiated stream reopens on the pause screen.

While a burst is pending, `PlayerScrub.kt`'s `SeekScrubOverlay` shows the
target on a bottom timeline bar (elapsed / remaining). The final scrub
step starts a timeout covering the seek quiet window and
`SCRUB_BAR_LINGER_MS`. Keep this timeout independent of the seek effect
so a failed seek or a replaced controller cannot strand the bar (#577).
Physical Back dismisses a visible scrub bar and leaves the queued seek
and playback state alone.

Above the bar, and above the pause screen's bar, `ScenePictures` shows the scene
at the target. The server makes the pictures (`/frame/{entry_key}/{secs}`).
Never decode them on the TV: a second decoder next to the playing one overloads
it. The pictures for the next few steps are fetched ahead, and the nearest one
stands in while the exact one loads. Failures stay silent; the bar works either way.

Seeks go one at a time: `SeekPacing` holds the next one until the player has
buffered and played for a moment. Presses meanwhile only move the target.

## Keep the TV awake only during active playback

Use the activity window's `FLAG_KEEP_SCREEN_ON`, driven centrally from the
hoisted playback state. Enable it for any video player and for music only while
the player is actually playing, including while minimized. Clear it from
`DisposableEffect.onDispose`. Do not request a broad Android wake lock: the
window flag prevents the Fire TV screensaver while playback is active without
keeping the device awake after pause, close, or navigation.

## Pause on HDMI disconnect (#692)

A Fire TV Stick or Cube gets no `ON_PAUSE` when the TV turns off or switches
input. Detection lives in `HdmiOutput.kt` (`OnHdmiOutputRemoved`), an
`AudioDeviceCallback` shared by every player; `PausePlayerWhenAppBackgrounded`
already calls it, so a new player only needs that. It reacts only to removal of
a `TYPE_HDMI` output, after a short settle so a format change does not pause
(the 1.5 s is a judgement, not measured on hardware).
AOSP Android 11 reports a surround-sound setting change as an HDMI remove
queued straight before an add (`AudioDeviceInventory.onToggleHdmi`), well inside
that delay; neither Fire OS itself nor a 4K switch has been confirmed (#696). Nothing resumes on
reconnect. Anything that can start playback by itself (countdowns, pending
negotiation via `holdPendingPlayback`) must be held too. Robolectric tests:
`HdmiDisconnectPauseTest`.

## Media session and remote media buttons

Every video and song player is published with `PublishPlaybackSession`
(`PlaybackSession.kt`); hover previews are not. Give it the same
`PlaybackControls` the remote uses, so a voice command and a button press run
one path. The session never carries an address (title, artist and cover bytes
only), and is released when playback ends, the app loses the front or the player
closes. Covers are shrunk while decoding (`coverLoader`): a small file can
unpack to hundreds of megabytes. While music is in the mini player, `MiniPlayerKeys` takes the media
keys in `MainActivity.dispatchKeyEvent`; a full player screen reads them itself
and must consume them, or the system passes them to the session a second time.
Music's actions come from `musicControls`: call those, not the player, because a
hover preview may have the music on hold and a pause must stop it resuming.
Robolectric tests: `PlaybackSessionTest`.

## Credits (Settings, About)

The open-source list and demo credits are generated at build time by
`buildSrc` (`CreditsTask`) from the variant's runtime classpath and
`deploy/demo/content.yaml`. Never edit a list by hand. A new dependency with an
unrecognised licence fails the build: add its text under `licenses/` and teach
`Credits.kt` the licence. A jar added as a file names no licence, so it always
fails: take the library from a repository. An MIT library also needs its copyright notice in
`licenses/notices/<group>_<name>.txt`.

## Side-loaded subtitles

Peer paths in `PlaybackPlan.subtitles` are not directly fetchable URLs.
`CatalogSession` must route each path through the same authenticated loopback
proxy used for media. Attach the resulting WebVTT URLs as Media3
`MediaItem.SubtitleConfiguration`s before preparing the item. Leave selection
and the Off option to `PlayerView`/Media3 rather than building a competing
custom subtitle picker.

## Launcher artwork needs a TV-safe zone

For a sideloaded app, Fire TV's "Your Apps & Channels" grid draws
`ic_launcher` as a square that fills the height of a grey 16:9 tile; the grey
shows on both sides. Any non-square icon is center-cropped to a square. So the
icon is an opaque, full-bleed 512x512 square (no transparency, or the grey
shows through and the art floats small): the gold hexagon bee logo stacked above
a large "SWARM" wordmark on navy `(1,6,15)`, both cut from
`swarm_hero_portrait.png`. Leave the tagline off; it's unreadable at tile size.
Tested on a real Fire TV Stick on 2026-11-17 against the full hero, a 16:9
wordmark (edges cropped) and a square wordmark with tagline (text too small).
`tv_banner` uses the same logo and "SWARM" side by side, centered on the same
navy. Density buckets matter: `tv_banner.png` (640x360 = 320x180dp) lives in
`drawable-xhdpi` and `ic_launcher.png` in `drawable-xxxhdpi`; in plain
`drawable/` Android treats them as mdpi and the Fire TV home tile shows them
2-4x too large and cropped (#480). Banner and icon are set on both the
`<application>` and the launcher `<activity>`. After any change, assemble the APK and inspect the packaged icon rather
than judging only the source PNG.

Fire TV's "Your Apps & Channels" grid draws the sideloaded app's icon (not the
banner) centered on a grey tile. It also saves that tile image per device, keyed
to the package name, when the app is first installed, and never refreshes it.
The saved image survives upgrades, versionCode bumps, reboots, `pm trim-caches`
and even uninstall/reinstall. A TV that already has `app.swarm.tv` therefore
keeps its old tile no matter what the APK ships, so it can't be used to verify
an artwork change. To refresh an existing TV's tile: Settings → Applications →
Manage Installed Applications → Appstore → Clear data → OK (Clear cache alone
does not work; `pm clear`/`force-stop` are blocked over adb). The grid rebuilds
from current APKs. Side effect: the apps-grid order and favorites row reset to
defaults. Confirmed on the .245 stick 2026-11-17. To verify one on real hardware, temporarily build with a
throwaway `applicationId` (e.g. `app.swarm.tv.tiletest`), install it next to the
real app, check its tile, then uninstall it and revert the id. Tested
2026-11-17: the #480 layout renders the full badge uncropped this way, while
TVs installed before #480 keep the cropped tile.

## Client-error reporting: two related but distinct pipelines

Both funnel into the same server-side pipeline (peer QUIC
`/errors/report` → `client_errors` SQLite table → the media server
dashboard's "Client errors" panel, see `media-server-dashboard-ui`) via
`SwarmViewModel.reportClientError` (private), but have two different
public entry points for two different triggers:

- `reportPlaybackRuntimeError` — automatic, fired from
  `PlayerScreen.onPlaybackRuntimeError` when ExoPlayer itself throws
  after negotiation already succeeded (network drop mid-stream, a
  decoder error).
- `reportAssetProblem(entry, category)` — user-initiated, a "Report a
  problem" button that opens `ProblemReportPicker` (six
  `ProblemReportCategory` options — Playback Video, Playback Audio,
  Artwork, Content, Language, Subtitle) before sending; the button
  itself only flips a local `showProblemPicker`
  (`remember(entry) { mutableStateOf(false) }`), and only the picker's
  `onReport(category)` actually calls `reportAssetProblem`, so a second
  press before navigating away just reopens the same picker instead of
  spamming duplicate reports. `MovieDetailScreen` is the only detail
  screen with this button (movies only); shows have no season/show
  detail equivalent, so `PlayerScreen`'s `PauseOverlay` is the sole
  report path for an episode (#354) — it must stay ungated by
  `MediaKind.MOVIE` and outside the `hasNextEpisode` conditional so a
  last-episode/single-episode show can still report. Because that path
  runs while `_state.value` is `UiState.Player`, and
  `embeddedCatalog()` has no `UiState.Player` case, `reportAssetProblem`
  must resolve its catalog via `current.previous.embeddedCatalog()`
  when `current is UiState.Player` — the same unwrap every other
  Player-aware call site in `SwarmViewModel` already does — or the
  device lookup silently returns before `reportClientError` ever runs
  and the report never reaches the server (#354 follow-up: this exact
  gap is why "Report a problem" from a show's pause screen looked like
  it worked but no report appeared on the server).

Add a third entry point the same way (a new private call into
`reportClientError` with a distinct `message`) rather than overloading
either existing function with a new meaning.

## Pause overlay (#537) and pickers (#497)

The pause scrim lets the paused frame show through but is dark enough for
text to read on bright scenes (about 0.48 black base, darker toward the left
title and the bottom controls). The first #537 pass at 0.28 was too light —
users could not read the text or controls. Do not go lighter than that, and
do not go back to a near-opaque black plate either.

Top to bottom, in one screen without scrolling:

1. Title block: "Paused", title, episode line, metadata, genres, cast,
   one-line synopsis. Keep the existing pause test tags on those lines.
2. A flexible gap, then the playback bar: icon rewind, elapsed time,
   timeline, remaining time, icon fast-forward, then — to the right of the
   bar — icon-only Next Episode (episodes that have one) and icon-only
   Resume. Resume uses `swarmActionButtonColors` and is the focused control
   when the overlay opens (`PAUSE_RESUME_BUTTON`). Transport glyphs are
   drawn on a `Canvas` wrapped in a full-size centered `Box` (the TV
   `Button` content row is start-aligned), and the play triangle is placed
   so its centroid — not its bounding box — sits on the button's center. Next Episode stays
   `PAUSE_NEXT_EPISODE_BUTTON` and is absent for movies. Neither button
   shows a text label. Rewind and fast-forward step 15 s through
   `seekFromPause` / `coalescedSeekTargetMs` and do not resume.
3. A compact row under the bar: Audio Boost, Audio language, Subtitles
   as icon-only round buttons (speaker with waves, speech bubble, captioned
   screen — no heading or value text), then, for an episode of a browsable
   show, an icon-only Seasons button (bulleted list,
   `PAUSE_SEASONS_BUTTON`). Seasons stops playback (position saved as on
   any exit) and opens the show on the paused episode's season with that
   episode focused (`showSeasonsTarget`, `ShowSeasons.focusEpisodeFingerprint`);
   Back from there returns to where the viewer came from. Then "Report a problem"
   (`PAUSE_REPORT_PROBLEM_BUTTON`). The report control only opens the
   picker. It stays outside the `hasNextEpisode` branch and is not limited
   to movies.
4. "More like this" last. Down from the controls reaches it; Down from a
   poster does not leave the shelf.

- Audio Boost, Audio language, and Subtitles on the pause overlay are
  `PauseDropdown`s, not rows of chips: one icon-only button (accessible
  name = the setting, state description = the current value or the Audio
  Boost unavailability note). OK opens a centered modal `Dialog` titled
  with the setting name, holding a height-bounded scrolling list with
  focus on the current choice. Choosing an option or pressing Back closes
  it and returns focus to the icon. With no options the icon is disabled.
  Use the same picker for any new multi-value pause setting. Option test
  tags (`*_OPTION_PREFIX + index`) only exist while the modal is open, so
  UAT tests must select the picker tag first. The icon uses
  `swarmQuietButtonColors`; the modal list stays high-contrast
  `SelectableChip`s.
- Fire TV's `VideoPlayerPool` applies Audio Boost to decoded PCM through
  `AudioBoostProcessor`. Off copies the samples exactly. At +3, +6 or +10 dB
  all channels share one multiplier. A 5 ms lookahead limiter eases it down
  before a loud peak and back up after it; never pick a gain per buffer, which
  clicks at buffer edges. `AudioBoostSink` shifts timestamps by the delay and
  drains the held audio at end of stream. Keep it attached while Off so the
  menu can change the level without restarting playback. Passthrough and Roku
  outputs cannot use this control.
- Feed the dropdown `PauseDropdownOption(label, value, isSelected)` values
  (`PauseDropdownOptions.kt`); a row hands back its own `value`, never an
  index, so a track list that changes while open cannot apply the wrong
  track (#505). Track names are untrusted container metadata: every label
  is shown through `pauseDropdownDisplayLabel`, which strips control, bidi
  override and zero-width characters plus the dropdown's own ✓/▴/▾ marker
  glyphs, collapses whitespace, and caps length. Only the dropdown adds
  the ✓, and only to the really selected row. Keep that rule for any new
  picker that shows file-supplied text.
- "More like this" posters must make focus unmistakable on the dark scrim:
  thick `SwarmAccent` focused border, accent glow, 1.12x lift, unfocused
  posters dimmed, and `LazyRow` content padding so the lift is not clipped.
  A scale change alone is not visible enough.
  `app/src/testDebug/.../PauseShelfFocusHighlightTest.kt` checks this without
  a TV: it draws the real pause screen with Robolectric and drives it with
  D-pad keys. It finds the private `PauseOverlay` by name and passes its
  arguments in order, so update that list when the signature changes.

- While paused, block focus on both the Compose video surface and the
  native Media3 view and its descendants. Keep Down on the bottom shelf.
  Never set `focusProperties { canFocus = true }` on a container: it cascades
  onto every focus target below it and makes `focusGroup`/lazy-row containers
  focusable themselves, so focus lands on an invisible container instead of a
  card. Override `canFocus` only to block (e.g. while a modal is open). Drive poster
  dimming from the TV card's interaction source and apply it to the artwork
  so the card can draw its full focus border and glow.

## Live data must not move focus

A cold start paints the saved library first and merges live data in place
(#781), so anything can change under a focused card. Don't key a
`requestFocus`/`scrollToItem` effect on list contents or counts, and stop
automatic initial focus once the viewer presses a D-pad direction
(`CatalogScreen` does both). The same goes for every page opened from the
library: key on what identifies the title (`entry.fingerprint`), never on the
entry itself, whose details can change (`MovieDetailScreen`). Never set `loading` for a refresh of a library
that is already on screen (`refreshLibraryInPlace`, not `openCatalog`).

A lazy list only follows its first visible item, so anything added between that
one and the focused one pushes focus away. Give every item in a browse list or
grid a key and track it with `rememberFocusedItem` (`FocusedItem.kt`), which
holds the focused item where it is when the contents change.

## Browsing stays off the main thread (#784)

- `CatalogScreen` draws a finished `CatalogPage` (`CatalogPage.kt`), prepared in
  the background. Add new shelves, filters or groups there, never in a
  `remember` while composing. Render from the page's own `input` (tab, category,
  search), which can lag the viewer's latest choice.
- The last page stays up while the next is prepared. A page made under other Kid
  Mode rules is dropped: keep `UiState.Catalog.restriction` set wherever
  `entries` are filtered.
- With Kid Mode on, a page or stream whose title leaves the library closes: a
  corrected rating may be why it left. A new `UiState` that holds a title must
  do so too, in `replaceEmbeddedCatalog` and `stopWhatKidModeHides`.
- Minimized music and a stream being replaced hold the library too, and lead back
  to it from any screen, Settings included. Anything new that holds one belongs in
  `LibraryHolders`. Kid Mode rules change only through `applyKidModeRules`, which
  filters every copy in the same step.
- An arrow pressed before a picked tab or category is up waits for that page.
  Moving through the page about to be replaced loses the press.
- Coming back to the library, that last page can be out of date (the title just
  watched has moved or gone). Rows and grids take an `InitialFocus`: they may
  scroll at once, but take focus only when the page has caught up.
- One `BrowsePreviewCoordinator` lasts as long as its screen. Read its state and
  `preview` only in the focused card, and pass the preview down as `() -> BrowsePreview?`.
  Reading either at screen level redraws every card on each remote press.
- `publishCatalogUpdate` filters and regroups on `Dispatchers.Default`, newest
  catalog wins. Don't group the whole library on the main thread. A
  change that keeps the same titles (a server's status) reuses the groups.
