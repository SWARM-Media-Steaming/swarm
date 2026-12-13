"""Render the private GHCR pull secret or a revision-pinned Argo CD application."""

import argparse
import base64
import json
import os


def registry_secret():
    credentials = f"{os.environ['GHCR_PULL_USERNAME']}:{os.environ['GHCR_PULL_TOKEN']}"
    config = {"auths": {"ghcr.io": {"auth": base64.b64encode(credentials.encode()).decode()}}}
    return {
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": "ghcr-pull", "namespace": "swarm"},
        "type": "kubernetes.io/dockerconfigjson",
        "data": {".dockerconfigjson": base64.b64encode(json.dumps(config).encode()).decode()},
    }


def application(target):
    landing = target == "landing"
    name = "swarm-landing" if landing else "swarm-stun"
    chart = "deploy/landing/chart" if landing else "deploy/stun-server/chart"
    env_prefix = "SWARM_LANDING" if landing else "SWARM_STUN"
    values = {
        "image": os.environ[f"{env_prefix}_IMAGE"],
        "host": os.environ[f"{env_prefix}_HOST"],
    }
    if not landing:
        values["platform"] = {"enabled": os.environ.get("SWARM_POSTGRES_ENABLED") == "true"}
        # Optional repository variables. Unset or empty leaves the demo off
        # (and the member cap at the service default).
        demo = {
            key: os.environ.get(variable, "").strip()
            for key, variable in (("swarmId", "SWARM_DEMO_SWARM_ID"), ("maxMembers", "SWARM_DEMO_MAX_MEMBERS"))
        }
        values["demo"] = {key: value for key, value in demo.items() if value}
    return {
        "apiVersion": "argoproj.io/v1alpha1",
        "kind": "Application",
        "metadata": {"name": name, "namespace": "argocd"},
        "spec": {
            "project": "default",
            "source": {
                "repoURL": f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}.git",
                "targetRevision": os.environ["GITHUB_SHA"],
                "path": chart,
                "helm": {
                    "valuesObject": values,
                },
            },
            "destination": {
                "server": "https://kubernetes.default.svc",
                "namespace": "swarm",
            },
            "syncPolicy": {"automated": {"prune": True, "selfHeal": True}},
        },
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("resource", choices=["registry-secret", "stun", "landing"])
    args = parser.parse_args()
    print(json.dumps(registry_secret() if args.resource == "registry-secret" else application(args.resource)))
