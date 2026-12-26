# Install SWARM on a phone

How to put the SWARM app on your own phone or tablet, without an app store.

| | How to install it |
|---|---|
| **Android phone or tablet** (Android 8 or later) | [Download it](#android) on the phone |
| **iPhone or iPad** (iOS or iPadOS 16 or later) | [From a Mac](#iphone-and-ipad) |

Both apps are new, so you may find rough edges. The Android app has been installed on a real phone. The
iPhone app had only been tried in the simulator when this was written.

You also need SWARM Server running on the computer that holds your media. Get it from
[Releases](https://github.com/SWARM-Media-Steaming/swarm/releases).

## Android

You need no computer, cable or developer settings.

### 1. Download and install

1. On the phone, open the [latest release](https://github.com/SWARM-Media-Steaming/swarm/releases/latest).
2. Under **Assets**, tap the file ending in `_android.apk`. The `_fire-tv.apk` file is for TVs.
3. Open the downloaded file. The first time, Android says it can't install apps from this source. Tap
   **Settings**, turn on **Allow from this source**, go back and tap **Install**.
4. If Play Protect warns about an unknown app, choose to install anyway. It warns because the app is not from
   the Play Store.

**Samsung says "Unknown app blocked"?** That is Auto Blocker. Open **Settings → Security and privacy → Auto
Blocker** and turn it off, then open the file again. Turn it back on afterwards, because it protects you from
harmful apps. You will need to turn it off again for each update. On newer phones it can turn itself back on
after 30 minutes.

**Already have a copy you built yourself?** Uninstall it first, this one time. The two are signed with
different keys, so one can't install over the other. You will have to add your servers again.

### 2. Connect it to your SWARM Server

1. Open **SWARM** on the phone, on the same Wi-Fi as your computer.
2. Tap your server under **On this network**. If it isn't there, or you are away from home, tap **Get a
   code**.
3. The phone shows an 8-digit code. On the computer, open SWARM Server, go to **My Devices → Approve a
   device**, enter the code and approve the phone. The code lasts about five minutes.
4. Your library opens on the phone. You only do this once.

No server yet? Tap **Try the demo server**, when it is offered.

### Update the app

Download the newer file from [Releases](https://github.com/SWARM-Media-Steaming/swarm/releases) and open it.
Install over the old app, without removing it, and your servers and settings are kept. The app does not
update itself.

### Or build it yourself

You only need this to try changes to the code. Install [Android Studio](https://developer.android.com/studio),
open it once, add **Android 16 (API 36)** under **Settings → Languages & Frameworks → Android SDK**, and run
`brew install openjdk@17`. [Get the latest code](#get-the-latest-code), then run this on a Mac:

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME=/opt/homebrew/opt/openjdk@17
clients/mobile/gradlew -p clients/mobile :androidApp:assembleDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv && \
  open -R clients/mobile/androidApp/build/outputs/apk/debug/androidApp-debug.apk
```

Send the file to the phone, for example with Google Drive, and open it there as above. With
[USB debugging](https://developer.android.com/studio/debug/dev-options) on and the phone plugged in, you can
instead use `installDebug` in place of `assembleDebug` and leave off the `open` line.

A copy you build can't install over a downloaded one, or the other way round. Uninstall first. On Linux or
Windows, change the two folder paths, and on Windows use `gradlew.bat`.

### If something goes wrong

| Problem | What to do |
|---|---|
| There is no `_android.apk` file | Look for a newer release on the [Releases](https://github.com/SWARM-Media-Steaming/swarm/releases) page |
| "Unknown app blocked" | On Samsung, turn off **Auto Blocker** while you install. See [step 1](#1-download-and-install) |
| "App not installed" when you open the file | The phone has a copy you built yourself, or a newer one. Uninstall it, then try again. You will have to add your servers again |
| The app doesn't find your server | Check that SWARM Server is running and both are on the same Wi-Fi, not a guest network. Or tap **Enter IP address** |
| It works at home but not away | Some mobile networks block direct connections, and the app says so. Try another Wi-Fi network, or check that **My Devices → Remote access → Set up my router automatically** is on in SWARM Server |
| There is no **Get a code** button in your own build | It was built without the SWARM service address. Use the full command above |
| `SDK location not found` | Run the two `export` lines again. They last only as long as the terminal window |
| `INSTALL_FAILED_UPDATE_INCOMPATIBLE` or `INSTALL_FAILED_VERSION_DOWNGRADE` | The phone has a downloaded, newer or differently signed copy. Uninstall it, then install again |

## Get the latest code

You need the code to install on an iPhone or iPad, or to build the Android app yourself. Do this first,
every time. Change the first line if you keep the code somewhere else.

```bash
cd ~/Documents/github/swarm
git switch main && git pull
ls clients
```

The last line should list `mobile`.

No copy yet? Run `git clone https://github.com/SWARM-Media-Steaming/swarm.git`, then `cd swarm`.

Stay in this folder. Every command below runs from here.

## iPhone and iPad

Use an Apple silicon Mac, an iPhone or iPad with iOS or iPadOS 16 or later,
a USB data cable and an Apple Account. You can use a free account. For the
simulator you only need the Mac.

### Set up the Mac

1. Install Xcode 26 or later from the Mac App Store. Open it, accept the
   licence and finish setup. In **Xcode → Settings → Components**, install
   the iOS platform and an iOS simulator runtime. In **Locations**, select
   this Xcode under **Command Line Tools**.
2. Install [JDK 17](https://adoptium.net/temurin/releases/?version=17).
   Install [Android Studio](https://developer.android.com/studio) and use
   its SDK Manager to install Android SDK Platform 36. The shared project
   uses the Android build tools too.
3. Install [Rust with rustup](https://rustup.rs/).
   [Get the latest code](#get-the-latest-code), then set up the build tools from
   the main SWARM folder.

   ```sh
   export JAVA_HOME="$(/usr/libexec/java_home -v 17 2>/dev/null || echo /opt/homebrew/opt/openjdk@17)"
   export ANDROID_HOME="$HOME/Library/Android/sdk"
   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
   ```

4. For the public demo and connections away from home, set the SWARM service
   address in the same Terminal window. You can leave this out for home use.

   ```sh
   export SWARM_RENDEZVOUS_URL=https://stun.swarm-media.tv
   ```

### Install on your device

1. In **Xcode → Settings → Accounts**, sign in with your Apple Account.
   Select your team. Find its ten-character team ID in your developer
   membership details or in the signing settings for a project you own.
   Set `SWARM_APPLE_TEAM_ID` in Terminal or put just the ID in
   `clients/mobile/iosApp/team-id.local`. Keep this file on your Mac.
2. Connect the device, unlock it and tap **Trust** when asked. In Xcode,
   choose **Window → Devices and Simulators** and wait for pairing.
3. On the device, open **Settings → Privacy & Security → Developer Mode**.
   Turn it on, restart, then confirm. Keep the device unlocked.
4. In Terminal, run the install script. If several devices are listed,
   enter the number of the one you want. The script builds, signs, installs
   and starts SWARM, then checks that it is still running.

   ```sh
   scripts/deploy_ios.sh
   ```

5. If iOS asks you to trust the developer, open **Settings → General →
   VPN & Device Management**. Choose your developer profile and trust it.
   Start SWARM again.

### Connect to your computer

1. Install [SWARM Server](https://github.com/SWARM-Media-Steaming/swarm/releases)
   on your computer. Add a media folder and leave the server running. Install FFmpeg and ffprobe
   there for files such as MKV that need conversion.
2. Join the same Wi-Fi. Allow SWARM to use the local network. Tap the
   server in the list, or choose **Enter IP address** and type its address.
   To connect from elsewhere, use **Get a code** with the service enabled
   on both devices.
3. In **My Devices** on the computer, enter the eight digits shown on your
   phone or tablet. Check the device name and approve it. The library opens
   on the phone. Choose a title and tap **Play**.
4. To add another computer, use **Settings → Add Server**. To explore
   without a computer, choose **Try the demo server** on the first screen
   when the service offers it.

### Update or renew

Keep the same team and run the install script again from the updated source.
It installs over the app, keeping your saved servers. If you remove the app
first, your computer has to approve the device again. With a free Apple
Account, the app works for **7 days**. With a paid Apple Developer Program
membership, a development build normally works for **up to one year**,
until its signing profile or certificate expires. Reinstall before it expires
or when iOS stops opening it.

### Simulator

On the same Mac, run this in place of the device steps. It starts the app
on an available iPhone simulator without an Apple Account.

```sh
scripts/deploy_ios.sh --simulator
```

### If something goes wrong

| Problem | What to do |
| --- | --- |
| Xcode missing or licence pending | Open Xcode, accept the licence and select it under Locations. |
| iOS platform missing | Install the iOS platform and simulator runtime under Components. |
| Signing fails | Check the team ID and sign in under Accounts. Use the same team as before. |
| No device or device locked | Use a data cable, unlock the device and trust the Mac. |
| Developer Mode off | Turn it on under Privacy & Security, restart and confirm. |
| Developer untrusted | Trust the developer under General → VPN & Device Management. |
| No servers found | Allow SWARM under Privacy & Security → Local Network. Check the computer’s firewall and Wi-Fi. |
| Code expired | Get another code and enter it in My Devices. |
| No demo or Get a code button | Set the service address and rebuild. The demo also needs space for another viewer. |
| Network blocks playback | Try home Wi-Fi. Away from home, enable automatic router setup on the server. Some networks block the UDP connection SWARM needs. |
| Video will not play | Check that FFmpeg and ffprobe are installed and conversion is enabled on your computer. |
