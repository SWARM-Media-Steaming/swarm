"""Measure how long the public STUN service is unreachable during a rollout.

`watch` polls /health and /api/v1/demo until the stop file appears, then writes
the longest gap between good answers. `report` stops it, adds the result to the
run summary and fails when the gap is over the limit.
"""

import argparse
import concurrent.futures
import json
import os
import pathlib
import sys
import threading
import time
import urllib.request

PATHS = ("/health", "/api/v1/demo")


def answer(base, path):
    """True for a good answer, False for a demo that is switched off, else None."""
    try:
        with urllib.request.urlopen(base + path, timeout=3) as response:
            body = response.read(1024)
        if path == "/health":
            return True if body == b"ok" else None
        available = json.loads(body)["available"]
        return available if isinstance(available, bool) else None
    except Exception:  # any failure to get a good answer is downtime
        return None


def before_rollout(base, path, interval, demo, settle):
    """The best answer within `settle` seconds, so one failed answer does not
    decide what is measured. None means the path was already down."""
    deadline = time.monotonic() + settle
    best = None
    while True:
        current = answer(base, path)
        if current or (current is False and not demo):
            return current
        best = best if current is None else current
        if time.monotonic() >= deadline:
            return best
        time.sleep(interval)


def watch(base, state, interval, demo, settle):
    stop = state / "stop"
    with concurrent.futures.ThreadPoolExecutor() as pool:
        before = dict(zip(PATHS, pool.map(lambda path: before_rollout(base, path, interval, demo, settle), PATHS)))
    # This run cannot take down what was already down: such a path stays None.
    longest = {path: None if first is None else 0.0 for path, first in before.items()}

    def poll(path):
        # Likewise, a demo that was already off only has to keep answering.
        need_available = demo and before[path]
        good = time.monotonic()
        while True:
            stopping = stop.exists()
            current = answer(base, path)
            ok = current is True or (current is False and not need_available)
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

    threads = [threading.Thread(target=poll, args=(path,)) for path in PATHS if longest[path] is not None]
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
    gaps = json.loads(result_file.read_text())["gaps"]
    measured = [gap for gap in gaps.values() if gap is not None]
    longest = max(measured, default=0.0)
    if measured:
        lines = [f"Longest gap during the rollout: {longest:.1f} s (limit {limit:g} s)."]
    else:
        lines = ["Availability during the rollout was not measured."]
    for path, gap in gaps.items():
        if gap is None:
            lines.append(f"- `{path}`: not measured, it was already down before the rollout")
            print(f"::warning::{path} was already down before the rollout, so its gap was not measured.")
        else:
            lines.append(f"- `{path}`: {gap:.1f} s")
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
    # Shorter than the workflow's wait for the first answers.
    parser.add_argument("--settle", type=float, default=10.0, help="seconds to wait for a good first answer")
    parser.add_argument("--limit", type=float, default=10.0)
    args = parser.parse_args()
    if args.command == "watch":
        args.state.mkdir(parents=True, exist_ok=True)
        watch(args.base_url, args.state, args.interval, args.demo, args.settle)
    else:
        sys.exit(report(args.state, args.limit, os.environ.get("GITHUB_STEP_SUMMARY")))


if __name__ == "__main__":
    main()
