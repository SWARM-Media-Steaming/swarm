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
  Applications. The DigitalOcean Terraform root has its own state and can
  run independently of the AWS and Oracle root.
- `swarm-media.tv` uses the existing Chomp ingress and cert-manager.
  `stun.swarm-media.tv` uses a separate regional network load balancer with
  HTTPS and WSS on TCP 443 and UDP reflection on 9443 and 3478. The reflector
  needs the original client address. Keep its public UDP ports aligned with
  the WebSocket advertisements. The HTTPS and UDP paths use the same STUN
  hostname, and clients must build with `SWARM_RENDEZVOUS_URL` set to that
  origin for the managed remote pairing flow.
- The opt-in [platform PostgreSQL root](../../../deploy/terraform/digitalocean/platform/README.md)
  uses dedicated SWARM state and a separate managed cluster. Keep migration
  and runtime credentials distinct and import the offline SQLite snapshot before
  enabling PostgreSQL on an existing deployment. Check datastore readiness
  independently of STUN liveness.
- Keep deployment credentials in GitHub Actions secrets and workload
  credentials in the namespace. Use the state bucket and access key dedicated
  to Swarm. Check the run's DNS summary before modifying Namecheap records.
- Validate changes with Terraform formatting and validation, Helm lint,
  STUN server and client tests, and both container builds as applicable. Run
  the public probe after deployment to check HTTPS, WSS, and both UDP ports.
  Validate the landing page links, OS selection, and ChompWorks footer in a
  browser when touching its UI.
