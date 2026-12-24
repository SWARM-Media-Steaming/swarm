# SWARM public demo server

One SWARM Server runs in the cloud with a library of free, legally shareable
movies, shows and music. Any TV can join it with one button press, so app
reviewers and new users can try SWARM without their own computer. This folder is
the **content pipeline**. The droplet itself is defined in
[`deploy/terraform/digitalocean/demo.tf`](../terraform/digitalocean/demo.tf).

```
content.yaml ──> publish workflow ──> swarm-media/demo-media/ (public read)
                  download, check          │  manifest.json written last
                  SHA-256, ffmpeg          ▼
                                    demo droplet: hourly sync over HTTPS,
                                    no Spaces keys ──> library ──> SWARM Server
```

| Piece | Where |
| --- | --- |
| The title list | `content.yaml` |
| Publisher (download, check, convert, upload, manifest) | `publish_content.py`, run through `publish-content.sh` |
| Publish workflow | `.github/workflows/publish-demo-content.yml` |
| Droplet scripts (install, content sync, health answer) | `droplet/` |
| Droplet, firewall, DNS name, uptime check | `deploy/terraform/digitalocean/demo.tf` and `demo-cloud-init.yaml.tftpl` |
| Tests | `tests/` (`python -m unittest discover -s deploy/demo/tests`) |

The demo is deployment only. The desktop app has no download-demo-content
feature.

## Add a title

Titles are added by pull request, so a reviewer checks every licence.

1. **Find a source that is allowed.** Only public-domain or openly licensed
   content: Blender open films (CC-BY), public-domain TV from archive.org, and
   CC0 or CC-BY music (Free Music Archive, Musopen, Kevin MacLeod). Use no
   copyrighted artwork or metadata, so no official posters or album covers. The
   demo server has no TMDb key.
2. **Check the licence yourself.** Read the item's own page and its licence
   text. archive.org labels are not always right, so look for why the work is in
   the public domain (for example, a copyright that was not renewed) and write
   the reason in a comment above the entry. Check what the work is based on too:
   an old TV show can be public domain while the play, book or theme song behind
   it is not. Open films usually state their licence in the end credits. CC-BY
   needs the credit line printed exactly as the author asks. Reviewers of the app
   see these titles, so keep them suitable for a general audience.
3. **Record the checksum.** Download the file once, and compute its SHA-256
   (`shasum -a 256 file`). Put it in `content.yaml`. The publisher refuses any
   download that does not match, so a changed or swapped file cannot slip in.
4. **Add the entry to `content.yaml`.** Fill in every field, using the Plex
   folder layout for `path`:
   - Movies: `Movies/Title (Year)/Title (Year).mp4`
   - Shows: `TV Shows/Show (Year)/Season 01/Show - S01E01 - Name.mp4`
   - Music: `Music/Artist/Album/01 - Track.m4a`
   - Subtitles go next to the video: `Title (Year).en.srt`
   - Artwork: save a frame of the title, or a picture made for the demo, as a
     `.jpg` in `deploy/demo/artwork/` and name it under `artwork`. The publisher
     puts it where the server looks for it.

   Source links must be https and on an approved host (listed in
   `publish_content.py`). Adding a host is a code change that gets reviewed.
5. **Open the pull request.** CI runs the publisher's tests, which check the
   list's shape.

Video is converted to H.264/AAC MP4 at 1080p or lower, so the demo server never
has to transcode. Every published video fits what all SWARM TVs play as it is:
at most 1920x1080, H.264 level 4.2 or lower, and a bitrate the Fire TV accepts.
A video that already fits is copied without re-encoding. Anything else is
re-encoded at level 4.1 and at most 8 Mbit/s. The publisher checks each result
and refuses one that does not fit. Music becomes AAC in an .m4a file, because
TVs do not play .mp3 files without conversion. Subtitles are copied unchanged.

## Publish

1. Merge the pull request to `main`.
2. In GitHub, open **Actions → Publish demo content → Run workflow** on `main`.
   - **prune**: also remove files that are no longer in `content.yaml`.
   - **dry_run**: show what would change without uploading.
   - **force**: upload everything again.
3. The run downloads and checks each source, converts the video on the runner,
   uploads to `swarm-media/demo-media/` with a public-read ACL, then writes
   `demo-media/manifest.json` last. Files already published unchanged are
   skipped, so running it again with no changes uploads nothing.
4. The run ends with an anonymous check. Everything under `demo-media/` must be
   readable without credentials, and the Terraform state and the bucket listing
   must not be. The run fails if either is wrong.

