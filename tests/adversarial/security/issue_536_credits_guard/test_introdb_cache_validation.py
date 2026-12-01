#!/usr/bin/env python3
"""Regression for refresh eligibility of a stale credits marker with no start."""

import json
import re
import sqlite3
import unittest
from pathlib import Path


STORE = Path(__file__).resolve().parents[4] / "crates/swarm-media/src/store.rs"
DURATION_MS = 3_120_000
REFRESH_CUTOFF = 3_000_000_000


def introdb_due_predicate():
    source = STORE.read_text(encoding="utf-8")
    literal = re.search(r'const INTRODB_DUE_SQL: &str = ("(?:\\.|[^"\\])*");', source, re.S)
    if literal is None:
        raise AssertionError("Could not locate the production IntroDB refresh predicate")
    return json.loads(re.sub(r"\\\n[ \t]*", "", literal[1]))


class IntroDbRefreshEligibility(unittest.TestCase):
    def test_stale_credits_entry_without_a_start_is_due(self):
        # "`incomplete_scrape()` also selects episodes/movies whose cached
        # result has no usable credits marker (empty, or credits missing)
        # and was last checked more than ~30 days ago, and the 456
        # never-looked-up entries once they have a TMDb match."
        incomplete_marker = json.dumps([{"kind": "credits"}])
        open_ended_marker = json.dumps([{"kind": "credits", "start_ms": 2_902_042}])
        rows = [
            ("stale-empty", "[]", REFRESH_CUTOFF - 1),
            ("fresh-empty", "[]", REFRESH_CUTOFF + 1),
            ("stale-open-ended", open_ended_marker, REFRESH_CUTOFF - 1),
            ("stale-without-start", incomplete_marker, REFRESH_CUTOFF - 1),
        ]

        predicate = introdb_due_predicate()
        with sqlite3.connect(":memory:") as connection:
            connection.execute(
                "CREATE TABLE library_entries (entry_key TEXT, kind TEXT, tmdb_id INTEGER, "
                "scraped_title TEXT, skip_segments_json TEXT, introdb_checked_at_ms INTEGER, "
                "duration_secs REAL)"
            )
            connection.executemany(
                "INSERT INTO library_entries VALUES (?, 'episode', 1, 'Fixture Show', ?, ?, ?)",
                ((*row, DURATION_MS / 1_000) for row in rows),
            )
            selected = {
                row[0]
                for row in connection.execute(
                    f"SELECT entry_key FROM library_entries WHERE {predicate}",
                    (REFRESH_CUTOFF,),
                )
            }

        self.assertEqual(selected, {"stale-empty", "stale-without-start"})


if __name__ == "__main__":
    unittest.main()
