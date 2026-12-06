terraform {
  required_version = ">= 1.11"

  required_providers {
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

provider "kubernetes" {
  config_path = var.kubeconfig_path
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
