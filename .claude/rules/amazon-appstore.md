---
paths:
  - "clients/tv-android/**"
  - "assets/amazon/**"
  - "scripts/ci/check-fire-tv-apk.sh"
  - "docs/releasing/**"
---

# Amazon Appstore rules for the Fire TV app

What Amazon checks before it lists SWARM, and how this project meets it. When
work turns up another Amazon rule, add it here in the same change. Write down
only what Amazon's page or console says, and link the page.

## The file

- **Target Android 16 (`targetSdkVersion` 36).** Amazon refuses new apps and
  updates below the minimum for the Fire OS version, and
  [Fire OS 16 needs 36](https://developer.amazon.com/docs/app-submission/device-filtering-and-compatibility).
- **Send only a release file that CI signed.** Never a debug build, and never one
  signed with another key: an update must carry the key of the version before it.
- **Every upload needs a higher version code.** CI sets it.
- **Both `arm64-v8a` and `armeabi-v7a`**, or older Fire TVs lose the app.
- **No Google Play Services.** Fire TV does not have them.
- **Ask for no permission the app does not use.** Amazon's test list names
  camera, microphone, precise location, phone and SMS permissions as ones to
  avoid. A library's manifest can add one, so check the built file.
- `scripts/ci/check-fire-tv-apk.sh` checks the signature, both processors, the
  debug flag, `FOREGROUND_SERVICE` and the credits. Extend it when a rule can be
  checked by a script.

## How the app must behave

From Amazon's [test criteria](https://developer.amazon.com/docs/app-testing/test-criteria.html)
and [media app requirements](https://developer.amazon.com/docs/fire-tv/multimedia-app-requirements.html):

- **Something is always highlighted.** Every screen and dialog opens with a
  button selected and visibly highlighted, and OK works at once. This is the
  fault we shipped most often. Check it on a real TV, also after Back.
- **No dead ends.** Up, Down, Left, Right, OK and Back reach and leave
  everything. No touch wording or touch pictures.
- **Back** goes to the previous screen or closes the dialog. On the first screen
  it leaves the app or asks once.
- **Home** leaves within 2 seconds, and coming back restores the place.
- **Loading over 15 seconds** shows a message or a moving indicator.
- **Text is readable from 3 metres**, the layout is made for 1920 x 1080 and
  fills at least 80% of the screen, centred. Ask for as little typing as possible.
- **Sound.** Ask for audio focus before playing and play only when it is granted.
  Stop when it is lost, pause or lower the volume when it is borrowed, and give it
  back at the end. Never change the TV's own volume.
- **Unplugged or switched-off TV.** Pause, and stay paused on return.
- **Screensaver.** Hold the screen on only while something plays.
- **No crash, freeze or raw error text.** Show a sentence a person can act on.

The code for sound, HDMI and the screensaver is described in the
[TV client UI conventions](../skills/tv-client-ui-conventions/SKILL.md).

## The listing

[assets/amazon/listing.md](../../assets/amazon/listing.md) holds every text,
picture and answer. Change it in the same change that makes it untrue.

- **Fire TV shows only the first 200 characters** of the short description. The
  long description holds 4,000 characters of plain text.
- **No transparency** in the Fire TV icon, background and screenshots. The small
  and large icons need it.
- **Screenshots show only the public demo library.** Never show anybody's own
  library or films we have no rights to, and keep the demo credits in the text.
- **Tablet pictures are required** although SWARM is not offered on tablets.
- **Amazon selects tablets and cars by itself** when a file is uploaded. Untick
  them, and leave every Fire TV ticked. DRM: No.
- The answers about data must match the app and the privacy policy. Check both
  before a submission.

## Review

- **The reviewer has no media server.** *Try the demo server* on the first screen
  is how they see the app. It must stay there and work without an account, and
  the testing note must say so.
- **Do not break the demo while a version is in review.** A server release updates
  the demo server by itself, within a day. Check the demo before submitting and
  again once it runs the new release.
- **Test the exact file you send** on a real Fire TV: the demo, a film, an
  episode, a song, Home and back, Back out of every screen, and an update over the
  version before it.

## Never

- Never submit, tick the export compliance box or answer a legal question for the
  person. Fill in the form, then let them read, tick and submit.
- Never say it works on a Fire OS version nobody ran it on. Say which TV and which
  version you used.
