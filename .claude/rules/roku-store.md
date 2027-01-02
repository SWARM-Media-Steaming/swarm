---
paths:
  - "clients/tv-roku/**"
  - "assets/roku/**"
  - "scripts/deploy_roku.sh"
  - "docs/releasing/**"
---

# Roku Streaming Store rules for the Roku app

[assets/roku/listing.md](../../assets/roku/listing.md) holds the store texts,
pictures, sample deep links and answers.

What Roku checks before it lists SWARM, and how this project meets it. When work
turns up another Roku rule, add it here in the same change. Write down only what
Roku's page or dashboard says, with its number. Read on 2026-12-27:
[certification criteria](https://developer.roku.com/dev/docs/certification),
[tests](https://developer.roku.com/dev/docs/cert-tests),
[Static Analysis](https://developer.roku.com/dev/docs/static-analysis-tool-1),
[App Behavior Analysis](https://developer.roku.com/dev/docs/channel-behavior-analysis-tool)
and [manifest](https://developer.roku.com/dev/docs/channel-manifest). The pages
open in a browser but refuse automatic downloads.

Roku runs two automatic tests. Failing either one blocks the submission.

- **Static Analysis** starts when a package is saved. Only errors block. 0.4.60 had
  none, and 10 warnings: four for `InitClientCertificates()`, which Roku will remove,
  five for memory monitoring calls we did not make, and one for the dialog signals
  below. Never call `InitClientCertificates()` again.
- **Memory monitoring (3.9, 3.10).** Keep all five calls in `MemoryMonitor.bs`:
  `EnableMemoryWarningEvent`, `GetChannelMemoryLimit`, `GetMemoryLimitPercent`,
  `GetChannelAvailableMemory` and `EnableLowGeneralMemoryEvent`. Static Analysis
  looks for each name. Other developers quote Roku as making a missing one an error
  from 2026-10-01, though 0.4.60 still got warnings in December.
- **App Behavior Analysis** is started by hand, after the deep links are saved. It
  took about 25 minutes. It checks launch and playback speed, three deep links and
  the screensaver on a Roku of theirs, through the public demo, so the demo must be
  up. 0.4.60 passed all six on an Ultra (4800X). It does not test Back, captions,
  instant replay or browsing with the remote.

## What blocks a submission

- **Launch signal (3.2).** Call `signalBeacon("AppLaunchComplete")` once, when the
  first usable screen is drawn or when a deep link starts to play. The limit is 15
  seconds. A dialog the viewer must answer before the first screen needs
  `AppDialogInitiate` and `AppDialogComplete` around it.
- **Deep links (5.1, 5.2).** `Main(args)` and a running app (`roInput`) must both
  accept `contentId` and `mediaType`. Keep `supports_input_launch=1`.
  - `movie`, `episode` and `tvSpecial` play at once, from the saved position.
  - `series` plays the next episode to watch, or the first one.
  - Never show a "resume or start over" question or a details page in between.
  - An unknown title or type opens the first screen. A TV that is not connected
    yet connects first, then plays it.
- **Voice keyboards (4.12).** Type a PIN, password or email only in a
  `Standard...Dialog` or `Dynamic...` keyboard node, never in `PinDialog`,
  `KeyboardDialog` or a keyboard of our own.
- **Manifest (6.1, 6.4).** A version above `0.0.0` that rises with every upload,
  `rsg_version=1.3` (required since October 2026), and pictures whose size and file
  type are right:

  | Entry | Size |
  | --- | --- |
  | `mm_icon_focus_fhd` | 540 x 405 |
  | `mm_icon_focus_hd` | 290 x 218 |
  | `splash_screen_fhd` | 1920 x 1080 |
  | `splash_screen_hd` | 1280 x 720 |
  | `splash_screen_sd` | 720 x 480 |

- **Package of 4 MB at most (3.7).** Look at the size after adding a picture.
- **Forbidden:** `roAppManager.LaunchApp`, `ShowChannelStoreSpringboard`,
  `UpdateLastKeypressTime`, a screensaver of our own, opening another app, and
  calling the Roku's own control address (port 8060) from inside the app.

## How the app must behave

- **Speed (3.3 to 3.6).** Answer a button within 250 ms, change screens within 3
  seconds, start playing within 8. Show a spinner for anything over 3 seconds.
  Roku measures this on a Streaming Stick+ (3810X) or Premiere+ (3921X), so a fast
  TV proves little.
- **Back (4.6)** returns "directly" to the previous screen. On the first screen it
  leaves the app, after one question at most. Out of a video that is one press, and
  the test for 4.10 says so too ("Press Back to exit playback"). Up to 0.4.60 the
  first Back only paused, as on Fire TV. Search results are not the first screen, so
  Back goes from them to the library.
- **The `*` button (4.4)** belongs to Roku while a video plays. Use it only while
  our own controls cover the video.
- **Instant replay (4.9)** goes back 10 to 25 seconds. Ours seeks 12, because a seek
  lands on the picture before the place asked for. Rewind, fast forward and replay
  must work while the video plays: up to 0.4.60 they did nothing until it was paused,
  and only pressing the real buttons showed it.
- **Not for us yet:** Continue Watching (4.13) and Instant Resume (4.14) start to
  count above 5 million streaming hours a month.
- **Thumbnails while winding (4.7)** for anything over 15 minutes. They come from
  the server, as a BIF file or as HLS or DASH thumbnails. Ours are single JPEGs from
  the server, one per 5 seconds, shown by the app. Roku has not confirmed that this counts.
- **Saved positions (4.10)** for anything over 15 minutes, kept for 30 days or more.
  The tester leaves a video with Back and looks for a "resume option", so the button
  on a film's page says *Resume* then, not *Play*.
- **Captions (4.8)** follow the Roku's own caption settings: on, off, on replay and
  on mute. Roku OS shows the captions after a replay by itself, also when the app
  does the seek.
- **Autoplay (4.8).** When `roDeviceInfo.IsAutoplayEnabled()` is false, no preview
  starts by itself. Playing what the viewer chose is fine.
- **Updates (4.1)** keep the connection and all saved data. Never rename a registry
  section without moving its values, and always sign with the same developer key.
- **Screensaver (4.5).** Never hold it off.

## Drawing on Roku OS 16

Seen on an onn Roku TV (OS 16.0.4) on 2026-12-28. Other models were not tried.

- An `Effect` node (rounded corners) on boxes that change colour is unreliable: with
  the last button on a page highlighted, all of them turn blue. Use `RoundedBox` in
  `Theme.bs` or a `SwarmButton`, which stretch a small picture from `images/shapes`.
- A picture with an `Effect` is squeezed into its box and not cropped. `ArtworkImage`
  handles that, so show artwork through it.
- `text.ToUpper()` passes the build and then stops the page on the TV. Use `UCase()`.

## Signing in (2.2)

Roku forbids signing in or activating through a web page or another device, and
says so most clearly for subscriptions. The SWARM app on Roku has no sign-in and
sells nothing: the code pairs the TV with the viewer's own computer, as a remote
is paired. SWARM Server on that computer does need a free SWARM account. Nobody at
Roku has confirmed that reading, so:

- Say "connect" and "code". Never "sign in", "log in", "activate", "account" or
  "subscribe" on a Roku screen.
- Show no link to a sign-up or payment page.
- The code text names `stun.swarm-media.tv` as a second place to enter the code,
  as on every other client (#905). A reviewer could read that as activating on a
  web page. If Roku objects, drop it from `ServerCodeText.bs` only; the code
  works the same.
- Keep *Try the demo server*, which needs no code at all.
- Tell the tester about the account of SWARM Server in the testing note. The
  person decides what to declare in the dashboard.

## The listing and the review

- A 540 x 405 poster without transparency, up to six screenshots of 1920 x 1080
  (JPEG or PNG), a name of 30 characters, a description of 300 characters for the
  TV and one of 1,500 for the web, all without the word "Roku". There is no video.
- Privacy, terms, support and "learn more" pages, and the name, email and phone
  number of an administrative and a technical contact.
- The dashboard takes only a `.pkg` signed on a Roku. Its form also names `.zip`, but
  refuses ours with "Package file has an invalid header" (tried 2026-12-27).
- The deep link form opens only after a package is uploaded.
- Countries, "made for kids", a category and an age rating. An app with anything
  unrated in it is "Content Not Rated".
- Sample deep links for each `mediaType`. They must point at titles in the public
  demo library, because the reviewer has no media server.
- Screenshots show only the demo library.
- A server release updates the demo server by itself, so do not break it while a
  version is in review. It can take up to a day: see the
  [demo runbook](../../deploy/demo/README.md). Check the demo again after it.
- **Schedule publishing** opens after both tests pass. A first release goes out on a
  weekday between 10 am and 5 pm Pacific, two business days later at the earliest.
  It needs release notes (1,500 characters) and three statements that only the
  person may tick: tested and within Roku's agreements, authority and rights to the
  content, and privacy laws.

## Testing on a real Roku

- The person types the developer password themselves, into the Roku's page or
  `deploy_roku.sh`. Never ask for it in chat, and never write it down.
- Button presses from a computer need **Settings, System, Advanced system settings,
  Control by mobile apps, Network access** on Permissive. "Limited" answers 403.
- A Roku holds one developer app. Installing replaces it but keeps its saved data.
- Press every button on every page with the public demo, the last one in each row
  too, and look at a picture of the screen. Ask Buzz failed on every Roku up to 0.4.60
  while all tests passed.
- `tests/device_parity.py` is written for a full library. With the demo, 8 of its 14
  tests fail: the demo has no genres, converts no video (so no previews), and lacks
  the titles searched for. On OS 16.0.4 the *Enter* key does not close the keyboard.
- Try a server away from home too, with the TV on another internet connection such as a
  phone's hotspot (#906): library, pictures, a film, a converted film, subtitles and music.
- Say which model and Roku OS version you used, and which rules you only reasoned
  about.

## Never

- Never submit without being asked to. When asked, fill in the dashboard, but the
  person confirms the answers they declare, accepts the agreements, and types every
  password.
- Never say it is ready while something under "What blocks a submission" is open.
