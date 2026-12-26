import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

import { releaseNotes } from "./release-notes.mjs";

const url = "https://example.invalid/repo";

function withRepo(body) {
  const repo = mkdtempSync(join(tmpdir(), "release-notes-"));
  const git = (...args) => execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  let counter = 0;
  const commit = (subject, ...files) => {
    counter += 1;
    for (const file of files) {
      mkdirSync(dirname(join(repo, file)), { recursive: true });
      writeFileSync(join(repo, file), String(counter));
    }
    git("add", "--all");
    git("commit", "-q", "-m", subject);
  };
  try {
    git("init", "-q", "-b", "main");
    git("config", "user.name", "test");
    git("config", "user.email", "test@example.invalid");
    return body({ repo, git, commit });
  } finally {
    rmSync(repo, { recursive: true, force: true });
  }
}

function section(notes, name) {
  const part = notes.split(/^## /m).find((text) => text.startsWith(`${name}\n`));
  return part ? part.split("\n").filter((line) => line.startsWith("- ")) : [];
}

test("changes are grouped by the app they changed and linked to their issue", () =>
  withRepo(({ repo, commit }) => {
    commit("before", "README.md");
    execFileSync("git", ["-C", repo, "tag", "server-v0.1.0"]);
    commit("[claude] Faster scans (#10) (#11)", "apps/server/src/scan.rs");
    commit("[claude] Roku: fix Back (#12) (#13)", "clients/tv-roku/src/a.bs", "apps/server/src/b.rs");
    commit("Shared wire change", "crates/swarm-core/src/peer.rs", "clients/tv-android/app/src/main/A.kt");
    commit("Steadier tests for @someone", "apps/server/src/scan.rs");
    const notes = releaseNotes({ repo, url });
    assert.deepEqual(section(notes, "Server"), [`- Faster scans ([#10](${url}/issues/10))`, "- Shared wire change"]);
    assert.deepEqual(section(notes, "Fire TV"), ["- Shared wire change"]);
    assert.deepEqual(section(notes, "Roku"), [`- Roku: fix Back ([#12](${url}/issues/12))`]);
    assert.deepEqual(section(notes, "Other"), ["- Steadier tests for @\u200bsomeone"]);
    assert.equal(notes.split("\n")[0], "What's new: Faster scans; Roku: fix Back; and 1 more.");
  }));

test("the range starts at the last release of the channel", () =>
  withRepo(({ repo, git, commit }) => {
    commit("first", "a");
    git("tag", "server-v0.1.0");
    commit("second", "b");
    git("tag", "apps-v0.1.1");
    commit("third", "c");
    git("tag", "server-v0.1.2-beta.4");
    commit("fourth", "d");
    // A rerun must not start from the tag it is publishing.
    git("tag", "server-v0.1.3");
    const notes = releaseNotes({ repo, url });
    assert.deepEqual(section(notes, "Other"), ["- third", "- fourth"]);
    assert.equal(notes.split("\n")[0], "Maintenance release.");
    assert.deepEqual(section(releaseNotes({ repo, url, channel: "beta" }), "Other"), ["- fourth"]);
  }));

test("the downloads say which file is for which device", () =>
  withRepo(({ repo, commit }) => {
    commit("first", "a");
    const files = (options) => releaseNotes({ repo, url, ...options }).match(/_[\w-]+\.(apk|zip)/g);
    for (const [label, options, expected] of [
      ["server release", { server: true }, ["_android.apk", "_fire-tv.apk", "_roku.zip"]],
      ["apps only", { server: false }, ["_android.apk", "_fire-tv.apk", "_roku.zip"]],
      ["beta has no apps", { channel: "beta" }, null],
    ]) {
      assert.deepEqual(files(options), expected, label);
    }
  }));