A checksum mismatch fails the run with the expected and actual checksums. Only
keys under `demo-media/` are ever written, made public or deleted. The publisher
refuses any other prefix.

It uses the existing `TF_STATE_BUCKET`, `TF_STATE_REGION`,
`TF_STATE_ACCESS_KEY_ID` and `TF_STATE_SECRET_ACCESS_KEY` settings. No new
secrets are needed. Locally, set the same four environment variables, install
`ffmpeg`, run `pip install -r deploy/demo/requirements.txt` and call
`deploy/demo/publish-content.sh --dry-run`.

## Confirm the droplet picked it up

The droplet checks the manifest at boot and then every hour, so a new title
appears within the hour plus the server's next library scan. To see it sooner,
sign in over SSH (see below) and run `sudo systemctl start swarm-demo-content-sync`.
Then look at the demo server's library in the app or on a TV in the demo swarm.
`journalctl -u swarm-demo-content-sync` lists what was downloaded and removed.

The sync verifies every file against the manifest before it enters the library,
and deletes local files the manifest no longer lists. If the manifest cannot be
fetched or looks wrong, nothing is changed or deleted.

## Roku HTTPS

Fire TV reaches the demo over QUIC. Roku cannot, so it uses HTTPS at a DNS name.
It is off until that name is set.

One-time setup, in this order. A rebuild takes the Fire TV demo offline until
the server is signed in again, so **do not do this during an Amazon review**.

1. Release the server change to the stable channel first (the droplet installs
   only stable releases).
2. In SWARM's DigitalOcean account, open **Networking > Domains** and add the
   demo name (such as `demo.swarm-media.tv`) as its own domain. Check that it is
   listed there. If DigitalOcean says the domain already exists, stop: another
   account holds it, and step 3 would hand that account the name.
3. Only then, in the parent domain's DNS (Namecheap), add three **NS records**
   for the host `demo`: `ns1.digitalocean.com`, `ns2.digitalocean.com`,
   `ns3.digitalocean.com`. The DigitalOcean API token also needs domain scopes.
4. Set the repository variable `SWARM_DEMO_HOSTNAME` (such as
   `demo.swarm-media.tv`) and raise `SWARM_DEMO_REBUILD_GENERATION` in the same
   change, then rerun the deploy. Terraform creates the `A` record and the TCP
   443 rule, and the new droplet installs Caddy. The deploy stops without changing
   anything if the domain from step 2 is missing.
5. Sign the server in (below). If the demo swarm's ID changed, update
   `SWARM_DEMO_SWARM_ID` and rerun the deploy.
6. Confirm the Fire TV demo still works, then test Roku on a real device on a
   different network.

**Never delete the demo domain from DigitalOcean while the NS records exist.**
Those nameservers serve every DigitalOcean customer, so another account could
then claim the name and get a trusted certificate for it. Clearing
`SWARM_DEMO_HOSTNAME` is safe: it removes the `A` record and closes TCP 443 but
leaves the domain in place. To give the name up or change it, clear or change the
variable and deploy, remove the old NS records at Namecheap, wait for them to
expire (their TTL, up to 48 hours), and only then delete the old domain. Set up a
new name from step 2.

Caddy renews the certificate itself. Check it with
`journalctl -u swarm-demo-https`. From outside, this must answer `401` (HTTPS
works and a token is required), and pairing must not be reachable:

```sh
curl -s -o /dev/null -w '%{http_code}\n' https://demo.swarm-media.tv/catalog/thumbprint
```

## Sign the demo server in (once)

Hosting needs a person for one step: signing the server in to a dedicated demo
account (never a personal one). The server shows a code and a link, which you
open on your own computer.

1. Set the repository variables `SWARM_DEMO_SSH_PUBLIC_KEY` (your public key) and
   `SWARM_DEMO_SSH_CIDRS` (your address, such as `203.0.113.7/32`). Both are
   required to open SSH. Leave the address list empty to keep SSH closed.
   **Set the key before the first deploy** because the droplet creates the
   `swarmadmin` account on first boot. On an existing droplet, set the key and raise
   `SWARM_DEMO_REBUILD_GENERATION` to rebuild it (see below). Rerun the deploy
   workflow so Terraform opens port 22 to your address. Changing only
   `SWARM_DEMO_SSH_CIDRS` later updates the firewall without a rebuild.
2. Connect with a tunnel:
   `ssh -L 5900:localhost:5900 swarmadmin@<droplet address>`. The address is in the
   deploy run's summary.
3. On the droplet, start the screen share: `sudo systemctl start swarm-demo-vnc`.
   Open a VNC viewer on `localhost:5900`. It is the server's window on a virtual
   screen.
