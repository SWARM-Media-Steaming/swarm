#!/usr/bin/env python3
"""Adversarial UAT for Issue #527: Recently Added rows must join the
initial-focus order, not just the visual row order.

Issue #527 requires ("Row order: Continue Watching -> Watchlist ->
Recently Added -> Top Rated -> genre shelves") and ("Selecting any tab
(Movies / Shows / Music), or opening the catalog, shows the page from the
top: category row, then Continue Watching (if any), then Watchlist (if
any), then the remaining shelves").

CatalogScreen's DOWN-from-top-bar path (`navigateToFirstCatalogEntry`)
scrolls to `headerCount` -- the first content row, which is Recently
Added whenever quick-access rows are absent and the server sends
date-added -- and then hands focus to `catalogEntryFocusRequester`.
`firstSection` decides which row owns that requester (and which row is
the initial `isDefaultFocusRow`). If `firstSection` never names the
recent lists and the Recently Added rows hardcode
`isDefaultFocusRow = false` with no `firstCardFocusRequester`, initial
focus and first DOWN both skip the row sitting at the top of the
viewport and land on Top Rated instead -- the same "rows above the
viewport" shape this issue fixes for Continue Watching / Watchlist.

This suite asserts:
1. `firstSection` ranks the recent lists above the rating-sorted rows.
2. Every Recently Added item block derives `isDefaultFocusRow` from
   `firstSection` like its sibling rows (never hardcoded `false`).
3. Every Recently Added item block wires `firstCardFocusRequester` so
   DOWN-from-top-bar can land on it when it is the first content row.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CATALOG = ROOT / "clients/tv-android/app/src/main/kotlin/app/swarm/tv/app/ui/screens/CatalogScreen.kt"

RECENT_KEYS = ("recently-added-movies", "recently-added-shows", "recently-added-music")
RECENT_LISTS = ("recentMovies", "recentShows", "recentArtists")


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def first_section_body(source: str) -> str:
    match = re.search(r"val firstSection = when \{(?P<body>.*?)\n\s*\}", source, re.S)
    if not match:
        fail("CatalogScreen is missing the `val firstSection` when-expression")
    assert match is not None
    return match.group("body")


def recent_block(source: str, key: str) -> str:
    anchor = f'item(key = "{key}")'
    at = source.find(anchor)
    if at == -1:
        fail(f"Recently Added block {key!r} is missing from the catalog LazyColumn")
    # The block opens with `if (<list>.isNotEmpty()) {` just before the item;
    # it ends where the next sibling `if (` / `items(` section starts.
    following = [source.find(p, at + len(anchor)) for p in ("\n                                    if (", "\n                                    items(")]
    following = [i for i in following if i != -1]
    end = min(following) if following else len(source)
    return source[at:end]


def main() -> None:
    source = CATALOG.read_text()

    body = first_section_body(source)
    for name in RECENT_LISTS:
        if name not in body:
            fail(
                f"`firstSection` never names {name}: with no Continue Watching / "
                "Watchlist rows, initial focus and DOWN-from-top-bar land on "
                '"Top Rated" while "Recently Added" sits above it. Issue #527 '
                "requires row order Continue Watching -> Watchlist -> "
                "Recently Added -> Top Rated."
            )
    print("ok firstSection ranks the Recently Added lists")

    for key in RECENT_KEYS:
        block = recent_block(source, key)
        if "firstSection" not in block:
            fail(
                f"{key} never consults `firstSection`: it hardcodes "
                "`isDefaultFocusRow = false`, so opening a tab whose first "
                "content row is Recently Added still focuses Top Rated. "
                "Issue #527 requires the page to show from the top: category "
                "row, Continue Watching, Watchlist, then the remaining shelves."
            )
        if "isDefaultFocusRow = false" in block:
            fail(
                f"{key} hardcodes `isDefaultFocusRow = false` instead of "
                "deriving it from `firstSection` like every sibling row."
            )
        if "firstCardFocusRequester" not in block:
            fail(
                f"{key} wires no `firstCardFocusRequester`: DOWN from the top "
                "bar scrolls to the first content row but focus cannot land "
                "there when it is Recently Added."
            )
    print("ok Recently Added rows join the initial-focus order")

    print("PASS: Issue #527 Recently Added initial-focus order")


if __name__ == "__main__":
    main()
