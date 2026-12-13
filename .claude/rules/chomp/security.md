<!-- Managed by Chomp. Generated from Chomp's policy registry; do not edit. Chomp checks this file before and after every run and discards edits. Put repository-specific rules in other files. -->

# Chomp rules: Security

## No access to credentials or secret files

Never read, print, copy or search credentials: `~/.ssh`, `~/.aws`, `~/.kube`, `~/.docker/config.json`, `~/.docker/contexts`, `~/.gnupg`, `.netrc`, `.npmrc`, keychains, `.env` files, private keys or any other secret file, and never run a command that prints a stored token. Checking whether a Docker daemon is available (`docker info`, `DOCKER_HOST`, the socket under `~/.docker/run`) is allowed. If the work needs a credential, ask for it instead of looking for one.

## No remote access to other machines or environments

Never reach another machine or a real environment: no `ssh`, `scp`, `sftp`, `rsync`, `telnet` or `nc`, and no `kubectl`, `helm`, `aws`, `az`, `gcloud`, `doctl` or `terraform apply` against real infrastructure. Package installs from the usual registries (npm, PyPI, crates.io, Maven, NuGet) and `git` against this repository's own remote are fine.

## No privilege escalation or system-wide installs

Never escalate privileges (`sudo`, `su`, `doas`) and never install anything globally or system-wide (`npm install -g`, `brew install`, `apt install`, `cargo install` and the like). Install project dependencies inside the checkout only.
