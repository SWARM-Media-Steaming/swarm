# SWARM accounts and server management

Open **Swarm** in the desktop media server and choose **Link this server**.
Create or sign in to a SWARM account in your browser, verify your email and
confirm the link. Return to the registration tab after verification. If the link
expires, create a new one from the desktop app.

To sign in without a password, open your account page and choose **Create a
passkey**. Next time, choose **Sign in with a passkey** and use your face,
fingerprint or screen lock. Confirm your email first. Changing or resetting your
password keeps your passkeys; remove one from the same page if you lose a device.

You can also choose **Continue with Google**, or another provider if it is
offered. If your email already has an account and SWARM asks you to sign in
first, do that, then choose **Link** on your account page. Confirm your
email before linking: linking Google or GitHub to an account with an unconfirmed
email removes its password and other sign-ins, in case someone else set them up.

The account page lists registered servers, their last heartbeat, remote paired
devices and optional connection statistics. Register each server separately
under the same account. The device list shows whether each TV is online in
signaling when you open the server details. To replace a server's credential, choose **Renew server
credential** in the desktop app and confirm the new link. The old credential
remains usable until confirmation. Deregistration stops heartbeats and optional
metrics from that server. Revoke remote devices individually on the account page.
Manage local Fire TV and Roku pairings from **Swarm** on the media server.

Existing media servers can link in place. Their libraries, settings, certificates
and TV pairings stay on the local installation. A media server backup includes
its account credential inside the encrypted archive. Retire the old copy before
starting a restored copy. If the archive predates registration, link the restored
server through the account page again.

TV users pair through the eight-digit code shown on the TV. The owner enters it in
SWARM Server or under **Add a device** on the account page. After the hosted
account requirement is enabled, owners of newly created remote swarms register
before approving remote pairings. Existing remote swarms keep their pairing
workflow.

## Signing in to the media server

The media server needs a signed-in SWARM account to open and to keep running.
Choose **Sign in with browser**, approve the computer on
https://stun.swarm-media.tv, and the window continues on its own.

- **Sign out** (bottom of the sidebar) stops the server at once: anything
  playing on your TVs stops and nothing is served until you sign in again. The
  app asks first. Signing back in starts the server without restarting the app.
- While running, the server confirms the sign-in with SWARM every 15 minutes,
  even when its window is hidden to the tray. If the computer was signed out
  from the account page, or the account was disabled, the server stops and the
  window shows why.
- If SWARM cannot be reached, a running server keeps streaming and keeps its
  sign-in. Only starting the app needs the service; it shows **Try again**
  until the service answers.

## Moving the server to another computer

Both computers must be on the same home network and signed in to the same SWARM
account. The new one takes over with the library, history, settings, artwork and
paired TVs. Media files stay where they are.

1. On the new computer, choose **Receive from another server**, during setup or
   under **Settings → Backup**. It shows a code.
2. On the old computer, under **Settings → Backup → Send to another
   computer**, pick the new computer and type the code. Type its address if it is
   not listed. TVs keep playing while SWARM copies.
3. On the new computer, connect your network shares (SWARM never copies their
   passwords) and check the folder for each. Then choose **Switch to this
   computer**.

The old computer keeps its data with its server off, so you can go back to it:
quit SWARM on the new computer, then choose **Start this server again** on the
old one. If the connection is lost during the switch, both servers stay off
until you choose which computer to use. Two computers never run the same server;
one that finds the other running it stays off and says so.

## Privacy and retention

SWARM uses email for sign-in, verification and recovery. For a passkey it stores
only the public key, never your face, fingerprint or PIN. For Google, Microsoft or
GitHub it stores that account's ID and email address. The hosted service stores
account and server registrations, the latest heartbeat and remote pairings.
It processes network addresses in memory for signaling, abuse protection and
short-lived route hints. Media, catalogs and playback requests stay between the
paired device and the media server. SWARM does not sell user information.

**Share optional connection metrics** is off by default. Turning it on sends the
end time and duration of QUIC connections with a random event ID and the
registered server ID. The heartbeat can also include a count of open QUIC
connections. These counts include transport connections that never play media.
The payload contains no media names, viewing history, paths, device names,
addresses, diagnostic text or credentials. Turning the setting off rejects new
uploads and removes detailed optional metrics and the latest connection count
for your servers. The server's heartbeat continues.

A job runs every ten minutes and rolls older connection metrics into daily
totals without server or account identifiers. Detailed records expire in under
30 days during normal operation. Only the latest current connection count is
stored per server. It leaves the dashboard after three minutes without an
update. Operator metric access records expire after
90 days. They contain the timestamp and action.

Account deletion removes the email, sessions, preferences, account-owned swarms,
platform registrations and their detailed metrics. Automatically provisioned
swarm identities and their TV pairings are independent of the customer record.
Anonymous daily totals can remain. Encrypted backups may retain older records
until the managed backup window expires. Access to backups is restricted.

## Playback during service outages

The desktop keeps cached remote certificate grants for up to 24 hours after the
latest successful refresh. A successful refresh replaces the grants and applies
remote revocations. It normally runs every 30 seconds. Rejection of the desktop's
signaling credential clears its cached remote grants. Open connections continue
under their original TLS authorization. To interrupt an open stream immediately,
stop the server from the desktop.

A reachable LAN or already known direct route can keep working independently of
the hosted platform. Finding a new off-LAN route can still require signaling
and STUN. Metric uploads and heartbeats run in the background.
