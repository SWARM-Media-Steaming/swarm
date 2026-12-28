# Roku Streaming Store listing

Text, pictures and answers for the SWARM Roku app. The
[Roku store rules](../../.claude/rules/roku-store.md) say what Roku checks.
Screenshots show only the public demo library. Change this page in the same
change that makes it untrue.

**Name:** SWARM

**Description** (no use of the word "Roku"):

```text
Watch your own movies and shows, and play your music, on your TV. SWARM streams them straight from your computer. It's free, with no ads and no subscription.

1. Install the free SWARM Server on your Mac, Windows or Linux computer and sign in with a free account.
2. Choose the folders that hold your movies, shows and music.
3. Open SWARM on your TV and enter the code it shows in SWARM Server.

Browse your library with artwork, pick up where you left off, save titles to your Watchlist, and turn on Kid Mode when children are watching.

Just want a look? Choose "Try the demo server" on the first screen. You don't need a computer.

SWARM plays media you already have. It does not come with movies, shows or music of its own. Your computer needs to be on, and on the same network as your TV.

Need help? Visit swarm-media.tv/support or email support@swarm-media.tv.

Screenshots include "Spring", "Big Buck Bunny", "Tears of Steel" and "Caminandes" (c) Blender Foundation, studio.blender.org, licensed under CC BY 3.0 and 4.0, and music by Kevin MacLeod, incompetech.com, licensed under CC BY 4.0, and by Kimiko Ishizaka, licensed under CC0.
```

**Keywords:** media server, home media, personal media, media player, my movies, my music, home theater, local media

**Privacy policy:** https://swarm-media.tv/privacy/

**Support:** support@swarm-media.tv, https://swarm-media.tv/support/. Roku also
asks for a phone number, which only you can give.

**Note for the tester:**

SWARM plays media from the viewer's own computer. For review, choose *Try the
demo server* on the first screen. It needs no code, no account and no computer.
The code on the first screen pairs the TV with the viewer's own computer. The TV
app has no sign-in and nothing to buy. SWARM Server, the program on the viewer's
computer, uses a free SWARM account.

## Sample deep links

They open the public demo library, also on a TV that was never connected.

| mediaType | contentId | Expected |
| --- | --- | --- |
| `movie` | `demo.big-buck-bunny` | Plays Big Buck Bunny |
| `series` | `demo.caminandes` | Plays the next episode of Caminandes |
| `season` | `demo.caminandes.s1` | Opens season 1 of Caminandes |
| `episode` | `demo.caminandes.s1e2` | Plays episode 2, Gran Dillama |

## Answers for the Developer Dashboard

You declare these to Roku, so read them before you submit.

| Question | Answer |
| --- | --- |
| Category | Movies & TV, or the closest one offered |
| Language | English |
| Price and countries | Free. No in-app purchases, no subscription |
| Advertisements | None |
| Directed to children | No |
| Account or sign-in required | You decide. The TV app has no sign-in, and the demo needs none. SWARM Server on the computer needs a free SWARM account |
| Content rating | The demo films include science-fiction action (Tears of Steel) and slapstick |

## Pictures

| Field | File |
| --- | --- |
| Store picture, 540 x 405, no transparency | `store-picture-540x405.png` |
| Screenshots, 1280 x 720 | All files in `screenshots/` |

## The package

The store takes a package signed on a Roku, not the `_roku.zip` of a release.
You make it on your own Roku, because it needs its developer password: install
the release file, open the Packager on the Roku's developer page, enter a name
and the signing password, and download the `.pkg` file.

**Always use the same signing key.** With another key an update loses the
viewer's connection and history. Keep the signing password and one signed
package somewhere safe: both are needed to put the key on another Roku.
