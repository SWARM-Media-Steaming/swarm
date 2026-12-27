# Release guide

## Releases happen by themselves

Every push to `main` runs the tests. If they pass, GitHub publishes a release with notes. A failed run is
tried once more. Pushes to `ai-main` go through the same tests and publish beta versions of the server. When several
come close together, one beta holds them all.

| Release | When | What is in it |
|---|---|---|
| `server-v<version>` | The server or something it uses changed | Windows setup program and MSI, Linux Debian package, AppImage and RPM, Mac disk images, and the client apps |
| `apps-v<version>` | The server did not change | The client apps only |

The client apps are three files: the signed Fire TV app (`_fire-tv.apk`), the signed Android phone and tablet
app (`_android.apk`) and the Roku package (`_roku.zip`). Both Android apps are signed with the same key.

Installed servers update from the newest server release. Never edit the version by hand. The
[versioning rules](../../.claude/rules/versioning.md) explain how it is worked out.

**One-time setup:** `scripts/ci/generate-signing-material.sh` creates the signing keys and saves them as
repository secrets. For Apple signing, see [Apple Developer signing](../apple-developer-signing.md).

## Submit an app to a store

Nothing is sent to a store by itself. Reviewers have no media server, so give them this note in every
submission, and check first that the [demo server](../../deploy/demo/README.md) is running:

> SWARM plays media from the user's own computer. For review, choose *Try the demo server* on the first screen. No account is needed.

The privacy policy is `https://swarm-media.tv/privacy/`.

### Amazon Appstore (Fire TV)

1. Download the `_fire-tv.apk` file from the newest release. One file covers every Fire TV.
2. In the Amazon Developer Console, upload it as a new version and select the Fire TV devices.
3. Submit it. Once Amazon approves it, TVs update by themselves.

### Roku

1. Check that the demo server [works for Roku](../../deploy/demo/README.md#roku-https), and test it on a real
   Roku on a different network.
2. In `clients/tv-roku`, run `npm ci && npm run build`.
3. From the main folder, run `scripts/deploy_roku.sh <roku-ip>`. Then open the Roku's developer page, choose
   **Packager** and save the signed `.pkg`.
4. Upload it to the SWARM channel in the Roku Developer Dashboard, complete the listing and submit it.

### Google Play

Follow the [Google Play steps](../../clients/mobile/README.md#publish-on-google-play).

### Apple App Store

The iPhone and iPad app has not been submitted. Draft texts are in
[`clients/mobile/store/app-store`](../../clients/mobile/store/app-store).

**Settle the licence first.** SWARM uses the GPL, which conflicts with the App Store's terms, so everyone who
holds copyright in the code has to agree before it is published there.
