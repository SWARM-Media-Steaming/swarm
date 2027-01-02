"use strict";
// Regression suite for issue #906's documentation requirement:
// "Update the security table and the port paragraph in `platform-architecture.md`,
// `PROTOCOL.md`, the HTTP contract, Roku notes, feature inventory and parity
// checklist. Update user instructions and the Roku store review notes where they
// say home only."
//
// A doc that still tells a Roku owner the app reaches its server "only on the
// home network" sends them to re-pair or give up on a route the app now takes
// by itself, so every file the requirement names must state the away-from-home
// path and must not carry the stale home-only claims about Roku.
const assert = require("node:assert/strict");
const test = require("node:test");
const fs = require("node:fs");
const path = require("node:path");

const root = path.resolve(__dirname, "..", "..", "..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8");

// Every file the requirement names, with the marker that shows it documents the
// away-from-home path (#906).
const DOCUMENTS = [
    ["docs/reference/platform-architecture.md", "HTTPS port for Roku"],
    ["docs/PROTOCOL.md", "Roku: HTTPS instead of QUIC"],
    [".claude/skills/swarm-client-platform-knowledge/references/http-client-contract.md", "roku_url"],
    [".claude/skills/swarm-client-platform-knowledge/references/platform-notes/roku.md", "Away from home"],
    [".claude/skills/swarm-client-platform-knowledge/references/feature-inventory.md", "#906"],
    [".claude/skills/swarm-cross-client-parity/SKILL.md", "at home and away on every client"],
    ["deploy/landing/site/support/index.html", "away from home"],
    [".claude/rules/roku-store.md", "away from home"],
    ["assets/roku/listing.md", "Away from home"],
    ["clients/tv-roku/README.md", "or away"],
];

// Stale claims that a file the requirement names must not keep: each sentence
// told a Roku owner that the app only reaches its server at home, which #906
// made false.
const STALE = [
    [".claude/skills/swarm-client-platform-knowledge/references/feature-inventory.md",
        "it reaches a server only on the home network",
        "Roku takes service codes from anywhere and reaches its server away from home (#906)"],
    [".claude/skills/swarm-client-platform-knowledge/references/feature-inventory.md",
        "Roku never reads the SWARM roster today",
        "Roku reads the SWARM roster and shows the distinct failure messages (#906)"],
];

// "Update ... where they say home only."
test("no named document still tells a Roku owner it works at home only", () => {
    for (const [file, phrase, why] of STALE) {
        assert.ok(
            !read(file).includes(phrase),
            `${file} still says ${JSON.stringify(phrase)}; ${why}.`
        );
    }
});

// "Update the security table ... where they say home only" means each named
// document carries the away-from-home path, not just that the old sentence was
// deleted.
test("each named document states the away-from-home path", () => {
    for (const [file, marker] of DOCUMENTS) {
        assert.ok(read(file).includes(marker), `${file} does not document the away-from-home path (#906).`);
    }
});
