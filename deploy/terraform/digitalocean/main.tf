terraform {
  required_version = ">= 1.11"

  required_providers {
    digitalocean = {
      source  = "digitalocean/digitalocean"
      version = "~> 2.0"
    }
    kubernetes = {
      source  = "hashicorp/kubernetes"
      version = "~> 2.0"
    }
  }

  backend "s3" {
    key                         = "swarm/production.tfstate"
    region                      = "us-east-1"
    skip_credentials_validation = true
    skip_requesting_account_id  = true
    skip_metadata_api_check     = true
    skip_region_validation      = true
    skip_s3_checksum            = true
    use_lockfile                = true
  }
}

variable "kubeconfig_path" {
  description = "Path to the kubeconfig for the existing DigitalOcean Kubernetes cluster."
  type        = string
}

variable "digitalocean_token" {
  description = "DigitalOcean API token. Needs database read/write scopes in addition to the cluster scopes."
  type        = string
  sensitive   = true
}

provider "kubernetes" {
  config_path = var.kubeconfig_path
}

provider "digitalocean" {
  token = var.digitalocean_token
}

resource "kubernetes_namespace_v1" "swarm" {
  metadata {
    name = "swarm"
  }

  lifecycle {
    prevent_destroy = true
  }
}

resource "kubernetes_persistent_volume_claim_v1" "stun_data" {
  metadata {
    name      = "swarm-stun-data"
    namespace = kubernetes_namespace_v1.swarm.metadata[0].name
  }

  spec {
    access_modes       = ["ReadWriteOnce"]
    storage_class_name = "do-block-storage-retain"
    resources {
      requests = { storage = "8Gi" }
    }
  }

  # The bound volume name is assigned by Kubernetes.
  wait_until_bound = false

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [spec[0].volume_name]
  }
}

resource "kubernetes_service_v1" "stun_public" {
  metadata {
    name      = "swarm-stun-public"
    namespace = kubernetes_namespace_v1.swarm.metadata[0].name
    annotations = {
      "service.beta.kubernetes.io/do-loadbalancer-type"          = "REGIONAL_NETWORK"
      "service.beta.kubernetes.io/do-loadbalancer-network-stack" = "IPV4"
      "service.beta.kubernetes.io/do-loadbalancer-name"          = "swarm-stun"
      # Follow the STUN pod to its new node within seconds during a rollout.
      "service.beta.kubernetes.io/do-loadbalancer-healthcheck-check-interval-seconds"   = "3"
      "service.beta.kubernetes.io/do-loadbalancer-healthcheck-response-timeout-seconds" = "3"
      "service.beta.kubernetes.io/do-loadbalancer-healthcheck-healthy-threshold"        = "2"
      "service.beta.kubernetes.io/do-loadbalancer-healthcheck-unhealthy-threshold"      = "2"
    }
  }

  spec {
    type                    = "LoadBalancer"
    external_traffic_policy = "Local"
    selector = {
      "app.kubernetes.io/name" = "swarm-stun"
    }

    port {
      name        = "http"
      port        = 80
      target_port = "http"
    }

    port {
      name        = "https"
      port        = 443
      target_port = "https"
    }

    port {
      name        = "reflector"
      port        = 9443
      target_port = "reflector"
      protocol    = "UDP"
    }

    port {
      name        = "reflector-alt"
      port        = 3478
      target_port = "reflector-alt"
      protocol    = "UDP"
    }
  }

  wait_for_load_balancer = true

  lifecycle {
    prevent_destroy = true
  }
}

# Managed Postgres for the STUN server, sized like the existing Chomp
# database (1 GB RAM / 10 GiB disk, single node, same region as the cluster).
resource "digitalocean_database_cluster" "swarm" {
  name             = "swarm-postgres"
  engine           = "pg"
  version          = "16"
  size             = "db-s-1vcpu-1gb"
  region           = "nyc1"
  node_count       = 1
  storage_size_mib = 10240
}

resource "digitalocean_database_db" "swarm" {
  cluster_id = digitalocean_database_cluster.swarm.id
  name       = "swarm"
}

resource "digitalocean_database_user" "swarm" {
  cluster_id = digitalocean_database_cluster.swarm.id
  name       = "swarm"
}

# Connection URL for the app. The STUN deployment reads it via valueFrom, so
# pods fail fast instead of starting without a database. Password stays in
# the private Terraform state bucket, same as other managed credentials.
resource "kubernetes_secret_v1" "db" {
  metadata {
    name      = "swarm-db"
    namespace = kubernetes_namespace_v1.swarm.metadata[0].name
  }

  data = {
    SWARM_DATABASE_URL = "postgres://${digitalocean_database_user.swarm.name}:${urlencode(digitalocean_database_user.swarm.password)}@${digitalocean_database_cluster.swarm.private_host}:${digitalocean_database_cluster.swarm.port}/${digitalocean_database_db.swarm.name}?sslmode=require"
  }
}

output "database_host" {
  description = "Private hostname of the Swarm Postgres cluster for the app connection."
  value       = digitalocean_database_cluster.swarm.private_host
}

output "stun_public_ip" {
  description = "IPv4 address for the public STUN hostname's DNS A record."
  value       = try(kubernetes_service_v1.stun_public.status[0].load_balancer[0].ingress[0].ip, null)
}

data "kubernetes_service_v1" "shared_ingress" {
  metadata {
    name      = "ingress-nginx-controller"
    namespace = "ingress-nginx"
  }
}

output "landing_public_ip" {
  description = "IPv4 address for the landing page DNS A record."
  value       = data.kubernetes_service_v1.shared_ingress.status[0].load_balancer[0].ingress[0].ip
}
