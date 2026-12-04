#!/usr/bin/env python3
"""Issue #566 (Backup & Import): the import flow must warn when the backup's
maker version differs from the running server.

Quoted requirement: "Version policy: allow importing a backup from any
version. Show a warning when the version that made it differs from the
current one."

Two surfaces carry that warning, and both are broken:

1. Pre-import (Unlock step): `inspectBackupBtn` in details.js gates the
   `#importVersionWarning` notice on `manifest.format_version !== 1` instead
   of comparing `manifest.server_version` to the running app version. A
   backup made by an older server (same archive format v1) therefore shows NO
   warning before the user confirms the destructive import.

2. Post-import: `backup_restore`'s `version_warning` is only toasted in the
   `else` branch taken when every remapped root is reachable. If any root is
   missing, the missing-roots toast replaces it and the version warning is
   silently swallowed.

This test inspects the shipped UI source (the same technique as the other
`tests/adversarial/test_*.py` source-contract suites) and fails while either
surface keys the warning off anything but a maker-vs-current server-version
comparison.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DETAILS_JS = ROOT / "apps/server/ui/details.js"


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def inspect_block() -> str:
    text = DETAILS_JS.read_text()
    start = text.find("inspectBackupBtn")
    end = text.find("confirmImportBtn", start)
    if start == -1 or end == -1 or end <= start:
        fail("could not locate the inspect/import handlers in details.js")
    return text[start:end]


def confirm_block() -> str:
    text = DETAILS_JS.read_text()
    start = text.find("confirmImportBtn")
    if start == -1:
        fail("could not locate the confirmImportBtn handler in details.js")
    return text[start:]


def assert_preimport_warning_keys_off_server_version() -> None:
    """The Unlock-time warning must compare maker server_version to current.

    Quoted requirement: "Show a warning when the version that made it differs
    from the current one."
    """
    block = inspect_block()
    anchor = block.find("importVersionWarning")
    if anchor == -1:
        fail("no importVersionWarning notice in the Unlock (inspect) handler")
    tail = block[anchor:]
    match = re.match(r"\s*\.?\s*if\s*\(", tail) or re.search(
        r"if\s*\(", tail
    )
    if match is None:
        fail("no warning guard found in the Unlock (inspect) handler")
    cond_open = match.end()
    depth = 1
    pos = cond_open
    while pos < len(tail) and depth > 0:
        if tail[pos] == "(":
            depth += 1
        elif tail[pos] == ")":
            depth -= 1
        pos += 1
    if depth != 0:
        fail("could not parse the warning guard in details.js")
    cond = tail[cond_open : pos - 1]
    # The archive-format check is legitimate on its own, but it must not be
    # the thing deciding a *version* warning: strip format_version clauses
    # and require a server_version inequality against the running version.
    without_format = re.sub(
        r"[\w.]+\.format_version\s*!==?\s*[^&|)]+", "", cond
    )
    if "server_version" not in without_format or not re.search(
        r"server_version\s*!==?", without_format
    ):
        fail(
            "Unlock-time warning is not keyed off a maker-vs-current "
            f"server_version comparison (guard is: {cond.strip()})"
        )


def assert_postimport_warning_survives_missing_roots() -> None:
    """The post-import version warning must also surface when roots miss.

    Quoted requirement: "Show a warning when the version that made it differs
    from the current one." Currently `result.version_warning` is toasted only
    in the `else` branch taken when zero roots are missing, so an import with
    an unreachable root never shows it.
    """
    block = confirm_block()
    if "version_warning" not in block:
        fail("confirm handler never surfaces result.version_warning")
    # The missing-roots branch must not be the only outcome: version_warning
    # has to be reachable when missing.length > 0 too (shown alongside, or
    # hoisted above the branch) — not locked inside the all-reachable else.
    missing_branch = re.search(
        r"missing\.length\s*>\s*0(.*)", block, re.DOTALL
    )
    if missing_branch is None:
        fail("confirm handler has no missing-roots branch to check against")
    tail = missing_branch.group(1)
    # Find the toast in the missing branch: it ends at the first `} else {`
    # closing that branch. version_warning must appear before that close or
    # anywhere outside the if/else chain.
    else_close = tail.find("} else {")
    in_missing_branch = tail[:else_close] if else_close != -1 else tail
    chain_end = tail.find("await refreshMediaRoots")
    after_chain = tail[chain_end:] if chain_end != -1 else ""
    if "version_warning" not in in_missing_branch and (
        "version_warning" not in after_chain
    ):
        fail(
            "version_warning is only toasted when every root is reachable; "
            "it is swallowed whenever a media root is missing"
        )


def main() -> None:
    print("Testing issue #566: import warns on maker-version mismatch...")
    assert_preimport_warning_keys_off_server_version()
    print("PASS: Unlock-time warning compares maker server_version")
    assert_postimport_warning_survives_missing_roots()
    print("PASS: post-import warning survives missing roots")
    print("PASS: issue #566 import version warning")


if __name__ == "__main__":
    main()
