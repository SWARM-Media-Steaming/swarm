# Install SWARM on a phone

How to build the SWARM app and put it straight on your own phone or tablet, without an app store.

| | Can I install it today? |
|---|---|
| **Android phone or tablet** (Android 8 or later) | Yes |
| **iPhone or iPad** (iOS or iPadOS 16 or later) | Yes, [from a Mac](#iphone-and-ipad) |

Both apps are new, so you may find rough edges. The Android app has been installed on a real phone this
way. The iPhone app had only been tried in the simulator when this was written.

You also need SWARM Server running on the computer that holds your media. Get it from
[Releases](https://github.com/SWARM-Media-Steaming/swarm/releases).

## Get the latest code

Do this first, every time. The phone apps are new, so an older copy of the code may not contain them.
Change the first line if you keep the code somewhere else.

```bash
cd ~/Documents/github/swarm
git switch main && git pull
ls clients
```

The last line should list `mobile`.

No copy yet? Run `git clone https://github.com/SWARM-Media-Steaming/swarm.git`, then `cd swarm`.

Stay in this folder. Every command below runs from here.

## Android

You build one file on your computer, send it to the phone and open it there. You don't need a cable or any
developer settings.

The commands are for a Mac. On Linux or Windows, the two folder paths in step 2 differ, and you open the
folder yourself instead of using `open -R`. On Windows, also use `gradlew.bat`.

### 1. Set up your computer (once)

1. Install [Android Studio](https://developer.android.com/studio) and open it once, so it downloads the
   Android tools.
2. In Android Studio, open **Settings → Languages & Frameworks → Android SDK** and tick **Android 16
   (API 36)**.
3. Install JDK 17: `brew install openjdk@17`

### 2. Build the app

From the main SWARM folder:

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME=/opt/homebrew/opt/openjdk@17
clients/mobile/gradlew -p clients/mobile :androidApp:assembleDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv && \
  open -R clients/mobile/androidApp/build/outputs/apk/debug/androidApp-debug.apk
```

The last line shows the finished file, `androidApp-debug.apk`, in Finder.

The first build downloads a lot and takes several minutes. Later ones are much faster.

The web address is the SWARM service, which lets the app connect away from home. Leave that part out and
the app works only on your home network.

### 3. Send it to the phone and install

1. Upload the file to [Google Drive](https://drive.google.com), using the same Google account as the phone.
2. On the phone, open the **Drive** app and tap the file.
3. The first time, Android says it can't install apps from this source. Tap **Settings**, turn on **Allow
   from this source**, go back and tap **Install**.
4. If Play Protect warns about an unknown app, choose to install anyway. It warns because this is your own
   build and not from the Play Store.

**Samsung says "Unknown app blocked"?** That is Auto Blocker. Open **Settings → Security and privacy → Auto
Blocker** and turn it off, then open the file again. Turn it back on afterwards, because it protects you from
harmful apps. You will need to turn it off again for each update. On newer phones it can turn itself back on
after 30 minutes.

You can send the same file to someone else, and they install it the same way. Only install files from people
you trust. For Google Play, see the [app's README](../../clients/mobile/README.md#publish-on-google-play).

### 4. Connect it to your SWARM Server

1. Open **SWARM** on the phone, on the same Wi-Fi as your computer.
2. Tap your server under **On this network**. If it isn't there, or you are away from home, tap **Get a
   code**.
3. The phone shows an 8-digit code. On the computer, open SWARM Server, go to **My Devices → Approve a
   device**, enter the code and approve the phone. The code lasts about five minutes.
4. Your library opens on the phone. You only do this once.

No server yet? Tap **Try the demo server**, when it is offered.

### Update the app

[Get the latest code](#get-the-latest-code), then repeat steps 2 and 3. Install over the old app, without
removing it, and your servers and settings are kept.

### Install with a cable instead

This is quicker if you install often. It needs a cable that carries data, not only power.

1. On the phone, open **Settings → About phone** and tap **Build number** seven times. On Samsung it is
   under **Software information**.
2. Open **Developer options** (often under **System**) and turn on **USB debugging**.
3. Plug the phone into the computer, unlock it and tap **Allow** when it asks about USB debugging.
4. Run the two `export` lines from step 2, then check that the phone is listed as `device`:

   ```bash
   "$ANDROID_HOME/platform-tools/adb" devices
   ```

5. Build and install in one go:

   ```bash
   clients/mobile/gradlew -p clients/mobile :androidApp:installDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv
   ```

### If something goes wrong

| Problem | What to do |
|---|---|
| `no such file or directory` for `clients/mobile` or `gradlew` | You are in the wrong folder, or your code is out of date. [Get the latest code](#get-the-latest-code) |
| `git pull` says your changes would be overwritten | You have edited a file that also changed. Run `git stash`, then `git pull`. `git stash pop` brings your edit back, and Git says so if the two versions need combining by hand |
| "Unknown app blocked" | On Samsung, turn off **Auto Blocker** while you install. See [step 3](#3-send-it-to-the-phone-and-install) |
| "App not installed" when you open the file | The app on the phone was probably built on another computer, or is newer. Uninstall it, then try again. You will have to add your servers again |
| `No connected devices` when using a cable | The computer can't see the phone. Try another cable, plug in without a hub, and unlock the phone. Or [send the file instead](#3-send-it-to-the-phone-and-install) |
| `adb devices` says `unauthorized` | Unlock the phone and tap **Allow**. If nothing shows, unplug it and plug it in again |
| `SDK location not found` | Run the two `export` lines again. They last only as long as the terminal window |
| `INSTALL_FAILED_UPDATE_INCOMPATIBLE` | The app on the phone was built on another computer. Uninstall it from the phone, then install again. You will have to add your servers again |
| `INSTALL_FAILED_VERSION_DOWNGRADE` | The phone has a newer build. Get the latest code and try again |
| The app doesn't find your server | Check that SWARM Server is running and both are on the same Wi-Fi, not a guest network. Or tap **Enter IP address** |
| There is no **Get a code** button | The app was built without the SWARM service address. Use the full command in step 2 |
| It works at home but not away | Some mobile networks block direct connections, and the app says so. Try another Wi-Fi network, or check that **My Devices → Remote access → Set up my router automatically** is on in SWARM Server |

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
