#!/usr/bin/env python3
"""Run a test command with SWARM_TEST_DATABASE_URL pointing at Postgres.

Keeps a URL the environment already provides (CI). Otherwise starts a
throwaway local Docker container and removes it when the command ends.

Usage: with_postgres.py COMMAND [ARG ...]
"""
import os
import subprocess
import sys
import time


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True, timeout=300).strip()


def main():
    command = sys.argv[1:]
    if not command:
        sys.exit(__doc__)
    if os.environ.get("SWARM_TEST_DATABASE_URL"):
        return subprocess.call(command)
    container = docker(
        "run", "-d", "--rm", "-e", "POSTGRES_PASSWORD=postgres", "-p", "127.0.0.1::5432", "postgres:16-alpine"
    )
    try:
        deadline = time.monotonic() + 60
        # Over TCP: the image's temporary bootstrap server only has a socket.
        while subprocess.call(
            ["docker", "exec", container, "pg_isready", "-h", "127.0.0.1", "-U", "postgres"],
            stdout=subprocess.DEVNULL,
        ):
            if time.monotonic() >= deadline:
                sys.exit("the throwaway Postgres container did not become ready")
            time.sleep(0.1)
        port = docker("port", container, "5432/tcp").splitlines()[0].rsplit(":", 1)[1]
        env = dict(os.environ, SWARM_TEST_DATABASE_URL=f"postgres://postgres:postgres@127.0.0.1:{port}/postgres")
        return subprocess.call(command, env=env)
    finally:
        docker("rm", "-f", container)


if __name__ == "__main__":
    sys.exit(main())
