# Managed platform architecture

| Area | Existing implementation | Integration |
| --- | --- | --- |
| Account identity | Rendezvous browser sign-in, Argon2id, hashed sessions, verification and reset email | Reuse existing accounts and move their tables to PostgreSQL. Add account deletion and privacy preferences. |
| Remote server | Desktop-managed swarm and owner claim | Keep the swarm and signaling credential. A verified customer claims a short-lived browser link for a separate platform credential. |
| Fire TV | Pinned QUIC certificate, local pairing and remote activation, multi-swarm membership | Preserve pairing and memberships. Approve in SWARM Server or from the account page. Cache the remote roster with an expiration and allow scoped revocation. |
| Roku | HTTP at home, HTTPS straight to the server's router port away from home. Codes and device list from the SWARM service, or from the server itself when the service is out of reach | Preserve pairing and local roster management, discovery and playback. Approve in SWARM Server or from the account page. The service checks and lists the address; it never carries video. |
| Hosting | DigitalOcean NYC1 DOKS, existing load balancer, retained SQLite volume and Helm | Reuse SWARM compute. Prepare a separate PostgreSQL cluster in a dedicated project. |
| Signaling | WSS forwarding, UDP discovery and peer-to-peer fallback | Preserve the wire contracts. Keep the latest route hints in bounded memory. |

```mermaid
flowchart LR
  Owner[Account browser] -->|Session and enrollment| Account[Account and server APIs]
  Operator[Operator browser] -->|Password and TOTP| Admin[Aggregate dashboard]
  Desktop[Media server] -->|Platform credential| Account
  Desktop -->|Optional event batches| Ingest[Telemetry]
  Account --> PG[(Dedicated SWARM PostgreSQL)]
  Admin --> PG
  Ingest -->|Separate pool| PG
  Account -->|Questions about a home code| Rendezvous
  TV[TV app] --> Rendezvous[WSS and UDP reflector]
  Desktop --> Rendezvous
  Rendezvous -->|Membership checks| PG
  TV <-->|Direct media and local authorization| Desktop
```

The HTTP responsibilities share the SWARM process and deployment. Request
handling and telemetry use separate PostgreSQL connection pools with eight and
two connections respectively. Monitor datastore readiness separately from
reflector liveness. An unavailable datastore affects new remote handshakes.
Established direct streams use local authorization.

## Platform HTTP contract

Routes under `/api/platform/v1` require HTTPS outside local development.

| Route | Authentication and purpose |
| --- | --- |
| `POST /enrollments` | Managed swarm ID, owner claim and candidate credential hash. Returns a 15-minute browser token. |
| `POST /enrollments/claim` | Verified session, CSRF header and single-use browser token. Creates or rotates a server registration. |
| `POST /heartbeat` | Platform bearer and numeric app version. Returns server ID, current consent and `website_approval`. An optional `x-swarm-quic-connections` header reports the number of open QUIC connections when analytics are enabled. |
| `POST /telemetry` | Platform bearer and active consent. Up to 32 events with random ID, UTC epoch end time, duration and transport. |
| `PUT /website-approval` | Platform bearer of the server itself. Turns approving from the website on or off for that server. No account route changes it. |
| `POST /activations/lookup` | Customer session, CSRF and confirmed email. Body: `code`. Returns the device's name and platform, a `confirmation` for this session that lasts two minutes, and `server_id` when a home server gave the code. Approves nothing. |
| `POST /activations/approve` | The same, and a sign-in less than ten minutes old in this session. Body: `confirmation` and `server_id`. Adds the device to that owned server. |
| `GET /servers` | Customer's servers, latest heartbeats and `website_approval`. |
| `PUT` or `DELETE /servers/{id}` | Customer session and CSRF. Rename or deregister an owned server. |
| `GET /servers/{id}/devices` | Customer's remote memberships and current signaling presence for that server, and the home devices approved on the website (`local-` ids). |
| `DELETE /servers/{id}/devices/{id}` | Customer session and CSRF. Remove one remote membership. For a `local-` id the service asks the server, which has to be online. |
| `GET /servers/{id}/statistics` | Customer's optional connection count and duration over the last seven days. |
| `GET` or `PUT /preferences` | Customer session. Mutations require a CSRF header. |
| `POST /admin/login`, `POST /admin/logout`, `GET /admin/metrics` | Independent operator session with MFA. Aggregate reads are audited. |

