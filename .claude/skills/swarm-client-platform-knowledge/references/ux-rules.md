# UX rules that must hold on any SWARM client

Generalized from Fire TV's `tv-client-ui-conventions` skill, which stays the authority for
Compose-specific implementation detail. This file is the platform-neutral version: what
must be true regardless of whether the platform is Compose for TV, SceneGraph, or
something future.

Everything here is written for a TV and a remote. A phone or tablet follows the same
rules, except where [Touch screens](#touch-screens-phones-and-tablets) says otherwise.

## Shared palette — one visual identity across every SWARM surface

These are shared with the STUN server's and media server dashboard's own `:root` CSS
variables. Porting a new client means porting these **hex-for-hex**, not "something close":

| Token | Hex | Role |
|---|---|---|
| Background | `#101828` | app background |
| Surface | `#151F32` | cards, panels |
| SurfaceMuted | `#1F2A44` | secondary surfaces, unfocused chip fill |
| Border | `#31405F` | default borders |
| Accent | `#00C2FF` | focus color, primary accent (cyan) |
| AccentHot | `#F5C451` | pressed color, "gold" accent |
| Error | `#FF5D7A` | errors, destructive actions |
| Like | `#FF4D67` | the like/heart badge specifically (distinct from Error) |
| Green | `#34D399` | success, "connected"/"online" |
| Text | `#ECF6FF` | primary text |
| Muted | `#9FB0C9` | secondary text |
| on-Accent foreground | `#04263A` | text/icon color on top of Accent or AccentHot fills |
| pressed foreground | `#241A00` | text/icon color on top of a pressed-state fill, where distinct from on-Accent |

If a client platform's design work needs a new semantic color, add the matching CSS
variable on the server dashboard side too (and vice versa) — don't let a client-only color
drift the shared identity apart. This is a [[swarm-cross-client-parity]] trigger, not just
a client concern.

## The one button interaction language

Every conventional action button uses the same three-state sequence, always: **white at
rest, cyan when focused, gold while pressed**, with the on-Accent foreground color for text
on both the focused and pressed states. Do not let a platform's default button styling
leak through unstyled — every interaction state must be set explicitly, not left to
inherit a platform default that was never designed against this palette. (Fire TV's own
skill documents a real, live bug from exactly this: a button that looked correct at rest
turned illegibly dark the moment focus landed on it, because only the resting/default color
pair had been set and the framework's own built-in focus color silently took over.)

Selected/toggled state (shuffle on, a selected filter chip) is communicated by the label
text or font weight, not by breaking this three-color sequence with a fourth ad-hoc color.

## Focus is a first-class design concern, not an afterthought

- **Every screen must land initial D-pad focus somewhere specific** the instant it appears
  — never leave focus on "whatever the platform's default focus search finds first," and
  never leave it unset (which strands the remote with no visible focus target at all).
  When a fresh instance of a screen/overlay appears, re-request focus explicitly; key this
  off of "is this genuinely a new instance," not off of every recomposition/redraw, or a
  routine state update can steal focus back from wherever the user just navigated to.
- **A modal/overlay drawn on top of other content must explicitly trap focus** — visually
  covering something is not the same as making it unreachable by D-pad. Disable focus on
  whatever's behind the overlay for as long as it's showing, and always pair this with the
  overlay handling the physical Back key itself (see below).
- **Two distinct card-focus idioms coexist by design**, not by accident: shelf rows /
  quick-access rows / season / episode rows deliberately **do not grow on focus** (only a
  very slight press-shrink) — focus there is signalled by container/border color instead.
  Full grids (Browse-All screens) and a few specific rows (pause-screen recommendations,
  server rows) **do** grow on focus. Reproduce this split rather than picking one style for
  everything; it was a deliberate, live-tuned decision (see `CatalogCard` vs.
  `MovieShelfScreen`'s grid cards in the Fire TV source for the concrete before/after).
- **A show is browsed on one two-pane screen** (#495): seasons (then Specials/extras) listed
  on the left and a continuous list of episodes on the right. Focusing a season jumps to
  its section. D-pad Up and Down navigate across seasons and update the left highlight.
  Music uses matching panes for albums and tracks, previewing the highlighted album.
  Up and Down stay in the current pane at either end of its list or actions.
  Left or Back from the right pane returns to the highlighted row, and a second Back
  leaves the show or artist.
  A Browse-All full grid also shows the originating shelf or genre name at the top of the
  page (same muted, black-weight heading as the Movies/Shows/Music catalog shelves) so the
  selected category remains visible after leaving the row that opened it (#353). The title
  is a label only — physical Back still dismisses the screen.
- **Any "scroll a list then focus an item in it" sequence needs two real steps**, not one:
  scroll/programmatically position the list to the target index, wait for that layout pass
  to actually complete, *then* request focus. Requesting focus on an item that hasn't been
  laid out yet silently no-ops on every platform's UI framework, not just one.
- A search/text field must **never re-filter live as the user types** in a D-pad
  environment — apply the filter only on explicit submit (platform's equivalent of an IME
  "Done" action). Typing that triggers a recompose/relayout underneath a still-focused text
  field reads as the field mysteriously losing focus or "kicking you out."
- Search spans Movies, Shows, and Music. Display ranked shelves and keep the applied
  query on screen in the Clear action. Returning from a result or its Browse-All grid
  restores that query and the selected card. Clearing restores the originating tab.
- A text-entry field should **only open the on-screen keyboard on an explicit D-pad
  Center/Enter press while focused**, never merely from receiving focus as the user arrows
  past it — a keyboard that pops open every time focus passes over a field is a real,
  confirmed-live annoyance, not a hypothetical one.

## Back button semantics

The platform's physical Back key is the *only* way to close a modal/overlay/filter
panel — never add an on-screen "Cancel"/"Back" button next to it; it's redundant D-pad
real estate the user has to navigate around, and every overlay already gets a working
physical Back for free once it's wired up.

Back on the home screen must never be swallowed: with no previous screen it leaves the
app (Roku certification 4.6 allows at most one confirmation dialog). That includes a
library opened directly at startup.

Two navigation surfaces get **more than one Back tier**, and both must be reproduced:
- The catalog browse page: Back first closes the search popup if it's open, then scrolls
  to the top and focuses the top bar (search icon / Movies / Shows / Music); only a
  *second* Back (with the top bar already focused) continues to the screen's real Back
  action. The top bar sits outside the scrolling page, so DOWN from it is explicit (scroll
  the target into composition, then focus the picked category's tile, else the first tile,
  else the first asset) rather than left to the platform's geometric focus search — which
  left the top bar reachable but impossible to leave downward.
- The video/music player: on Fire TV, Back dismisses a visible scrub bar while playback
  continues. From the bare video surface Back pauses, and Back from the pause overlay
  exits. On Roku one Back leaves the video at once, keeping its place, because its store
  requires that (certification 4.6); OK and Play open the pause screen there.
  Music's Back **minimizes** the player instead of stopping it —
  the visible on-screen Close/Stop control is the only way to actually end music playback.
  These are two intentionally different semantics for two intentionally different media
  types, not an inconsistency to "fix."

## Loading, empty, and error states

- A dedicated loading state/screen for **cold start and navigation-level loading** (browsing,
  connecting) is expected and should have personality (Fire TV rotates through a large list
  of themed loading messages) — but **mid-playback buffering must never replace the video
  frame with a full-screen loading treatment**. Keep the last rendered frame on screen and
  surface buffering through the same lightweight toast/notification mechanism used for
  other transient status, so the picture never visibly "goes away" just because the network
  blipped.
- During playback, "Buffering" is the **only** toast the player itself raises (#542).
  Adaptive quality changes — stepping the bitrate down to stop buffering, or back up once
  the network recovers — stay silent (log them for diagnostics if useful); never toast
  "Lowering/raising video quality".
- Every list/grid needs an explicit, worded empty state ("No shows in the catalog yet.",
  "No matches for the current search/filter.") — never a bare blank area a user might read
  as "still loading" or "broken."
- Toast/notification conventions: three severities (success/warning/error) with
  increasing duration (roughly 4s/5s/7s), a small fixed cap on simultaneously visible
  toasts (drop oldest), and re-showing an identical message refreshes its timer instead of
  stacking a duplicate. Toasts are always non-focusable — they must never be reachable by
  or steal D-pad focus.
- Fail-open features (previews, prefetch, background sync, notification dismiss, like
  round-trip) never surface an error toast on failure. Fail-loud features (explicit user
  actions, connection state, active-playback failures) always do. See state-model.md.
- **A user pressing Connect always gets an answer.** "Silent on failure" is right for a
  background reconnect and wrong for a button someone just pressed: no feedback reads as a
  broken button. A failed user-initiated connect says so in plain words ("Couldn't reach X
  right now. Make sure it is turned on and on the same network as this TV.") without
  implying the pairing is at fault, and a connect that takes seconds shows "Connecting…".
- **A status word must mean what the control beside it needs.** "Connected" means there is
  a session and Browse can open it. "Found on the network" is a different state ("available")
  and must not share the word, or a list shows "connected" next to a greyed-out Browse. If a
  found, paired server is on screen, the primary action must be able to use it (Browse
  connects first, then opens the catalog) instead of dead-ending until the person finds the
  row's own Connect button.

## Layout for a 10-foot screen

- Reserve an action-safe margin around the edges of every non-video/non-player screen
  (roughly 5% per side is the Fire TV baseline) so nothing critical sits under a TV's
  overscan-prone edge. The video/player screen itself is the one deliberate exception —
  it's full-bleed.
- A detail screen (movie/show detail) must fit its primary action (Play) on screen
  **without scrolling** — a D-pad "press select to watch" flow that requires scrolling
  first to reach Play is a confirmed bad pattern. Trim/truncate secondary content
  (synopsis line clamps, cast list truncation) before you let a detail screen require
  scrolling to reach its main action.
- A full-bleed backdrop image with a horizontal gradient scrim (not a separate banner
  stacked above a poster) is the standard treatment for detail screens — it keeps
  poster/title/text legible regardless of how bright or busy the backdrop art itself is.
- For a "pick one of several short, variable-length options" control (genre filter chips,
  track/subtitle pickers), prefer a wrapping flow layout over a fixed-column grid — a rigid
  grid of short, ragged-length labels reads as visually unbalanced; a wrapping "tag cloud"
  reads correctly at any option count. Reserve strict grids for uniform-sized tiles
  (artwork cards) where a rigid grid is actually the right shape.

## Keep-awake, not a wake lock

Prevent the platform's screensaver/sleep only while genuinely relevant — any video
playback, and music playback specifically while actually playing (including while
minimized to a mini-player). Release it immediately on pause/stop/navigate-away. Do not
reach for a broad system wake-lock equivalent that would keep the whole device awake beyond
active playback — that's a meaningfully different (worse) power/behavior contract than what
this rule intends, even though the visible symptom of not having it is the same on first
glance.

## Pause when nobody can see the screen

Losing the foreground or the HDMI output (unplugged, TV input switched, TV off) pauses
video and music at once and saves the position; a hover preview just stops. It stays
paused when the screen returns, and only a press of play resumes. Anything that would
start by itself (next-episode countdown, a stream still being prepared) must wait too.
A device with no HDMI output is never treated as disconnected.

## Touch screens (phones and tablets)

The palette, the wording of messages, loading, empty and error states, and Kid Mode are
the same as on a TV. iPhone and Android follow the same rules here and look the same
([mobile parity rule](../../../rules/mobile-parity.md)). These replace the focus, Back and
10-foot layout rules:

- **Buttons are white at rest and gold while pressed.** Cyan has no focus to show, so it
  marks what is selected (the current tab, a chosen season or filter) and plain text links.
- **Everything that can be tapped is at least 48 dp** each way, including icons drawn
  smaller than that. Icon buttons carry a spoken label, and a state such as "liked" is
  spoken as well as drawn.
- **Text follows the system text size, up to twice as large.** Let rows wrap and pages
  scroll. Two exceptions keep their size because there is nowhere for them to grow: the
  navigation labels (at most 1.3 times) and a number drawn inside an icon.
- **Navigation is at the bottom on a phone and along the side from 600 dp wide.** Decide
  by the width of the window, not the kind of device: split screen makes a tablet narrow.
  Grids add columns with width instead of stretching their cards.
- **Keep content clear of cutouts, system bars and the keyboard.** Only the video picture
  and backdrops go edge to edge.
- **Turning the device must never restart playback or lose the place in a list.**
- **System Back always goes one step up** and leaves the app from the first tab. Do not
  confirm. Overlays may also have a visible close or cancel button, since not everyone
  uses the gesture.
- **Search filters while typing.** The submit-only rule protects D-pad focus.
- **Video controls appear on a tap and hide after 4 seconds**, or later when the viewer's
  accessibility settings ask for more time. They stay while paused. Never put an action
  behind a gesture alone: every one has a button.
- **Every failure offers Try again and a way back**, with the reason in one sentence (see
  `core/connect/ConnectionFailure.kt` for connection reasons). A spinner always ends.
- **Video stops when the app leaves the screen** and keeps its place. Music plays on, with
  controls on the lock screen, and pauses when headphones are unplugged.

## Porting to another TV client

- Compare the installed reference app with the same library and at the same
  normalized canvas size. Keep the shared hero visible across the native
  splash and the first app-rendered frame. Keep the catalog's loading state
  below the fixed navigation row.
- Make automated hardware assertions about outcomes. A screen transition
  must expose its expected controls, and successful playback must advance
  the actual player position. Keep reusable control and test-device details
  in the platform notes. [Roku hardware rules](../../../../clients/tv-roku/TV-RULES.md)
