# macOS Developer ID signing for SWARM Server

The macOS release build signs the `.app` with a real **Developer ID
Application** certificate under **ChompWorks Automation** (team
`644596BUT9`) and notarizes + staples the `.app` and `.dmg`, so Gatekeeper
lets users open downloads directly and macOS remembers file-access (TCC)
grants across updates.

`tauri-action` does the signing automatically when these six repository
secrets are present (same names Chomp uses):

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | base64 of the exported Developer ID `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | password used when exporting that `.p12` |
| `APPLE_SIGNING_IDENTITY` | `Developer ID Application: ChompWorks Automation LLC (644596BUT9)` |
| `APPLE_ID` | Apple ID email used for notarization |
| `APPLE_PASSWORD` | **app-specific** password for notarization (not the login password) |
| `APPLE_TEAM_ID` | `644596BUT9` |

Bundle ID `app.swarm.server` (`apps/server/tauri.conf.json`) is what the
signature pins. If the build is missing secrets it still succeeds unsigned
— the workflow logs a warning instead of failing.

## One-time setup (separate Swarm cert)

You asked for a Swarm-specific certificate rather than reusing the Chomp
one. Both carry the same subject (Apple names every Developer ID cert after
the team), but the keys differ, so rotating one never breaks the other.

1. Generate a private key + CSR (automated):

   ```sh
   scripts/ci/setup-apple-developer-signing.sh generate-csr
   # -> build/apple-signing/swarm-developer-id.key (keep private)
   # -> build/apple-signing/swarm-developer-id.csr (upload next)
   ```

2. Create the certificate (browser — Apple requires it):
   - Open [Certificates](https://developer.apple.com/account/resources/certificates/add),
     choose **Developer ID Application**, upload the `.csr`, download the `.cer`.

3. Create an app-specific password for notarization (browser):
   - Open [account.apple.com](https://account.apple.com/account/manage)
     -> Sign-In and Security -> App-Specific Passwords
     -> generate one named e.g. `SWARM notarization`.
   - Copy it now — Apple shows it once.

4. Push all six secrets (automated):

   ```sh
   scripts/ci/setup-apple-developer-signing.sh import \
     --cer ~/Downloads/developerID_application.cer \
     --key build/apple-signing/swarm-developer-id.key \
     --apple-id YOU@EXAMPLE.COM
   # prompts for the app-specific password, then calls `gh secret set` six times
   ```

5. Check state any time:

   ```sh
   scripts/ci/setup-apple-developer-signing.sh status
   ```

If you later decide to reuse the existing Chomp cert instead, skip steps
1–2 and run `export-existing --apple-id YOU@EXAMPLE.COM` — same six secrets,
same workflow, no portal step.

## What CI does per release

- `release-media-server.yml` passes the six `APPLE_*` secrets to
  `tauri-action`, which imports the `.p12` into a throwaway keychain, signs
  with `APPLE_SIGNING_IDENTITY`, then notarizes with `APPLE_ID` /
  `APPLE_PASSWORD` / `APPLE_TEAM_ID` and staples the ticket.
- A pre-build `Check macOS Developer ID signing config` step warns when a
  secret is missing (unsigned fallback) and fails fast if the old
  self-signed `SWARM Server CI Signing` value is still stored.
- `generate-signing-material.sh` deliberately no longer touches any
  `APPLE_*` secret, so rotating updater/Android keys can never clobber the
  Developer ID cert.

## Verify a published release

```sh
# After the next main/ai-main push that touches apps/server:
gh release view --repo SWARM-Media-Steaming/swarm server-v<version> --json assets --jq '.assets[].name'
# Expect signed aarch64 + x86_64 .dmg files; download one and check:
codesign -dv --verbose=2 "/Volumes/SWARM Server/SWARM Server.app" 2>&1 | head
spctl -a -vv "/Volumes/SWARM Server/SWARM Server.app"
```

First signed release: open the `.dmg` on a clean Mac, drag to
`/Applications`, launch — no "unidentified developer" block, and the
file-access prompt appears once and sticks across the next update.
