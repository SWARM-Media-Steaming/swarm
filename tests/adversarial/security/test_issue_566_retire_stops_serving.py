#!/usr/bin/env python3
"""Issue #566 (Backup & Import), security: retiring must actually stop the
old server from serving the same identity.

Quoted requirement: "Offer to retire the old server ... It stops the
server core and turns off auto-start, so two machines never run the same
identity against STUN."

`backup_retire` in `apps/server/src/gui.rs` only drops the STUN link
(best-effort, error ignored), deletes the keyring/fallback secrets
(best-effort) and writes a `retired` marker that is checked on the NEXT
core start. The already-running core keeps serving LAN clients (QUIC peer
transport plus HTTP/Roku, same device-cert/key, same paired-device rows)
until the user manually quits — the toast even admits it ("Quit the app
to finish"). If the new machine is brought up first, both machines serve
the same identity concurrently: paired TVs/Roku flap between them and
library writes diverge.

This is a source-contract test (same technique as the other
`tests/adversarial/test_*.py` suites): it extracts the real
`backup_retire` handler and fails while the handler can return with the
running core still serving — i.e. while it performs no termination or
identity-destruction action. Any of these enforcements passes:
stopping/quitting/restarting the app or core
(`app.exit`, `process::exit`, `restart`, `shutdown`, `stop`, `abort`,
taking the core out of `state`), or destroying the QUIC identity files so
the install cannot serve as the same server even if restarted.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
GUI_RS = ROOT / "apps/server/src/gui.rs"

# Termination / core-stop / identity-destruction primitives. Any correct
# fix ("stop the server core") introduces at least one of these into the
# handler; the list is deliberately broad across equivalent enforcements.
ACCEPTED = [
    "app.exit",
    "process::exit",
    "exit(",
    "restart(",
    "shutdown",
    "stop(",
    "take()",
    "abort(",
    "device-key",
    "device-cert",
]


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def handler_body() -> str:
    text = GUI_RS.read_text()
    start = text.find("async fn backup_retire")
    if start == -1:
        fail("backup_retire handler not found in apps/server/src/gui.rs")
    # The handler is the last command before `EntrySummary`; end at the
    # next top-level item (attribute, fn, struct, ...).
    tail = text[start:]
    end = re.search(r"\n(#\[|async fn |fn |struct |enum |impl )", tail[1:])
    body = tail[: end.start() + 1] if end else tail
    # Drop full-line comments so doc prose ("stops ...") cannot satisfy code.
    code = "\n".join(
        line for line in body.splitlines() if not line.strip().startswith("//")
    )
    if "retire_server" not in code:
        fail("extracted backup_retire body looks truncated")
    return code


def main() -> None:
    print("Testing issue #566: retire stops the serving core...")
    code = handler_body()
    if not any(token in code for token in ACCEPTED):
        fail(
            "backup_retire never stops the running core: it forgets the "
            "swarm link, deletes secrets and writes a `retired` marker, but "
            "the already-initialized ServerCore keeps serving LAN clients "
            "with the same QUIC identity until the user manually quits, so "
            "two machines can run the same identity concurrently. "
            'Quoted requirement: "It stops the server core ..., so two '
            'machines never run the same identity against STUN."'
        )
    print("OK backup_retire terminates serving (or destroys the identity)")
    print("PASS: issue #566 retire stops the serving core")


if __name__ == "__main__":
    main()
