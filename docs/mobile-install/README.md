# Install SWARM on a phone

How to build the SWARM app and put it straight on your own phone or tablet, without an app store.

| | Can I install it today? |
|---|---|
| **Android phone or tablet** (Android 8 or later) | Yes |
| **iPhone or iPad** | Not yet. The app is still to be built ([#740](https://github.com/SWARM-Media-Steaming/swarm/issues/740)) |

The Android app is new. Its automated tests pass, but it had not been tried on a real phone when this
was written, so you may find rough edges.

You also need SWARM Server running on the computer that holds your media. Get it from
[Releases](https://github.com/SWARM-Media-Steaming/swarm/releases).

## Android

The commands are for a Mac. On Linux or Windows, only the two folder paths in step 3 differ (and on
Windows, use `gradlew.bat`).

### 1. Set up your computer (once)

1. Install [Android Studio](https://developer.android.com/studio) and open it once, so it downloads the
   Android tools.
2. In Android Studio, open **Settings → Languages & Frameworks → Android SDK** and tick **Android 16
   (API 36)**.
3. Install JDK 17: `brew install openjdk@17`

### 2. Set up your phone (once)

1. Open **Settings → About phone** and tap **Build number** seven times. On Samsung it is under
   **Software information**.
2. Open **Developer options** (often under **System**) and turn on **USB debugging**.
3. Plug the phone into the computer. Tap **Allow** when the phone asks about USB debugging.

### 3. Build and install

From the folder that holds this repository:

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export JAVA_HOME=/opt/homebrew/opt/openjdk@17
"$ANDROID_HOME/platform-tools/adb" devices      # your phone should be listed as "device"

cd clients/mobile
./gradlew :androidApp:installDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv
```

The first build downloads a lot and takes several minutes. Later ones are much faster.

The web address is the SWARM service, which lets the app connect away from home. Leave that part out and
the app works only on your home network.

### 4. Connect it to your SWARM Server

1. Open **SWARM** on the phone, on the same Wi-Fi as your computer.
2. Tap your server under **On this network**. If it isn't there, or you are away from home, tap **Get a
   code**.
3. The phone shows an 8-digit code. On the computer, open SWARM Server, go to **My Devices → Approve a
   device**, enter the code and approve the phone. The code lasts about five minutes.
4. Your library opens on the phone. You only do this once.

No server yet? Tap **Try the demo server**, when it is offered.

### Update the app

Get the latest code and run the install command again. Your servers and settings are kept.

### Install without a cable

On Android 11 or later, turn on **Developer options → Wireless debugging**, then tap **Pair device with
pairing code**. Use the addresses the phone shows. The one for pairing and the one for connecting have
different numbers at the end.

```bash
"$ANDROID_HOME/platform-tools/adb" pair <pairing address>
"$ANDROID_HOME/platform-tools/adb" connect <connection address>
```

Then run the install command from step 3.

### Give the app to someone else

Build a file instead of installing:

```bash
./gradlew :androidApp:assembleDebug -PswarmIosTargets=false -PswarmRendezvousUrl=https://stun.swarm-media.tv
```

Send them `androidApp/build/outputs/apk/debug/androidApp-debug.apk`. They open it on their phone and allow
the install when Android asks. This is a test build. For Google Play, see the
[app's README](../../clients/mobile/README.md#publish-on-google-play).

### If something goes wrong

| Problem | What to do |
|---|---|
| The phone isn't listed | Use a cable that carries data, not only power. Unlock the phone and accept the prompt |
| It says `unauthorized` | Unlock the phone and tap **Allow**. If nothing shows, unplug it and plug it in again |
| `SDK location not found` | Run the two `export` lines again. They last only as long as the terminal window |
| `INSTALL_FAILED_UPDATE_INCOMPATIBLE` | The app on the phone was built on another computer. Uninstall it from the phone, then install again. You will have to add your servers again |
| `INSTALL_FAILED_VERSION_DOWNGRADE` | The phone has a newer build. Get the latest code and try again |
| The app doesn't find your server | Check that SWARM Server is running and both are on the same Wi-Fi, not a guest network. Or tap **Enter IP address** |
| There is no **Get a code** button | The app was built without the SWARM service address. Use the full command in step 3 |
| It works at home but not away | Some mobile networks block direct connections, and the app says so. Try another Wi-Fi network, or check that **My Devices → Remote access → Set up my router automatically** is on in SWARM Server |

## iPhone and iPad

**There is no iPhone app to install yet.** Its screens are shared with the Android app and its connection
code is ready, but the app itself is still to be built. That work
([#740](https://github.com/SWARM-Media-Steaming/swarm/issues/740)) includes an install script and replaces
this section with the full steps.

You can get ready now. You need a Mac, because Apple allows iPhone apps to be built only there.

1. Install **Xcode** from the Mac App Store. Open it, accept the licence and let it download the iOS
   platform. If Terminal commands still complain about Xcode, run:
   ```bash
   sudo xcode-select -s /Applications/Xcode.app
   sudo xcodebuild -license
   ```
2. In Xcode's settings, sign in with your Apple account under **Accounts**. With a free account, an app you
   install yourself stops opening after 7 days and has to be installed again. With a paid Apple Developer
   account it lasts up to a year.
3. Plug in the iPhone and tap **Trust**. Then turn on **Settings → Privacy & Security → Developer Mode**,
   which restarts the phone.
