"""Decide whether a deploy can keep the STUN image that is already running.

The image's inputs are whatever its Dockerfile copies from the repository. Each
published image carries a hash of them in a label. When the running image's
label matches this checkout, publishing a new image would only restart the
service. Anything that cannot be determined means "build".
"""

import argparse
import hashlib
import json
import re
import shlex
import subprocess
import sys

DOCKERFILE = "deploy/stun-server/Dockerfile"
LABEL = "tv.swarm-media.stun.inputs"
REFERENCE = re.compile(r"[a-z0-9._/-]+@sha256:[0-9a-f]{64}")


def run(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True, timeout=120).stdout


def copied_paths(dockerfile):
    """Repository paths the Dockerfile reads from the build context."""
    paths = []
    for line in dockerfile.replace("\\\n", " ").splitlines():
        words = line.split(None, 1)
        if not words or words[0].upper() not in ("COPY", "ADD"):
            continue
        arguments = shlex.split(words[1])
        if any(argument.startswith("--from=") for argument in arguments):
            continue
        sources = [argument for argument in arguments if not argument.startswith("--")][:-1]
        # Forms this parser does not follow must not silently narrow the inputs.
        if not sources or any(re.search(r"[*?\[$<]|://", source) for source in sources):
            raise ValueError(f"cannot determine the inputs of: {line}")
        paths += [source.rstrip("/") for source in sources]
    return paths


def inputs_hash():
    with open(DOCKERFILE, encoding="utf-8") as file:
        paths = copied_paths(file.read())
    with open(".dockerignore", encoding="utf-8") as file:
        skips_tests = "*/**/tests" in file.read().split()
    digest = hashlib.sha256()
    for path in [*paths, DOCKERFILE, ".dockerignore"]:
        entries = run("git", "ls-tree", "-r", "-z", "HEAD", "--", path).split("\0")
        if not any(entries):
            raise ValueError(f"the image input {path} is not in the repository")
        for entry in filter(None, entries):
            name = entry.split("\t", 1)[1]
            # .dockerignore keeps nested test directories out of the image.
            if skips_tests and "tests" in name.split("/")[1:-1]:
                continue
            digest.update(entry.encode() + b"\0")
    return digest.hexdigest()


def running_image():
    """The STUN image of a fully rolled out deployment, else an empty string."""
    deployment = json.loads(run("kubectl", "-n", "swarm", "get", "deployment", "swarm-stun", "-o", "json"))
    status = deployment.get("status", {})
    wanted = deployment["spec"].get("replicas", 1)
    settled = status.get("observedGeneration") == deployment["metadata"].get("generation") and all(
        status.get(key, 0) == wanted for key in ("replicas", "updatedReplicas", "availableReplicas")
    )
    if not settled:
        return ""
    containers = deployment["spec"]["template"]["spec"]["containers"]
    return next(container["image"] for container in containers if container["name"] == "stun")


def labels_of(image):
    """Labels of one image, or of each platform of a multi-platform one."""
    if isinstance(image, dict):
        if isinstance(image.get("config"), dict):
            yield image["config"].get("Labels") or {}
        else:
            for value in image.values():
                yield from labels_of(value)


def reusable(image_name, running):
    """`running` when it is our image and was built from these inputs."""
    if not REFERENCE.fullmatch(running) or running.partition("@")[0] != image_name:
        return ""
    image = json.loads(run("docker", "buildx", "imagetools", "inspect", running, "--format", "{{json .Image}}"))
    found = [labels.get(LABEL) for labels in labels_of(image)]
    current = inputs_hash()
    return running if found and all(value == current for value in found) else ""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("hash", help="print the hash of the image inputs")
    commands.add_parser("running", help="print the deployed image reference")
    reuse = commands.add_parser("reuse", help="print the running image if it can be kept")
    reuse.add_argument("--image-name", required=True)
    reuse.add_argument("--running", default="")
    args = parser.parse_args()

    if args.command == "hash":
        print(inputs_hash())
        return
    try:
        result = running_image() if args.command == "running" else reusable(args.image_name, args.running)
        # The result goes into a workflow output, so allow only an image reference.
        if not REFERENCE.fullmatch(result):
            result = ""
    except (OSError, ValueError, KeyError, TypeError, StopIteration, subprocess.SubprocessError) as error:
        print(f"Building a new image: {type(error).__name__}", file=sys.stderr)
        result = ""
    print(result)


if __name__ == "__main__":
    main()
