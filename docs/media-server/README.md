# SWARM Server guide

SWARM Server is the desktop app that shares your media. Install it on the computer that holds your movies,
shows and music, and leave it running.

## Install

Download it from [Releases](https://github.com/SWARM-Media-Steaming/swarm/releases).

| Computer | What to install |
|---|---|
| Mac | The disk image for Apple Silicon or Intel |
| Windows 11 | The setup program or MSI. Allow SWARM on your private network if Windows asks, so your TVs can connect |
| Ubuntu 24.04 | The Debian package. Other Linux systems can use the AppImage or RPM |

It also needs **FFmpeg** (version 6 or later, with `libx264`) and **ffprobe**, which convert videos your
devices can't play. If they are missing, SWARM shows a banner with a download button or an install command.
On Ubuntu, run `sudo apt install ffmpeg`. If you add them to your `PATH` yourself, quit SWARM and open it
again.

The first time you open it, SWARM asks you to sign in with a [SWARM account](../guide/managed-platform.md) in
your browser. It does not share your media until you do.

Closing the window hides SWARM and it keeps running. To stop it, choose **Quit SWARM** in the tray menu. On
Windows and Linux, **Settings → General → Startup** can start it when you sign in. SWARM asks the computer
to stay awake, but some laptops still sleep when you close the lid.

### Build it yourself on a Mac

For a server you use every day, install a finished build instead of running the development one:

```bash
scripts/install_media_server.sh
```

Add `--status` to check on it or `--uninstall` to remove it. It also installs a `swarm-server` command with `start`, `stop`, `restart`, `status` and `logs`. It does not
start by itself after a restart. Your library, approved devices and settings are kept. This build connects
devices on your home network only.

## Add your media

Add folders under **Settings → Library → Media folders**.

- **Network drive on Mac or Windows:** choose **Connect SMB share** and enter its name, the shared folder and,
  if needed, a username. Your computer asks for the password. On Windows you can also pick a mapped drive.
- **Network drive on Linux:** mount it with your system first, then add it as a normal folder.

## Connect devices

Pick the server in the app, then enter the 8-digit code it shows under **My Devices → Approve a device**.

**Not at that computer?** Sign in at [stun.swarm-media.tv](https://stun.swarm-media.tv), open your account page and
enter the code under **Add a device**. Check the name, choose the server if you have several, and press **Approve**.
Approve only a device you have in front of you. You get an email for each device added.

- The server must be linked to your account: **My Devices → Link this server**.
- A code the server itself gave out works only while that server is on and online.
- A Roku plays only on your home network.
- To stop this, turn off **My Devices → Approve devices from the website**. Devices already added keep working.

Away from home, devices connect straight to your computer. SWARM can open the port on your router for this:
**My Devices → Remote access → Set up my router automatically**.

## Updates

SWARM looks for updates when it starts and every six hours. Under
**Settings → General → Software updates** you choose whether it asks first or installs by itself. **Check
now** also lists recent versions, including betas.

SWARM installs updates even during playback and restarts to run the new version. A stream may pause
briefly while the player reconnects. DEB and RPM packages may need your system's package manager.

## Playing and converting video

SWARM sends the original file whenever the device can play it. If only the container or sound is a problem,
it changes just that at home. It converts the picture only when it has to.

When a video has to be converted, the options under **Metrics → Transcoding** let you choose:

- **Video encoder.** Auto uses the graphics chip when it can, and the processor otherwise.
- **Highest converted quality.** A lower limit saves processor power.
- **Video chunk length.** Shorter recovers faster, longer plays more smoothly.

### Subtitles

**Settings → Subtitles & credits** can make English subtitles on your own computer. The first use downloads a
466 MB speech model. It works through your library in the background, pauses while someone is watching and
carries on after a restart. Your media never leaves the computer.

## Advanced settings

Most settings are in the app and saved in `settings.json` in its data folder. These environment variables set
or override technical ones:

| Variable | What it does | Default |
|---|---|---|
| `SWARM_MAX_UPLOAD_MBPS` | Your internet upload speed | `10` |
| `SWARM_UPLOAD_RESERVE_PERCENT` | Share of that speed kept free for other things (90 at most) | `90` |
| `SWARM_MAX_STREAMS` | Most converted streams at once | `2` |
| `SWARM_TRANSCODING_DISABLED` | `1` turns converting off | off |
| `SWARM_VIDEO_ENCODER` | `auto`, `hardware` or `software` | `auto` |
| `SWARM_MAX_TRANSCODE_HEIGHT` | Highest converted quality, such as `1080`. `0` means no limit | `0` |
| `SWARM_HLS_SEGMENT_SECONDS` | Video chunk length, 2 or more | `4` |
| `SWARM_FFMPEG_PATH`, `SWARM_FFPROBE_PATH` | Where FFmpeg and ffprobe are, if SWARM can't find them | found automatically |
| `SWARM_RENDEZVOUS_URL` | Address of the SWARM service | built into releases |
| `SWARM_PEER_BIND` | Address and port devices connect to | |
| `SWARM_TRANSFER_BIND` | Address and port for [moving from another computer](../reference/server-move.md) | |

**Converted video won't start?** The defaults leave only 1 Mbps for streaming (10 Mbps with 90% kept free),
and even the lowest quality needs about 1.1 Mbps. Set `SWARM_MAX_UPLOAD_MBPS` to your real upload speed, or
lower `SWARM_UPLOAD_RESERVE_PERCENT`. All streams share this limit.

**Converted video has no sound?** ffprobe is probably missing.
