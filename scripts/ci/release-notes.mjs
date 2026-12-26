#!/usr/bin/env node
// Write the release notes for the commit being released, from git history.
//
// Lists every change since the previous release, grouped by the app it changed.
// Issue commits read "[claude] Title (#issue) (#pull request)", so the title is
// the commit subject without those marks, linked to the issue. A push whose
// release failed is picked up by the next one, because the range starts at the
// last published tag (drafts have no tag).
//
//   node scripts/ci/release-notes.mjs --channel stable --server true

import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const SECTIONS = [
  ["Server", /^server:/i, /^(apps\/server|crates\/swarm-(core|media|p2p|stun-client|connect))\//],
  ["Fire TV", /^fire tv:/i, /^clients\/tv-android\//],
  ["Roku", /^roku:/i, /^clients\/tv-roku\//],
];
const ABOUT_TESTS = /\btests\b/i;
const NOT_SHIPPED = /(^|\/)(tests?|testDebug|gui_tests)\/|\.md$/;

function git(repo, ...args) {
  return execFileSync("git", ["-C", repo, ...args], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();
}

function previousTag(repo, ref, channel) {
  const args = ["describe", "--tags", "--abbrev=0", "--match", "server-v*", "--match", "apps-v*"];
  if (channel !== "beta") args.push("--exclude", "*-beta*");
  try {
    return git(repo, ...args, `${ref}^`);
  } catch {
    return null;
  }
}

function parseSubject(subject) {
  const numbers = [];
  let title = subject.replace(/^\[[\w-]+\]\s*/, "");
  for (let match; (match = /\s*\(#(\d+)\)$/.exec(title)); title = title.slice(0, match.index)) {
    numbers.unshift(match[1]);
  }
  return { title, number: numbers[0] };
}

function sectionsFor(title, files) {
  if (ABOUT_TESTS.test(title)) return ["Other"];
  const named = SECTIONS.find(([, prefix]) => prefix.test(title));
  if (named) return [named[0]];
  const shipped = files.filter((file) => !NOT_SHIPPED.test(file));
  const touched = SECTIONS.filter(([, , path]) => shipped.some((file) => path.test(file)));
  return touched.length ? touched.map(([name]) => name) : ["Other"];
}

export function releaseNotes({ repo = ".", ref = "HEAD", channel = "stable", server = true, url } = {}) {
  const previous = previousTag(repo, ref, channel);
  const range = previous ? [`${previous}..${ref}`] : ["-1", ref];
  const log = git(repo, "log", "--no-merges", "--reverse", "--name-only", "--format=%x1e%s", ...range);
  const sections = new Map([...SECTIONS.map(([name]) => name), "Other"].map((name) => [name, new Map()]));
  for (const record of log.split("\x1e").slice(1)) {
    const [subject, ...files] = record.split("\n").filter(Boolean);
    const { title, number } = parseSubject(subject);
    // An @ in a release body would notify whoever has that login.
    const text = title.replace(/@(?=\w)/g, "@\u200b");
    const link = number ? ` ([#${number}](${url}/issues/${number}))` : "";
    for (const name of sectionsFor(title, files)) {
      if (!sections.get(name).has(title)) sections.get(name).set(title, { text, number, link });
    }
  }

  // SWARM Server shows only the first line in its update notice, so it names
  // changes to the apps, those made for an issue first.
  const changes = SECTIONS.flatMap(([name]) => [...sections.get(name).values()]);
  const ordered = [...changes.filter((item) => item.number), ...changes.filter((item) => !item.number)];
  const titles = [...new Set(ordered.map((item) => item.text))];
  const more = titles.length > 2 ? `; and ${titles.length - 2} more` : "";
  const lines = [titles.length ? `What's new: ${titles.slice(0, 2).join("; ")}${more}.` : "Maintenance release."];

  for (const [name, items] of sections) {
    if (!items.size) continue;
    lines.push("", `## ${name}`, "");
    for (const { text, link } of items.values()) lines.push(`- ${text}${link}`);
  }

  lines.push("", "## Downloads", "");
  if (server) {
    lines.push("- **SWARM Server:** Windows installer, Linux packages, and disk images for Apple Silicon and Intel Macs");
  } else {
    lines.push(`- **SWARM Server:** unchanged. Get it from the [latest server release](${url}/releases/latest)`);
  }
  if (channel !== "beta") {
    lines.push("- **Android phone or tablet:** the file ending in `_android.apk` (Android 8 or later)");
    lines.push("- **Fire TV:** the file ending in `_fire-tv.apk`, for every Fire TV");
    lines.push("- **Roku:** the file ending in `_roku.zip`, for a Roku in developer mode");
  }
  return `${lines.join("\n")}\n`;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  const option = (name, fallback) => (args.includes(name) ? args[args.indexOf(name) + 1] : fallback);
  process.stdout.write(
    releaseNotes({
      ref: option("--ref", "HEAD"),
      channel: option("--channel", "stable"),
      server: option("--server", "true") === "true",
      url: `https://github.com/${process.env.GITHUB_REPOSITORY || "SWARM-Media-Steaming/swarm"}`,
    }),
  );
}
