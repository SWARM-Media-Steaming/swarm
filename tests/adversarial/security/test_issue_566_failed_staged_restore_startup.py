#!/usr/bin/env python3
"""Issue #566 (Backup & Import), security: a failed staged restore must not
brick the server on next launch.

Quoted requirement: "A wrong password or tampered archive leaves the target
untouched." A staged import that passes authentication but then fails
verification (damaged download, disk-full mid-unpack, internally
inconsistent archive) must leave the target — including its ability to
start — untouched.

`stage_restore` in `apps/server/src/backup.rs` creates the persistent
`<data>.restore-pending` dir BEFORE unpacking and checksum-verifying, and
no failure path removes it. `AppState::core` in `apps/server/src/gui.rs`
then treats any `from_pending`/`apply_staged_restore` error as fatal
(`?`), so every later launch fails while the stale pending dir sits
there; recovery needs manually deleting an undocumented sibling
directory. A normal user flow — correct password, corrupt multi-GB
archive, core running — permanently bricks startup. Stale residue can
also come from paths no staging fix can cover (kill -9 mid-stage, older
builds), so the required contract is on the startup half.

This is a source-contract test (same technique as the other
`tests/adversarial/test_*.py` suites). It fails while the startup block
propagates a bad-pending error fatally instead of quarantining (removing
aside) the invalid pending dir and continuing to boot (a complementary
staging-side cleanup is welcome but does not substitute: residue has
sources outside `stage_restore`).
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
GUI_RS = ROOT / "apps/server/src/gui.rs"


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def pending_block() -> str:
    """The startup block between staging (`pending_dir`) and the retired
    check — exactly the code that decides whether a bad pending dir is
    fatal."""
    text = GUI_RS.read_text()
    start = text.find("let pending = ")
    if start == -1 or "pending_dir(&dir)" not in text[start : start + 200]:
        fail("core() pending-restore block not found in apps/server/src/gui.rs")
    end = text.find("retired_marker", start)
    if end == -1 or end - start > 4000:
        fail("core() pending-restore block looks truncated")
    return text[start:end]


def statement_containing(block: str, token: str) -> str:
    idx = block.find(token)
    if idx == -1:
        return ""
    semi = block.find(";", idx)
    return block[idx : semi + 1 if semi != -1 else len(block)]


def startup_tolerates_bad_pending() -> bool:
    block = pending_block()
    fp = statement_containing(block, "from_pending")
    apply = statement_containing(block, "apply_staged_restore")
    if not fp or not apply:
        fail("core() pending-restore block looks truncated")
    fatal = ("?" in fp) or ("?" in apply)
    # An error-branch quarantine (inspect_err/or_else/if-Err that removes
    # or renames the bad pending dir aside) also satisfies the contract
    # even if a `?` follows the cleanup.
    rescued = ("inspect_err" in block or "or_else" in block) and (
        "remove_dir_all" in block or "rename" in block
    )
    return (not fatal) or rescued


def main() -> None:
    print("Testing issue #566: failed staged restore cannot brick startup...")
    if not startup_tolerates_bad_pending():
        fail(
            "a failed staged restore bricks the next launch: stage_restore "
            "creates <data>.restore-pending before verification with no "
            "failure-path cleanup, and AppState::core propagates "
            "from_pending/apply_staged_restore errors with `?`, so the "
            "server refuses to start until the stale pending dir is "
            "manually deleted. Quoted requirement: 'A wrong password or "
            "tampered archive leaves the target untouched.'"
        )
    print("OK startup quarantines invalid pending instead of refusing boot")
    print("PASS: issue #566 failed staged restore cannot brick startup")


if __name__ == "__main__":
    main()
