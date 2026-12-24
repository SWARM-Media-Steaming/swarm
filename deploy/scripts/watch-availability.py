"""Measure how long the public STUN service is unreachable during a rollout.

`watch` polls /health and /api/v1/demo until the stop file appears, then writes
the longest gap between good answers. `report` stops it, adds the result to the
run summary and fails when the gap is over the limit.
"""

import argparse
import json
import os
import pathlib
import sys
import threading
import time
import urllib.request

PATHS = ("/health", "/api/v1/demo")


def check(base, path, need_demo):
    """True when the answer is what a TV needs."""
    try:
        with urllib.request.urlopen(base + path, timeout=3) as response:
            body = response.read(1024)
        if path == "/health":
            return body == b"ok"
        available = json.loads(body)["available"]
        return available is True if need_demo else isinstance(available, bool)
    except Exception:  # any failure to get a good answer is downtime
        return False


def watch(base, state, interval, demo):
    stop = state / "stop"
    # A demo that is already unavailable cannot be made unavailable by this run.
    need_demo = demo and check(base, "/api/v1/demo", True)
    if not all(check(base, path, need_demo) for path in PATHS):
        (state / "result.json").write_text(json.dumps({"skipped": "not reachable before the rollout"}))
        return
    longest = dict.fromkeys(PATHS, 0.0)

    def poll(path):
        good = time.monotonic()
        while True:
            stopping = stop.exists()
            ok = check(base, path, need_demo)
            now = time.monotonic()
            # Good answers are one interval apart, so that much is not a gap.
            # An outage that never ends counts up to the last poll.
            if ok or stopping:
                longest[path] = max(longest[path], now - good - interval)
            if ok:
                good = now
            if stopping:
                return
            time.sleep(interval)

    threads = [threading.Thread(target=poll, args=(path,)) for path in PATHS]
    for thread in threads:
        thread.start()
    (state / "ready").touch()
    for thread in threads:
        thread.join()
    partial = state / "result.tmp"
    partial.write_text(json.dumps({"gaps": longest}))
    partial.replace(state / "result.json")


def report(state, limit, summary):
    (state / "stop").touch()
    deadline = time.monotonic() + 30
    result_file = state / "result.json"
    while not result_file.exists() and time.monotonic() < deadline:
        time.sleep(0.2)
    if not result_file.exists():
        print("::error::The availability monitor produced no result.")
        return 1
    result = json.loads(result_file.read_text())
    if "skipped" in result:
        longest = 0.0
        lines = [f"Availability during the rollout: not measured, {result['skipped']}."]
    else:
        longest = max(result["gaps"].values())
        lines = [f"Longest gap during the rollout: {longest:.1f} s (limit {limit:g} s)."]
        lines += [f"- `{path}`: {gap:.1f} s" for path, gap in result["gaps"].items()]
    text = "\n".join(lines) + "\n"
    print(text, end="")
    if summary:
        with open(summary, "a", encoding="utf-8") as file:
            file.write("\n" + text)
    if longest > limit:
        print(f"::error::The STUN service was unavailable for {longest:.1f} s during the rollout.")
        return 1
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["watch", "report"])
    parser.add_argument("state", type=pathlib.Path, help="directory shared by watch and report")
    parser.add_argument("--base-url", help="such as https://stun.example.com")
    parser.add_argument("--demo", action="store_true", help="require the demo to stay available")
    parser.add_argument("--interval", type=float, default=1.0)
    parser.add_argument("--limit", type=float, default=10.0)
    args = parser.parse_args()
    if args.command == "watch":
        args.state.mkdir(parents=True, exist_ok=True)
        watch(args.base_url, args.state, args.interval, args.demo)
    else:
        sys.exit(report(args.state, args.limit, os.environ.get("GITHUB_STEP_SUMMARY")))


if __name__ == "__main__":
    main()