4. Choose **Sign in with browser**. The window shows a code. The droplet has no
   browser, so read the sign-in link with
   `sudo cat /var/lib/swarm-demo/last-link`. Open it on your own computer in a
   private window, sign in to the demo account, check that the code matches and
   approve it. The link expires after 10 minutes.
5. Stop the screen share (`sudo systemctl stop swarm-demo-vnc`), then clear
   `SWARM_DEMO_SSH_CIDRS` and rerun the deploy to close SSH again.

The sign-in is stored in the server's data on the droplet. If the
machine has no desktop keychain, the server keeps it in a private file.

Keep using the existing repository variables for the SSH addresses, public
key and alert email. The deploy workflow passes them as masked inputs to the
infrastructure job. Public logs show the resources changing and the location
of any errors. The addresses and email remain in private Terraform state.
Use a public key without a personal comment and never supply a private key.

## Rebuild the droplet

Everything except the sign-in is automatic. `terraform apply` (the deploy
workflow on `main`) creates the droplet, and its first boot installs SWARM
Server, the services and the content.

Routine deploys do **not** rebuild it, so a change to the setup scripts only
reaches a new droplet. To rebuild, raise the repository variable
`SWARM_DEMO_REBUILD_GENERATION` (for example `2`) and rerun **Deploy Swarm to
DigitalOcean**. The old droplet is destroyed and a new one comes up. Then:

1. Sign it in again (above). A rebuilt server has a new identity.
2. If the demo swarm changed, update the `SWARM_DEMO_SWARM_ID` variable and
   rerun the deploy.

## What runs on the droplet

- **SWARM Server** from the latest stable GitHub release, as the `swarm-demo-server`
  service under `xvfb-run`. It restarts on failure and starts at boot. It runs
  with `SWARM_DEMO_MODE=1` (browse and play only, background jobs off; ignored by
  a build without demo mode) and listens for QUIC on UDP 443.
- **HTTPS for Roku** (only with `SWARM_DEMO_HOSTNAME`). `swarm-demo-https` runs
  Caddy on TCP 443 and forwards to the server's demo-only listener on
  `127.0.0.1:8548`. See [Roku HTTPS](#roku-https).
- **Stable updates.** The server's own update setting is `auto`, and it follows
  the stable channel because the droplet installs the latest stable release (the
  channel comes from the installed version). A daily timer
  (`swarm-demo-update`) also installs a newer stable release, after checking its
  signature with the app's updater key. The updater records successful installs
  in `/var/lib/swarm-demo-update`, accessible only to root, and keeps its own
  lock there so the server's account cannot block updates. It ignores any
  version file in the server account's home. Rebuild any droplet created with
  the earlier updater to pick up this protection.
- **Content sync.** `swarm-demo-content-sync.timer` runs at boot and hourly. The
  droplet holds no Spaces keys and uses only the public address.
- **Health answer.** `swarm-demo-health` answers `GET /healthz` on port 80 with
  200 only when the server is serving and connected to the SWARM service. It
  returns 503 when the server is stopped, refused by its sign-in or not connected.
- **No TMDb key**, so no copyrighted posters or metadata are fetched.
- **Security updates** install themselves, with a reboot at 05:30 UTC when a
  kernel update needs one.

## Uptime alert

Terraform creates a DigitalOcean uptime check on the droplet's `/healthz`
answer. To be emailed when it is down for two minutes, set the repository variable
`SWARM_DEMO_ALERT_EMAIL` and rerun the deploy. Without it the check still exists
(Monitoring → Uptime) but nothing is sent. Until the server is signed in the check
is red, which is expected.

## Cost

About $12 a month for the 2 GB droplet (`s-1vcpu-2gb`; $18 for `s-2vcpu-2gb`,
set `demo_droplet_size`). Storage adds about $0 because the existing Spaces
subscription includes 250 GB and 1 TB of transfer. The droplet includes about
2 TB of outbound transfer. Watch its transfer graph for the first few weeks,
because public demo files can be linked directly, so bandwidth is the one cost
that could grow.

## Go-live checklist

Merging to `main` creates the droplet, and it costs money from then on.

1. Create the dedicated demo account and sign the demo server in (above).
2. Find the demo swarm's ID, set the `SWARM_DEMO_SWARM_ID` repository variable,
   and rerun the deploy. The TV button stays hidden until then.
3. Run **Publish demo content** and confirm the droplet's library shows the
   titles after the next sync.
4. Confirm the uptime check is green.
5. Release the TV app with the **Try the demo server** button and submit it to
   the Amazon Appstore with its testing note.
