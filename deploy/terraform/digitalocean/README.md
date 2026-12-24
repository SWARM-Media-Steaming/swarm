# Swarm on DigitalOcean Kubernetes

Swarm uses the existing `chomp-doks-minimal` DOKS cluster in NYC1. The
`deploy-digitalocean.yml` workflow follows the Chomp deployment flow using
Terraform with remote Spaces state, GHCR images, and Argo CD Applications that
render Helm charts. Swarm state is stored at `swarm/production.tfstate` in a dedicated
private bucket. Terraform manages the `swarm` namespace, the managed Postgres
database (`swarm-postgres`: PostgreSQL 16, 1 GB RAM / 10 GiB disk, single node
in NYC1, mirroring the Chomp database), the `swarm-db` connection secret, the
retained 8 GiB volume claim (no longer mounted; kept as a backup of the
pre-Postgres SQLite file),
and the public load balancer Service. After the database is created, the
`swarm` user needs one grant the provider cannot set: connect as the cluster
admin once and run `GRANT CREATE ON SCHEMA public TO swarm;` (Postgres 15+
withholds it by default and the server crashloops without it). Repeat this if
the database or user is ever recreated. Argo CD manages the
STUN and landing workloads. Each image is pinned by digest and each chart
by commit SHA. The landing page uses the shared Chomp HTTPS ingress.

## GitHub Actions configuration

| Kind | Name | Value |
| --- | --- | --- |
| Variable | `DOKS_CLUSTER_NAME` | `chomp-doks-minimal` |
| Variable | `SWARM_STUN_HOST` | `stun.swarm-media.tv` |
| Variable | `SWARM_LANDING_HOST` | `swarm-media.tv` |
| Variable | `SWARM_RENDEZVOUS_URL` | `https://stun.swarm-media.tv` for the desktop release workflow |
| Variable | `TF_STATE_BUCKET` | Dedicated private Spaces bucket name |
| Variable | `TF_STATE_REGION` | State bucket region, such as `nyc3` |
| Variable | `GHCR_PULL_USERNAME` | GitHub username that owns the image pull token |
| Secret | `DIGITALOCEAN_ACCESS_TOKEN` | DigitalOcean API token with `kubernetes:read`, `kubernetes:access_cluster`, `regions:read`, `sizes:read`, `actions:read`, plus database read/write scopes for the managed Postgres cluster. The identity must be able to manage the Swarm Terraform resources and register the Application in `argocd`. |
| Secret | `TF_STATE_ACCESS_KEY_ID` | Read/Write/Delete key ID scoped to the Swarm state bucket |
| Secret | `TF_STATE_SECRET_ACCESS_KEY` | Matching Spaces secret key |
| Secret | `GHCR_PULL_TOKEN` | Classic GitHub token with `read:packages` and read access to the private `swarm-stun-server` and `swarm-landing` packages |

A main push publishes both images with the workflow's built-in `GITHUB_TOKEN`.
Give the pull-token owner access to both packages if they do not inherit that
access from the repository. The workflow sends the pull credentials directly
to the `swarm` namespace and keeps them out of Terraform state.

## Demo server droplet

