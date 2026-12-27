# Containerized SWARM rendezvous service

For the shared DOKS cluster, see [the DigitalOcean deployment](../terraform/digitalocean/README.md).

This internet-facing service now hosts both signaling/reflection and the
short-lived TV activation exchange. Media servers provision their own
private swarms with a stable local owner claim; TVs display a temporary code
that only the owning media server can approve. The service stores hashes of
owner claims, device tokens, activation poll tokens, and codes rather than
their plaintext values.

This Compose project runs the public SWARM rendezvous service and Caddy. Caddy
terminates HTTPS/WSS on TCP 443; the server receives reflector traffic directly
on UDP 443 and UDP 3478. SQLite and Caddy state live in named Docker volumes.

## Prerequisites

- Docker Engine with the Compose v2 plugin
- A public host with TCP 80/443 and UDP 443/3478 allowed through both the cloud
  firewall and the host firewall
- A DNS A record (and AAAA only when IPv6 is configured) pointing at the host

TCP 80 is required for Caddy's initial ACME HTTP challenge and HTTP-to-HTTPS
redirect. Do not put the UDP ports behind an HTTP reverse proxy.

## Configure and start

From this directory:

```sh
cp .env.example .env
# Edit .env and set SWARM_DOMAIN before continuing.
docker compose config
docker compose build --pull stun-server
docker compose up -d
docker compose ps
```

After DNS and certificate issuance settle, verify the service:

```sh
# Replace the example hostname with the SWARM_DOMAIN value from .env.
curl --fail "https://swarm.example.com/health"
docker compose logs --tail=100 stun-server caddy
```

Open `https://<your-domain>/api/docs` for Swagger or the domain root for the
account UI.

## Configuration

The committed `.env.example` documents the deployment settings, apart from
`SWARM_SECRET_KEY` and `SWARM_ADMIN_EMAILS`, which are described below. Keep the real
`.env` file on the host; it is ignored by both Git and the Docker build context.
SMTP is optional. Without it, verification and password-reset links are written
to the server log for development and operator-assisted use.

The container sets these stable internal paths and listeners:

| Setting | Container value |
|---|---|
| `SWARM_DATABASE_URL` | `postgres://swarm:<SWARM_DB_PASSWORD>@db:5432/swarm?sslmode=disable` |
| `SWARM_HTTP_BIND` | `0.0.0.0:8080` |
| `SWARM_PUBLIC_URL` | `https://${SWARM_DOMAIN}` |
| `SWARM_REFLECTOR_PORTS` | `9443,3478` |
| `SWARM_STATIC_DIR` | `/opt/swarm/static` |

The Compose port mapping exposes internal UDP 9443 as public UDP 443. The
fallback reflector uses UDP 3478 on both sides.

### Passkeys

People can sign in to the account site with a passkey. `SWARM_PASSKEY_RP_ID` is
the domain those passkeys belong to. It is optional and defaults to the host of
`SWARM_PUBLIC_URL`.

- Set it to the parent domain (`example.com` for `swarm.example.com`) **before**
  anyone creates a passkey if the service may move to another subdomain.
  Changing it later makes every existing passkey stop working.
- It must be the public host or a parent domain of it. Passkeys are only
  accepted from the exact `SWARM_PUBLIC_URL` origin, never another subdomain.
- Passkeys need HTTPS on a domain name. With an IP address, plain HTTP or an
  unrelated domain the service still starts, logs a warning and hides passkeys.
- For local testing, set `SWARM_PUBLIC_URL=http://localhost:8080` and open that
  address. The default `http://127.0.0.1:8080` cannot support passkeys.

The Helm chart sets it from `passkeyRpId`, which is `swarm-media.tv`.

### Who sees the Admin page

An account sees **Admin** when its email is on the administrator list **and**
that email is confirmed, so nobody gets in by registering the address first.

- `SWARM_ADMIN_EMAILS` (comma separated) is the list. It replaces the built-in
  default, `DEFAULT_ADMIN_EMAILS` in `apps/stun-server/src/config.rs`. The Helm
  chart does not set it, so production uses the default.
- Opening the emailed link confirms the email. So does signing in with Google or
  GitHub when they have verified the same address.
- An administrator can add others under **Admin → Users**. Taking an email off the
  list does not remove access already given; do that on the same page.

### Google sign-in

Provider secrets are stored encrypted with `SWARM_SECRET_KEY` (64 hexadecimal
characters). The DigitalOcean deploy creates it. For Compose, make one with
`openssl rand -hex 32` and add it to `.env`. Keep it: with a different key, saved
secrets cannot be read and must be entered again.

In the [Google Cloud Console](https://console.cloud.google.com/auth/overview),
under **Google Auth Platform**:

1. **Branding**: set the home page to `https://swarm-media.tv/` and the privacy
   policy to `https://swarm-media.tv/privacy/`, and add `swarm-media.tv` to the
   authorized domains. Google wants both links on a domain you have verified.
2. **Data Access**: add only `openid`, `email` and `profile` (Google lists the
   last two as `userinfo.email` and `userinfo.profile`). The service asks for
   nothing else, and other scopes can need a Google review.
3. **Clients → Create client → Web application**: under **Authorized redirect
   URIs**, add the URL shown on the account site under **Admin → Sign-in providers
   → Google**. It must match exactly; in production it is
   `https://stun.swarm-media.tv/api/v1/oauth/google/callback`. Copy the client
   secret now, because Google shows it only once.
4. **Audience**: the user type is External. Choose **Publish app**.
   [In Testing](https://support.google.com/cloud/answer/15549945?hl=en) the app
   is limited to 100 listed test users. Google may show the domain in place of
   the app name and logo until it has verified the branding.

Then on the account site, under **Admin → Sign-in providers → Google**:

5. Enter the client ID and secret, turn on **Enabled** and save. **Continue with
   Google** now shows on **Sign in** and **Create account**.
6. Sign in with Google once in a private window. If Google answers
   `redirect_uri_mismatch`, compare the redirect URL; a change can take a few hours
   to work. **Admin → Sign-ins** lists the attempt.

Turning **Enabled** off hides the button and stops Google sign-in at once.
People who have no other way to sign in can set a password with **Forgot your
password?**. How accounts are matched is in the
[platform architecture](../../docs/reference/platform-architecture.md#sign-in-providers).

## Data and operations

- `pg-data` contains the Postgres data directory for the `db` service.
- `caddy-data` contains certificates and private keys.
- `caddy-config` contains Caddy runtime state.

Inspect and update the deployment with:

```sh
docker compose logs -f stun-server
docker compose build --pull stun-server
docker compose up -d
```

Back up `pg-data` with `pg_dump` or a volume snapshot. To stop without
deleting data:

```sh
docker compose down
```

Do not add `--volumes` unless the Postgres database and Caddy state are intended
to be permanently deleted.
