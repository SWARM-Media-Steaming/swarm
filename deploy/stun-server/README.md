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

The committed `.env.example` documents every deployment setting. Keep the real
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