The same root creates the public demo server: one droplet (`swarm-demo`,
2 GB, NYC1), its firewall (UDP 443 for QUIC, TCP 80 for the uptime check, SSH
only when configured, TCP 443 only with a demo name) and a DigitalOcean uptime check, in `demo.tf` and
`demo-cloud-init.yaml.tftpl`. It is a droplet and not part of the cluster so TVs
reach it from one stable public address. Fire TV needs no DNS record. Roku needs
`SWARM_DEMO_HOSTNAME` ([Roku HTTPS](../../demo/README.md#roku-https)). The droplet
holds no Spaces keys. It reads `demo-media/` from the bucket's public address.
The API token also needs droplet, firewall, monitoring and uptime scopes. Merging
to `main` creates it and starts the cost (about $12 a month). See
[the demo runbook](../../demo/README.md). Optional repository variables:

| Variable | Meaning |
| --- | --- |
| `SWARM_DEMO_HOSTNAME` | DNS name for Roku's HTTPS. Create its domain in DigitalOcean by hand **before** delegating it, and never delete that domain while it is delegated. Empty leaves HTTPS off. |
| `SWARM_DEMO_ALERT_EMAIL` | Address for the uptime alert. Empty creates the check without an alert. |
| `SWARM_DEMO_SSH_PUBLIC_KEY` | Public key for the one-time sign-in. Set before the first deploy, or rebuild. |
| `SWARM_DEMO_SSH_CIDRS` | Comma-separated addresses allowed to reach SSH. Empty keeps SSH closed. |
| `SWARM_DEMO_REBUILD_GENERATION` | Raise to rebuild the droplet. Routine deploys never replace it. |

## First deployment and Namecheap DNS

1. Configure the Actions values and merge the workflow to `main`. Check the
   workflow summary for the IPv4 addresses after Terraform applies.
2. In Namecheap Advanced DNS, set an **A Record** with Host `@` to the shared
   ingress address and an **A Record** with Host `stun` to the STUN load balancer
   address. Replace any default apex parking redirect when adding the apex
   A record. Cert-manager issues both the landing and STUN certificates. Each
   requires working DNS.
3. Rerun the workflow from `main` if the connectivity check timed out before
   DNS or the certificate was ready. Subsequent pushes reuse the Service IP.

The DigitalOcean network load balancer needs to preserve client source
addresses for UDP reflection. TCP 80 and 443 serve HTTP redirects, HTTPS and
WebSockets. UDP 9443 and 3478 serve Swarm's `bind` protocol and are the ports
advertised in signaling. DigitalOcean documents a Kubernetes limitation on
sharing load balancer port numbers across TCP and UDP. Caddy terminates TLS
inside the pod so one public hostname and address serve both protocols.

The workload uses one replica because the signaling hub is local to
the pod. Account, device, and swarm data lives in the managed Postgres
cluster. The Postgres cutover starts from an empty database: any accounts
created while the server ran on SQLite must be recreated, or their rows
exported from `swarm.sqlite` on the retained volume (mount it in a temporary
pod to read it).

## Deploys keep STUN online

**Restart only when the image changes.** The inputs of the STUN image are what
`deploy/stun-server/Dockerfile` copies. Each published image records a hash of
them. When the fully rolled out deployment's image matches this revision, the
workflow deploys that same digest, so the pod is not replaced. It compares with
what is running, so a change left behind by a failed run still ships. If the
running image cannot be read, it builds and deploys as usual. Terraform, the
landing page, chart changes, demo settings and the SMTP secret deploy on every
run. A kept image also keeps its base image packages: run the workflow by hand
with `rebuild_stun` to pick up updates.

**Overlap the pods.** A replacement is a rolling update: the new pod becomes
ready, then the old pod keeps serving for a few seconds while the load balancer
moves to the new one. After that the old server gets SIGTERM, closes its
WebSocket sessions and exits, and clients reconnect to the new pod. For those
seconds a TV and its server can be on different pods. Database migrations must
work [while the old version runs](../../../apps/stun-server/migrations/README.md).

**Certificate.** cert-manager issues and renews the `stun` certificate into the
`swarm-stun-tls` Secret, using the cluster's `letsencrypt` ClusterIssuer with
its HTTP-01 ingress solver. Port 80 on the STUN pod forwards the challenge to
the shared ingress (`tls.acmeUpstream`), and Caddy reloads when the Secret
changes. The first rolling deploy copies the existing certificate from the old
volume into the Secret instead of requesting one. A new installation serves a
self-signed certificate until the first one is issued.

**Measured gap.** The workflow polls `/health` and `/api/v1/demo` over public
HTTPS during the rollout, writes the longest gap to the run summary and fails
when it is over 10 seconds. An address that gives no good answer for 10 seconds
before the rollout starts, as on a new installation, is reported as not
measured.

For remote pairing, the desktop release workflow sets `SWARM_RENDEZVOUS_URL`.
Use that same URL for Fire TV Appstore builds using the build environment or
Gradle's `swarmRendezvousUrl` property. In-home discovery works over the LAN.

For email verification and password resets, every production deploy syncs
these GitHub Actions secrets into the `swarm-stun-smtp` Secret in the `swarm`
namespace. The names match
[the example environment file](../../stun-server/.env.example). The mailbox
password stays in GitHub secrets and is never written into the repository.

| GitHub secret | Production value |
| --- | --- |
| `SWARM_SMTP_HOST` | `smtp.purelymail.com` |
| `SWARM_SMTP_PORT` | `465` |
| `SWARM_SMTP_USERNAME` | `support@swarm-media.tv` |
| `SWARM_SMTP_PASSWORD` | Purelymail mailbox password |
| `SWARM_SMTP_STARTTLS` | `false`. Port 465 is implicit TLS, so STARTTLS stays off |
| `SWARM_EMAIL_FROM` | `support@swarm-media.tv` |

The workflow restarts the account service only when that secret changes.
If the secrets are rotated by hand instead, restart the deployment afterward.
A missing secret fails the deploy instead of saving an empty mailbox.
Account verification and password recovery require a message from
`support@swarm-media.tv`. The application does not log email links. If a
message never arrives, DigitalOcean may be blocking outbound port 465. The
fallback is port 587 with `SWARM_SMTP_STARTTLS` set to `true`, then a new
deploy. Confirm delivery by registering a test account on the live site.

For the opt-in PostgreSQL deployment, follow the
[platform database runbook](platform/README.md).

## Verify

```sh
python3 deploy/stun-server/scripts/probe.py stun.swarm-media.tv
curl --fail https://swarm-media.tv/healthz
```

The probe checks the certificate's remaining life, the HTTPS health route, WebSocket protocol upgrade, and the
reflector replies on both UDP ports. The workflow also checks that Argo CD has
applied this revision, that the deployed container matches the digest the run
chose, and that the certificate is ready.
