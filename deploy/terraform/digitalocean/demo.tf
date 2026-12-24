# The public SWARM demo server: one DigitalOcean droplet running SWARM Server
# with a library of free, legally shareable media. It is a droplet, not part of
# the Kubernetes cluster, because TVs reach it over QUIC with UDP hole punching
# and that needs one stable public address. See docs/reference/platform-architecture.md.
#
# The droplet holds no Spaces keys. It reads the public demo-media/ prefix over
# HTTPS. Media is published by .github/workflows/publish-demo-content.yml.

variable "demo_spaces_bucket" {
  description = "Name of the existing swarm-media Spaces bucket (the workflow passes TF_STATE_BUCKET)."
  type        = string

  validation {
    condition     = can(regex("^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$", var.demo_spaces_bucket))
    error_message = "demo_spaces_bucket must be a Spaces bucket name."
  }
}

variable "demo_spaces_region" {
  description = "Region of the Spaces bucket (the workflow passes TF_STATE_REGION), such as nyc3."
  type        = string

  validation {
    condition     = can(regex("^[a-z]{3}[0-9]+$", var.demo_spaces_region))
    error_message = "demo_spaces_region must be a Spaces region such as nyc3."
  }
}

variable "demo_region" {
  description = "Region for the demo droplet."
  type        = string
  default     = "nyc1"
}

variable "demo_droplet_size" {
  description = "Droplet size. s-1vcpu-2gb is about $12 a month. s-2vcpu-2gb is about $18."
  type        = string
  default     = "s-1vcpu-2gb"
}

variable "demo_release_repo" {
  description = "GitHub repository whose latest stable release provides SWARM Server."
  type        = string
  default     = "SWARM-Media-Steaming/swarm"
}

variable "demo_rebuild_generation" {
  description = "Raise this number to rebuild the droplet from scratch (the repository variable SWARM_DEMO_REBUILD_GENERATION). A rebuilt server needs the one-time sign-in again."
  type        = number
  default     = 1
}

variable "demo_hostname" {
  description = "DNS name of the demo server's HTTPS front end for Roku, such as demo.swarm-media.tv (the repository variable SWARM_DEMO_HOSTNAME). Its DNS zone must already exist in this DigitalOcean account. Empty leaves HTTPS off."
  type        = string
  default     = ""

  validation {
    condition     = var.demo_hostname == "" || can(regex("^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\\.)+[a-z]{2,63}$", var.demo_hostname))
    error_message = "demo_hostname must be empty or a lowercase DNS name."
  }
}

variable "demo_alert_email" {
  description = "Email address for the uptime alert. Empty creates the check without an alert."
  type        = string
  sensitive   = true
  default     = ""
}

variable "demo_admin_ssh_public_key" {
  description = "Public key for the one-time sign-in over SSH. Empty means no administrator account exists."
  type        = string
  default     = ""
}

variable "demo_ssh_allowed_cidrs" {
  description = "Addresses allowed to reach SSH (port 22). Empty keeps SSH closed."
  type        = list(string)
  sensitive   = true
  default     = []
}

locals {
  demo_content_url = "https://${var.demo_spaces_bucket}.${var.demo_spaces_region}.digitaloceanspaces.com/demo-media"
  # The desktop updater's public key, so the droplet checks the same signature
  # the app checks. It is already base64 of the minisign .pub file.
  demo_updater_pubkey = jsondecode(file("${path.module}/../../../apps/server/tauri.conf.json")).plugins.updater.pubkey
  demo_droplet_files  = "${path.module}/../../demo/droplet"
}

# Changing the generation replaces the droplet. Other edits to the cloud-init
# text do not, so a routine deploy never signs the demo server out.
resource "terraform_data" "demo_generation" {
  input = var.demo_rebuild_generation
}

