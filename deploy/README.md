# Deployment assets

SWARM's two server processes have intentionally different distribution
models:

- [`stun-server/`](stun-server/) contains the production container and Compose
  deployment for the public rendezvous service.
- [`terraform/digitalocean/`](terraform/digitalocean/README.md) provisions the
  production namespace, volume and load balancer on DigitalOcean Kubernetes.
  It is the only active Terraform root.
- [`archive/aws-terraform/`](archive/aws-terraform/README.md) is the retired
  AWS and Oracle root. No workflow uses it and it must not be applied.
- [`demo/`](demo/README.md) holds the public demo server's content list,
  publisher and droplet scripts. The droplet is defined next to the cluster in
  `terraform/digitalocean/demo.tf`.
- `apps/server` is the end-user media server. Its Tauri GUI is packaged as a
  native desktop application rather than a container.

The repository root is the Docker build context because the STUN server uses
shared crates from the Cargo workspace.
