terraform {
  required_version = ">= 1.11"
  required_providers {
    digitalocean = {
      source  = "digitalocean/digitalocean"
      version = "~> 2.0"
    }
  }
  backend "s3" {
    key                         = "swarm/platform-postgres.tfstate"
    region                      = "us-east-1"
    skip_credentials_validation = true
    skip_requesting_account_id  = true
    skip_metadata_api_check     = true
    skip_region_validation      = true
    skip_s3_checksum            = true
    use_lockfile                = true
  }
}

variable "region" {
  description = "Region of the existing SWARM compute."
  type        = string
  default     = "nyc1"
}

variable "vpc_id" {
  description = "UUID of the VPC used by the existing SWARM workload."
  type        = string
  nullable    = false
}

variable "workload_cluster_id" {
  description = "UUID of the existing DOKS cluster permitted to reach the private database."
  type        = string
  nullable    = false
}

variable "database_size" {
  description = "Dedicated Managed PostgreSQL node size. Start with the smallest general plan."
  type        = string
  default     = "db-s-1vcpu-1gb"
}

resource "digitalocean_project" "swarm" {
  name        = "SWARM"
  description = "SWARM media platform infrastructure"
  purpose     = "Web Application"
  environment = "Production"

  lifecycle {
    prevent_destroy = true
  }
}

resource "digitalocean_database_cluster" "swarm" {
  name                 = "swarm-platform-postgres"
  engine               = "pg"
  version              = "17"
  size                 = var.database_size
  region               = var.region
  node_count           = 1
  private_network_uuid = var.vpc_id

  lifecycle {
    prevent_destroy = true
  }
}

resource "digitalocean_project_resources" "platform" {
  project   = digitalocean_project.swarm.id
  resources = [digitalocean_database_cluster.swarm.urn]
}

resource "digitalocean_database_firewall" "workload" {
  cluster_id = digitalocean_database_cluster.swarm.id

  rule {
    type  = "k8s"
    value = var.workload_cluster_id
  }
}

resource "digitalocean_database_db" "application" {
  cluster_id = digitalocean_database_cluster.swarm.id
  name       = "swarm"

  lifecycle {
    prevent_destroy = true
  }
}

resource "digitalocean_database_user" "runtime" {
  cluster_id = digitalocean_database_cluster.swarm.id
  name       = "swarm_runtime"
}

resource "digitalocean_database_user" "migration" {
  cluster_id = digitalocean_database_cluster.swarm.id
  name       = "swarm_migration"
}