resource "digitalocean_droplet" "demo" {
  name       = "swarm-demo"
  image      = "ubuntu-24-04-x64"
  region     = var.demo_region
  size       = var.demo_droplet_size
  ipv6       = true
  monitoring = true
  tags       = ["swarm-demo"]

  user_data = templatefile("${path.module}/demo-cloud-init.yaml.tftpl", {
    content_url        = local.demo_content_url
    release_repo       = var.demo_release_repo
    updater_pubkey_b64 = local.demo_updater_pubkey
    ssh_public_key     = trimspace(var.demo_admin_ssh_public_key)
    sync_script        = base64encode(file("${local.demo_droplet_files}/sync_content.py"))
    health_script      = base64encode(file("${local.demo_droplet_files}/health.py"))
    install_script     = base64encode(file("${local.demo_droplet_files}/install_server.sh"))
    run_script         = base64encode(file("${local.demo_droplet_files}/run_server.sh"))
    bootstrap_script   = base64encode(file("${local.demo_droplet_files}/bootstrap.sh"))
    settings_seed      = base64encode(file("${local.demo_droplet_files}/settings.seed.json"))
    demo_hostname      = var.demo_hostname
  })

  lifecycle {
    replace_triggered_by = [terraform_data.demo_generation]
    ignore_changes       = [user_data, image]
  }
}

resource "digitalocean_firewall" "demo" {
  name        = "swarm-demo"
  droplet_ids = [digitalocean_droplet.demo.id]

  # QUIC from TVs. The server listens on UDP 443.
  inbound_rule {
    protocol         = "udp"
    port_range       = "443"
    source_addresses = ["0.0.0.0/0", "::/0"]
  }

  # HTTPS for Roku, which cannot use QUIC. Open only when it has a name.
  dynamic "inbound_rule" {
    for_each = var.demo_hostname != "" ? [1] : []
    content {
      protocol         = "tcp"
      port_range       = "443"
      source_addresses = ["0.0.0.0/0", "::/0"]
    }
  }

  # The uptime check's health answer. It carries only ok or down.
  inbound_rule {
    protocol         = "tcp"
    port_range       = "80"
    source_addresses = ["0.0.0.0/0", "::/0"]
  }

  dynamic "inbound_rule" {
    for_each = length(var.demo_ssh_allowed_cidrs) > 0 && trimspace(var.demo_admin_ssh_public_key) != "" ? [1] : []
    content {
      protocol         = "tcp"
      port_range       = "22"
      source_addresses = var.demo_ssh_allowed_cidrs
    }
  }

  # Everything outbound: HTTPS, DNS, and the UDP hole punching to TVs.
  outbound_rule {
    protocol              = "tcp"
    port_range            = "1-65535"
    destination_addresses = ["0.0.0.0/0", "::/0"]
  }

  outbound_rule {
    protocol              = "udp"
    port_range            = "1-65535"
    destination_addresses = ["0.0.0.0/0", "::/0"]
  }

  outbound_rule {
    protocol              = "icmp"
    destination_addresses = ["0.0.0.0/0", "::/0"]
  }
}

# The demo name is its own DigitalOcean DNS zone, so a rebuilt droplet's new
# address is published without touching the parent domain. The zone is made by
# hand and only looked up here, never managed: DigitalOcean's nameservers are
# shared by all its customers, so deleting the zone while the parent domain still
# delegates to them would let another account claim the name. Looking it up also
# stops the deploy when this account does not hold the zone (see the demo runbook).
data "digitalocean_domain" "demo" {
  count = var.demo_hostname != "" ? 1 : 0
  name  = var.demo_hostname
}

resource "digitalocean_record" "demo" {
  count  = var.demo_hostname != "" ? 1 : 0
  domain = data.digitalocean_domain.demo[0].name
  type   = "A"
  name   = "@"
  value  = digitalocean_droplet.demo.ipv4_address
  ttl    = 60
}

# The check asks the droplet whether SWARM Server is serving and signed in.
# DNS is not involved: it uses the droplet's address.
resource "digitalocean_uptime_check" "demo" {
  name    = "swarm-demo"
  target  = "http://${digitalocean_droplet.demo.ipv4_address}/healthz"
  type    = "http"
  regions = ["us_east", "eu_west"]
}

resource "digitalocean_uptime_alert" "demo_down" {
  count    = nonsensitive(var.demo_alert_email != "") ? 1 : 0
  name     = "swarm-demo-down"
  check_id = digitalocean_uptime_check.demo.id
  type     = "down"
  period   = "2m"

  notifications {
    email = [var.demo_alert_email]
  }
}

output "demo_public_ip" {
  description = "IPv4 address of the public demo server droplet."
  value       = digitalocean_droplet.demo.ipv4_address
}
