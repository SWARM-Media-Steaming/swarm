---
name: swarm-digitalocean-deployment
description: Work on Swarm's DigitalOcean Kubernetes deployment, public landing page, STUN reflector, Namecheap DNS, or main-branch deployment automation.
---

# SWARM DigitalOcean deployment

Read [the deployment runbook](../../../deploy/terraform/digitalocean/README.md)
for settings, first deployment, and how to verify public endpoints. Use the
neighboring `chomp.deploy` repository as the reference for the existing DOKS
cluster, Spaces state workflow, and Argo CD and Helm pattern.

- `.github/workflows/deploy-digitalocean.yml` publishes and deploys the site
  and STUN on `main`. Terraform owns the `swarm` namespace, retained SQLite
  volume claim, and STUN LoadBalancer Service. Argo CD owns the app manifests.
  Keep the deployable images pinned by digest and charts by commit in the two
  Applications. The DigitalOcean Terraform root is the only active root.
  The old AWS and Oracle root is archived under `deploy/archive/aws-terraform`
  and must not be applied.
- A deploy must not take STUN offline. Read "Deploys keep STUN online" in the
  runbook before changing the STUN Dockerfile, chart, or deploy workflows. The
  Dockerfile's `COPY` lines decide when STUN restarts, so keep them narrow and
  add a line for every new workspace member or STUN dependency. Keep one
  replica, a rolling update, and no `ReadWriteOnce` volume. Migrations must
  work with the previous version still running
  ([rule](../../../apps/stun-server/migrations/README.md)). Keep the tests in
  `deploy/scripts/tests` passing (needs PyYAML, Helm and jq).
- `swarm-media.tv` uses the existing Chomp ingress and cert-manager.
  `stun.swarm-media.tv` uses a separate regional network load balancer with
  HTTPS and WSS on TCP 443 and UDP reflection on 9443 and 3478. The reflector
  needs the original client address. Keep its public UDP ports aligned with
  the WebSocket advertisements. The HTTPS and UDP paths use the same STUN
  hostname, and clients must build with `SWARM_RENDEZVOUS_URL` set to that
  origin for the managed remote pairing flow.
- The opt-in [platform PostgreSQL root](../../../deploy/terraform/digitalocean/platform/README.md)
  uses dedicated SWARM state and a separate managed cluster. Production stays
  on the retained 8 GiB SQLite volume until a managed database is explicitly
  approved. The application uses PostgreSQL only when `SWARM_POSTGRES_URL` is
  set, which the chart does when `SWARM_POSTGRES_ENABLED` is `true`. Do not
  apply the platform root until the Chomp database size and the monthly cost
  are confirmed. Keep migration and runtime credentials distinct and import
  the offline SQLite snapshot before enabling PostgreSQL on an existing
  deployment. Check datastore readiness independently of STUN liveness.
- The public demo swarm is optional and off by default. The optional GitHub
  Actions repository variables `SWARM_DEMO_SWARM_ID` and
  `SWARM_DEMO_MAX_MEMBERS` feed the chart's `demo.swarmId` and
  `demo.maxMembers` through `deploy/scripts/render-deploy.py`, which sets the
  service's `SWARM_DEMO_SWARM_ID` and `SWARM_DEMO_MAX_MEMBERS`. Deploying
  without them must keep working, with the demo off. Keep the chart lint in the
  workflow covering both cases. See the
  [platform architecture](../../../docs/reference/platform-architecture.md).
- The public demo server is a single droplet in the same Terraform root
  (`demo.tf`, `demo-cloud-init.yaml.tftpl`), not part of the cluster: TVs need
  one stable public address for QUIC hole punching. Keep UDP 443 and the health
  port open, SSH closed unless a key and address are set, and **no Spaces keys
  on the droplet**. It syncs `demo-media/manifest.json` over public HTTPS. The
  droplet's `user_data` is ignored after creation so a deploy never signs the
  demo server out. Rebuild it by raising `SWARM_DEMO_REBUILD_GENERATION`. Titles
  live in `deploy/demo/content.yaml` and are published by the manual
  `publish-demo-content.yml` workflow, which writes only under `demo-media/`
  and keeps the Terraform state private. Fire TV needs no DNS record. Roku
  needs HTTPS: `SWARM_DEMO_HOSTNAME` (a subdomain delegated once to
  DigitalOcean's nameservers) adds the record, TCP 443 and Caddy. Its DNS zone
  is created by hand before the delegation and only looked up by Terraform. Never
  make it a managed resource: deleting the zone while the name is delegated lets
  another DigitalOcean account claim it. Caddy
  must only forward to the demo listener on `127.0.0.1:8548`, never to the LAN
  media port, which has pairing and treats loopback as local. Follow the
  [demo runbook](../../../deploy/demo/README.md). Keep the Python tests in
  `deploy/demo/tests` passing, and update the platform architecture page too.
- The deploy workflow copies the `SWARM_SMTP_*` and `SWARM_EMAIL_FROM` GitHub
  secrets into `swarm-stun-smtp` and restarts STUN only when the secret
  changes. Port 465 is implicit TLS, so `SWARM_SMTP_STARTTLS` stays `false`.
  Never commit mailbox credentials or log verification links.
- `passkeyRpId` in the STUN chart (`SWARM_PASSKEY_RP_ID`) is `swarm-media.tv`
  and must never change: every passkey people have created would stop working.
- Google, Microsoft and GitHub sign-in is configured on the account site's Admin
  page, never in the chart. Follow the
  [setup steps](../../../deploy/stun-server/README.md#google-sign-in) and the
  [matching rules](../../../docs/reference/platform-architecture.md#sign-in-providers).
  `SWARM_SECRET_KEY` encrypts the saved secrets, so never rotate or recreate
  `swarm-stun-app`. Keep the provider addresses fixed in code.
- After changing the account site's sign-in or account pages, run its browser
  tests in `apps/stun-server/tests/browser` (`npm ci`,
  `npx playwright install chromium`, `npm test`, with
  `SWARM_TEST_DATABASE_URL` set). The workflow runs them too.
- The account site in `apps/stun-server/static` uses the landing page palette,
  the ChompWorks footer, and links to `swarm-media.tv`. The landing page links
  back to account sign-in. Keep those links in both directions.
- Keep deployment credentials in GitHub Actions secrets and workload
  credentials in the namespace. Use the state bucket and access key dedicated
  to Swarm. Check the run's DNS summary before modifying Namecheap records.
- Validate changes with Terraform formatting and validation, Helm lint,
  STUN server and client tests, and both container builds as applicable. Run
  the public probe after deployment to check HTTPS, WSS, and both UDP ports.
  Validate the landing page links, OS selection, and ChompWorks footer in a
  browser when touching its UI.
