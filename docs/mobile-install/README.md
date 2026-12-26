# Install SWARM on a phone or tablet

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
3. Install [Rust with rustup](https://rustup.rs/). Download the
   [SWARM source](https://github.com/SWARM-Media-Steaming/swarm) with Git.
   Open Terminal in the SWARM folder and set up the build tools.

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

1. Install [SWARM Server](https://swarm-media.tv/) on your computer. Add a
   media folder and leave the server running. Install FFmpeg and ffprobe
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

## Android

Use [the Android build instructions](../../clients/mobile/README.md#build-and-test).
The Android app also shows a code for **My Devices** on the computer.
