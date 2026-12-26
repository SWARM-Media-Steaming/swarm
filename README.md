# SWARM

Watch and listen to your own movies, shows and music on your own devices. It is like Plex, but free, and
your media never goes through a cloud.

SWARM Server runs on the computer that holds your media. The apps connect straight to it, at home or
away, and everything is encrypted. An online SWARM service helps your devices find each other, but it
never sees your media.

## Get started

1. **Install SWARM Server** on your computer from
   [Releases](https://github.com/SWARM-Media-Steaming/swarm/releases). Open it, sign in with a SWARM
   account and choose your media folder.
2. **Install the app** on your TV or phone (below).
3. **Connect them.** Pick your server in the app. It shows an 8-digit code. Enter the code in SWARM Server
   under **My Devices → Approve a device**.

Windows, Linux, network drives and settings: [SWARM Server guide](docs/media-server/README.md).

## Install the apps

The apps are not all in stores yet, so you build them from this code. **Get the latest code first**, or the
commands may not match what you have. Change the first line if you keep the code somewhere else:

```bash
cd ~/Documents/github/swarm
git switch main && git pull
```

Run everything below from that same folder, on a Mac.

### Android phone or tablet

You build one file on your Mac, send it to the phone and open it there. No cable needed. First install
[Android Studio](https://developer.android.com/studio) and JDK 17 (`brew install openjdk@17`). Then:

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME=/opt/homebrew/opt/openjdk@17
clients/mobile/gradlew -p clients/mobile :androidApp:assembleDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv && \
  open -R clients/mobile/androidApp/build/outputs/apk/debug/androidApp-debug.apk
```

1. The last line shows the file in Finder. Upload it to Google Drive.
2. On the phone, open it from the Drive app. Allow installs from Drive if asked, then tap **Install**.
3. **"Unknown app blocked" on a Samsung?** Turn off **Settings → Security and privacy → Auto Blocker**,
   install, then turn it back on.

### iPhone or iPad

You need Android Studio and JDK 17 as above, plus Xcode 26 or later, [Rust](https://rustup.rs/) and an
Apple Account. Sign in to Xcode, turn on **Developer Mode** on the iPhone and plug it in. Then run this,
with [your own team ID](docs/mobile-install/README.md#install-on-your-device) in place of `ABCDE12345`:

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME=/opt/homebrew/opt/openjdk@17
export SWARM_RENDEZVOUS_URL=https://stun.swarm-media.tv
export SWARM_APPLE_TEAM_ID=ABCDE12345
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
scripts/deploy_ios.sh
```

With a free Apple Account, the app stops opening after 7 days. Run the script again to renew it.

**New to this, or something went wrong?** The [phone install guide](docs/mobile-install/README.md) covers
every step and the common problems.

### Fire TV

Turn on **ADB debugging** on the TV, then run this and pick your TV from the list:

```bash
SWARM_RENDEZVOUS_URL=https://stun.swarm-media.tv scripts/deploy_fire_tv.sh
```

More: [Fire TV setup](docs/development/README.md#install-on-a-fire-tv).

### Roku

Turn on Developer Mode on the Roku, then follow the [Roku guide](clients/tv-roku/README.md).

## Find out more

| I want to... | Read |
|---|---|
| Set up or tune SWARM Server | [SWARM Server guide](docs/media-server/README.md) |
| Put the app on a phone | [Phone install guide](docs/mobile-install/README.md) |
| Manage servers with a SWARM account | [Accounts](docs/guide/managed-platform.md) |
| Understand how it all works | [System guide](docs/guide/README.md), a page to open in your browser |
| Run, change or test the code | [Development guide](docs/development/README.md) |
| Release a version or submit to a store | [Release guide](docs/releasing/README.md) |
| Run the online SWARM service | [Deployment](deploy/README.md) |
| See the technical protocol | [Protocol](docs/PROTOCOL.md) |

Each app has its own notes: [Fire TV](clients/tv-android/README.md), [Roku](clients/tv-roku/README.md),
[phones and tablets](clients/mobile/README.md).