### Adding a device from the account page

A code comes from one of two places, and the page treats both alike.

- **From the service.** `POST /activations/approve` runs the same code as SWARM
  Server's own `/api/v1/activations/{id}/approve`. Ownership is checked in the
  transaction that adds the device. Another account's server answers like one
  that doesn't exist.
- **From a server at home.** Only that server knows the code. The service asks
  the account's own servers that are online, allow it and have said they support
  it, for four seconds at most. An older server never gets the question. The
  server answers over its signaling connection
  ([messages](../PROTOCOL.md#questions-from-the-account-website)) and approves
  the device the way its own My Devices page does. It sends the service the
  device's name and a hashed id, never a pairing secret or token.

The switch **Approve devices from the website** in SWARM Server is kept by the
service and by the server, and off on either side wins. Turning it off removes
nobody. `website_approvals` records who approved which device and when, and the
account gets an email. Codes are never logged.

Errors a page can act on: `reauthenticate`, `website_approval_off`, `no_server`,
`client_limit`, `unavailable`, `ambiguous_code`, `rate_limited`.

To prove who they are again, a person signs in once more with a password or
passkey (header `x-swarm-reauthenticate`) or a linked provider (`mode=reauth`).
It must be the same account, and it replaces the session. Using a session or
extending it never counts as proof.

Existing `/api/v1` contracts remain available. Account deletion uses
`DELETE /api/v1/auth/account` with the current password. Account verification
can be resent through `POST /api/v1/auth/resend-verification`. Both routes
require a session and CSRF header.

`POST /api/v1/desktop-auth/move-proof` takes a desktop sign-in (bearer), the id
of a connection between two computers and the caller's side of it. It answers
whether both sides signed in to the same account: `waiting`, `matched` or
`mismatched`. Only a hash of the id is stored, for ten minutes. See
[moving a server](server-move.md).

## Passkeys

People can sign in to the account site with a passkey instead of a password or
provider. Desktop sign-in uses the system browser, so it gets them too.

| Route | Authentication and purpose |
| --- | --- |
| `POST /api/v1/me/passkeys/start`, `/finish` | Session and CSRF. Create a passkey. Needs a confirmed email. |
| `GET /api/v1/me/passkeys` | Session. List the account's passkeys. |
| `DELETE /api/v1/me/passkeys/{id}` | Session and CSRF. Remove one of the account's passkeys. |
| `POST /api/v1/auth/passkey/start`, `/finish` | No authentication. Sign in with a passkey, without an email. |

- **Domain.** `SWARM_PASSKEY_RP_ID` (Helm `passkeyRpId`) is `swarm-media.tv` in
  production. It **cannot change** without everyone re-creating their passkeys.
  Only the exact `SWARM_PUBLIC_URL` origin is accepted. An unusable value turns
  passkeys off and hides them; the service still starts.
- **Challenges.** Kept in PostgreSQL for five minutes and deleted as they are
  read. A creation challenge belongs to the signed-in user, a sign-in challenge
  to the browser holding a short-lived HttpOnly cookie.
- **Resets keep passkeys.** That is why creating one needs a confirmed email.
- **Last sign-in method.** An account always keeps a password, a provider or a
  passkey. Code that removes one must call `lock_sign_in_methods` first and
  check `sign_in_methods` before committing.
- **Counters.** A signature counter that does not advance is logged, never
  refused: synced passkeys commonly report 0.

Browser tests live in `apps/stun-server/tests/browser`.

## Sign-in providers

Google, Microsoft and GitHub sign-in is set up by an administrator on the account
site. [Setup steps](../../deploy/stun-server/README.md#google-sign-in).

| Route | Authentication and purpose |
| --- | --- |
| `GET /api/v1/oauth/{provider}/start` | No authentication, limited to 60 a minute per address. Sends the browser to the provider. `mode=link` and `mode=reauth` need a session. |
| `GET /api/v1/oauth/{provider}/callback` | The state from `start`, once, within ten minutes, from the same browser. |
| `DELETE /api/v1/me/providers/{provider}` | Session and CSRF. Unlink a provider. |
| `GET /api/v1/admin/sso`, `PUT /api/v1/admin/sso/{provider}` | Administrator. Read and change the settings. The secret is never returned. |

- **Known identity.** A linked identity signs in by the provider's account id,
  whatever its email is now.
- **Matching by email.** A new identity joins the account with its email only
  when the provider speaks for that address today: any address GitHub has
  verified, and for Google `@gmail.com` or a verified Workspace address (`hd` is
  set). Microsoft never does. Everyone else signs in their usual way and links the
  provider from the account page. An email with no account creates one.
- **Unconfirmed accounts.** Someone else may have registered the address. When a
  provider being linked, by email or from the account page, confirms the email of
  an account that never confirmed it, the password, browser and desktop sessions,
  other providers and email tokens are removed first, in the same transaction.
  Devices and swarms stay. Code that opens a session or adds a sign-in method must
  take `lock_sign_in_methods` first, then prove the request is still good: check
  its session again with `still_signed_in`, or that the credential it used is
  unchanged. Otherwise a request already in flight slips in behind the removal.
- **Linking** finishes only while the session that started it is signed in.
- **Fixed addresses.** Provider addresses are constants. Only
  `build_router_with_providers`, used by tests, can replace them, and only with a
  port on `127.0.0.1`. Do not add a setting for it.

## Public demo swarm

A deployment can open one media-server-owned swarm to any TV, with no pairing
code and no account, so reviewers and new users can try SWARM without their own
server. It is rendezvous-only: the join happens once, before streaming starts,
and media then flows between the TV and the demo server like any other swarm.
No central call sits on the media request path.

| Route | Purpose |
| --- | --- |
| `GET /api/v1/demo` | No authentication. `{ "available": bool }`, always `200`. `false` when the demo is off, its swarm does not exist or the member cap is reached. |
| `POST /api/v1/demo/join` | No authentication. Registers the device (or refreshes it by `machine_id`), adds it to the demo swarm and returns a `RegisterDeviceResponse`. Errors: `404 not_found`, `429 rate_limited`, `503 demo_full`, `400`. |

| Setting | Meaning |
| --- | --- |
| `SWARM_DEMO_SWARM_ID` | Id of the demo media server's swarm. Unset or empty turns the demo off. Helm `demo.swarmId`, from the optional GitHub Actions repository variable `SWARM_DEMO_SWARM_ID`. Deploying without it works and leaves the demo off. |
| `SWARM_DEMO_MAX_MEMBERS` | Most demo memberships at once. Default 500. Helm `demo.maxMembers`, from the optional repository variable of the same name. |

- **Limits.** Joins are limited to 30 per hour for each client address
  (`AllocationLimiter`, like activations) and by the member cap. A join for an
  existing `machine_id` is a refresh and is allowed at the cap.
- **Isolation.** The service marks the device and membership with `is_demo`.
  An anonymous refresh locks the device and refuses any record with a private
  membership, membership in another swarm or server ownership. The demo grants
  no account access. HTTP and WebSocket authentication require the configured
  demo membership. A demo TV sees only itself and the managed server in the
  roster and can signal only that server. Other swarms reject the token even
  if an old membership row still exists.
- **Lease.** The demo swarm's managed lease is never reclaimed, even when the
  demo server has been offline past its lease. The swarm id is public, so
  reclaiming it would let any caller register a server under the demo identity.
  A different server cannot claim it without the original claim token.
- **Private pairing.** A demo token receives `401` from `POST /api/v1/activations`.
  The TV retries without it and receives a separate device identity on approval.
  `POST /api/v1/swarms/join` returns `403` and leaves the code available for
  registration.
- **Expiry.** The maintenance sweep (every ten minutes) removes a demo
  membership seven days after its device was last seen, then deletes a demo
  device left with no swarm. Other memberships are never touched.
- **Roku.** Roku has no client certificate, so it registers the SHA-256 of a
  random secret as `cert_fingerprint` through the same join route. The demo
  server accepts the secret as a bearer token only on its HTTPS listener, and
  only while that hash is on its synced roster (see below). The cap, rate limit,
  isolation and expiry apply unchanged.
- **Counts.** The admin overview, operator dashboard and daily population
  report `demo_devices` separately. The device list flags each demo TV and
  `registered_remote_clients` excludes it. PostgreSQL serves live requests.
  The optional SQLite migration in `apps/stun-server/migrations/sqlite` adds
  the markers to offline snapshots. Import still reads older snapshots
  unchanged and defaults existing devices and memberships to private.

### Demo server hosting

The demo swarm's media server is one SWARM Server on its own DigitalOcean
droplet, defined in `deploy/terraform/digitalocean/demo.tf` and applied by the
existing deploy workflow. It is **not** in the DOKS cluster:

- **UDP hole punching needs one stable public address.** TVs connect peer to
  peer over QUIC. On a droplet the server sends and receives on its own public
  IP. In Kubernetes, traffic arrives through a load balancer address and leaves
  through the node's address with its source rewritten, which breaks hole
  punching. The workarounds (`hostNetwork`, a pinned node with its own address)
  amount to a droplet inside the cluster.
- **SWARM Server is a desktop app.** It runs under `xvfb-run` with SQLite state
  and a media library on local disk, which suits one VM with `systemd`.
- **It is not cheaper in Kubernetes.** A UDP load balancer alone costs about as
  much as the droplet, plus volume storage.
- **Streaming stays off the shared cluster.** Spiky video traffic cannot slow
  the landing page, STUN or Chomp.

**HTTPS for Roku.** When `SWARM_DEMO_HOSTNAME` is set, Terraform adds an `A`
record to that name's DNS zone, opens TCP 443, and the droplet runs Caddy,
which gets and renews a public certificate (TLS-ALPN, so port 80 stays with the
health answer). Caddy forwards to a separate server listener on
`127.0.0.1:8548` that exists only in demo mode. That listener has the browse and
play routes and nothing else, treats every caller as remote, and accepts only
demo roster secrets, so internet traffic never looks local and `/pair/*` and
`/errors/*` do not exist there whatever the proxy forwards. The server publishes
the public address as `http_url` in its roster metadata. In demo mode LAN
activation stays on loopback so TCP 443 is free. A response still being sent is
cut off when its device leaves the roster, like a Fire TV's QUIC connection.

The DNS zone is created by hand and Terraform only looks it up. The name is
delegated to nameservers all DigitalOcean customers share, so a zone deleted by a
settings change could be claimed by someone else.

The droplet (2 GB, about $12 a month) has a firewall that opens UDP 443 (QUIC)
and TCP 80 (a health answer for the uptime check), plus TCP 443 when the demo
has a name. SSH is closed unless an
operator supplies a key and an address for the one-time sign-in. The server
runs as a `systemd` service that restarts on failure and starts at boot, with
`SWARM_DEMO_MODE=1`, the stable update channel and no TMDb key. The droplet
installs the latest stable release and checks its signature with the updater's
public key. Only root can access the updater's version record. The update
service cannot access the server account's home. Security updates install
themselves.

The deploy workflow passes the operator's SSH settings and alert email as
masked inputs to the infrastructure job. Terraform treats the address list
and email as sensitive and stores them in private state. Public deploy logs
report changes by resource without showing these values.

Its media comes from the existing `swarm-media` Spaces bucket, under the
`demo-media/` prefix. `deploy/demo/content.yaml` lists the titles (source link,
SHA-256, licence, credit, library path). A manually run workflow
(`publish-demo-content.yml`) downloads each file, refuses a checksum mismatch,
converts video to H.264/AAC MP4 at 1080p or lower on the Actions runner
(within the frame size, H.264 level and bitrate every TV plays directly),
uploads with a public-read ACL and writes `demo-media/manifest.json` last. It
only ever touches keys under `demo-media/`. The Terraform state and every other
object stay private, and the run ends with an anonymous check of both. The
droplet **holds no Spaces keys**: a timer reads the manifest over HTTPS at boot
and hourly, downloads and verifies what is missing or changed and deletes what
the manifest no longer lists. Spaces scopes keys per bucket, not per prefix, so
even a read-only key would expose the state. No central call sits on the media
request path: the service only places the TV in the demo swarm.

A DigitalOcean uptime check watches the droplet's `/healthz`, which is healthy
only while the server is serving and connected to the SWARM service. A server
stopped by a rejected desktop sign-in or a crash makes it fail. See
`deploy/demo/README.md` for adding titles, publishing, signing in and
rebuilding.

## Security boundaries

| Threat | Mitigation |
| --- | --- |
| Credential theft and replay | Verified TLS, password hashing, hash-only server/session credentials, expiring single-use links, credential rotation and short operator sessions. |
| Passkey misuse | `webauthn-rs` verifies every ceremony with user verification required, one origin and one domain. Challenges are single-use, expire in five minutes and are tied to the user or browser. Refused sign-ins count toward the address block and appear in the sign-in history. Challenges and credential data are never logged. |
| Account taken over through a provider | An identity joins an existing account by email only when the provider speaks for the address. Confirming an unconfirmed account removes every earlier way in. State is single-use, expires in ten minutes and is tied to the browser; PKCE protects the code. Client secrets are encrypted at rest. |
| Unauthorized enrollment | IP budgets, verified email, owner confirmation and independent managed claim proof. |
| Cross-account access | Scope database reads and writes to the authenticated owner. Use independent credentials for operators and customer sessions. |
| Device impersonation and code guessing | Certificate-backed remote pairing, short-lived codes, allocation limits and individually revocable memberships. Bound offline certificate admission to the cached roster expiry. |
| Approval passed on by a device paired at home | The server approves a code from such a device only over its authenticated connection on the home network, and both lookup and approval carry that connection's certificate, which the service compares with the code's. So a device can't let another one in. Its machine id is only a claim and never selects or replaces another certificate's record. Removed devices are refused, including those taken off on the account website, and each device may ask once in 30 seconds. |
| Stolen account sign-in used to add a device | Whoever holds a session could approve their own device and reach the library. Adding needs a sign-in less than ten minutes old in that session, so an old stolen cookie is not enough. The account gets an email naming the device and server, the approval is recorded, and the owner can remove the device or turn the switch off in SWARM Server, which an account session cannot turn on. Remaining risk: someone with the password, or a session stolen within those ten minutes, can add a device until the owner acts. An older stolen session can still add a sign-in method of its own and use that. |
| Guessing a code on the account page | Ten lookups a minute per account from any address, 30 a minute per address, and wrong codes count toward the address block. A correct code resets nothing. |
| The service asking a server to approve a code | New with website approval: a compromised service could approve a code that a server at home is showing. It can only answer a code that is waiting there, started by a device on the home network. The server refuses to look up or approve anything while its switch is off, whatever the service says. Questions are accepted only from the service itself; another device's message is never relayed as one. |
| SQL injection, cross-site scripting and CSRF | Parameter binding, escaped or DOM-text output, CSP, same-site cookies, explicit request headers and API cache controls. |
| Spoofed metrics and resource exhaustion | Server authentication, strict typed payloads, timestamp limits, idempotency, server quotas, and bounded queues and pools. A compromised server can spoof its own event reports. |
| Forged desktop sign-in | Release builds verify the desktop sign-in only against `https://stun.swarm-media.tv`; `SWARM_RENDEZVOUS_URL` overrides it in debug builds only. The account token is only sent to the origin that issued it. The sign-in is rechecked every 15 minutes; a 401 or 403 stops the server, an outage does not. |
| Port open on the home router | Only the QUIC UDP port and the HTTPS port for Roku (next row) are ever requested, never the plain HTTP or pairing ports, and only while remote access is set up. Mappings have a one-hour lease, close on exit or when switched off, a removal that fails is tried again, and SWARM never replaces or deletes one it did not create (a UPnP entry without an end is always somebody else's, even under SWARM's name). Connections through it need the same approved, pinned certificate as any other and count as remote. There is no TLS session resumption, so each connection is checked again and a removed device cannot return with a session it kept. Unfinished handshakes from outside time out and are capped, in total and per address (except behind a router that puts its own address on all of them). At a cap, a new caller that has proven its address replaces the oldest one after two seconds, so stuck ones do not keep approved devices out. Devices at home are not counted. The address is given only to approved devices. Answers are treated as untrusted, because any device at home can send one: size and time limits apply, UPnP accepts and follows only the address of the default router, and a reply that could take much memory to parse is refused. |
| HTTPS port for Roku | A listener of its own with browse and play only, for devices on the synced device list. Every caller counts as remote, every refusal is the same bare 401, and a removed device is stopped mid-video. Connections, handshakes, slow requests and failed sign-ins are limited in total and per address, and strangers can never use up the places of addresses that approved devices use. At a limit, a newcomer takes the place of a stranger who has not signed in, so a flood cannot keep out an approved device on a new network either. Home and QUIC connections are not affected. Roku verifies every request against the server's own certificate authority, which comes with the address over the service's verified HTTPS. |
| Roku secret over plain HTTP | Only to a server at a home address that first proved, without the secret crossing the network, that it is the Roku's own. The proof is never given on the HTTPS port, so a stranger cannot pass the question on. A server from before this still gets the secret at home, but never in place of one that proved itself or has an address away from home. |
| Home approval extended to everywhere | A Roku approved only at home hands its server a code from the service, and the server approves it without asking the owner again. The home token crosses the home network in the clear, so it is good for one device on the list at a time, under the name the owner knows. The owner is notified, and removing either of the two removes both. The Roku accepts the result only from the list of a server with the certificate authority it was given when it was paired. |
| Address checks by the service | `POST /api/v1/devices/roku-address` makes the service connect to a media server from outside. It connects only to the public IPv4 address the request comes from, without a credential or redirects, for five seconds at most and ten times a minute per address, and answers only whether a server with that certificate authority was there, with a certificate that names the device asking, so nobody can list a neighbor's server as their own. A failed check withdraws the address, unless the server reported that strangers take up its connections. Checked addresses live in memory for five minutes and are shown only to approved devices, never to demo TVs. Anything a device writes under those names itself is dropped. |
| Server takeover by another computer | Moving a server needs a short-lived code checked with SPAKE2 and, confirmed by the service for each computer separately, the same account on both. The service never relays the move, and neither computer sees the other's sign-in. |
| Public demo content | Titles are public domain or openly licensed and reviewed in a pull request. Downloads must match a recorded SHA-256. The publisher writes, publishes and deletes only under `demo-media/`, and the droplet reads over HTTPS with no credentials and refuses manifest paths that leave its library. |
| Anonymous demo joins | A demo membership grants one swarm only, with per-address budgets, a member cap, a seven-day expiry and no visibility of other demo TVs. A demo token cannot pair with another server, and a join cannot refresh a record that is anywhere but the demo swarm. |
| Logging leaks | Suppress DB and SMTP payloads. Keep known route hints in memory and disable hosted access logs that include request data. |

## Rollout and remaining validation

1. Prepare the isolated project and PostgreSQL database. Verify private TLS,
   backups, restore and migration against a staging snapshot.
2. Deploy account flows and verify SMTP, enrollment, credential rotation,
   customer management and migration with existing pairings.
3. Exercise LAN and WAN playback, revocation, restart and service outages on
   supported TV devices.
4. Exercise opt-in ingestion and operator visibility. Load-test authentication,
   signaling, ingestion and retention before choosing the production sizing.

The operator dashboard shows aggregate remote device platforms, current QUIC
counts from fresh opt-in heartbeats and peak concurrency from retained
completed sessions in the selected range. Historical daily connection totals
carry no concurrency counts. Roku transport metrics, connection failure and latency,
relay and bandwidth breakdowns, device version trends and
support-scoped operator roles require additional work. Live sizing, alerts,
restore drills and physical TV validation need an authorized environment.
