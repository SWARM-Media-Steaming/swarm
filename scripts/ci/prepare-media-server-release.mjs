import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const [directory, version] = process.argv.slice(2);
const release = JSON.parse(await readFile(join(directory, "release.json"), "utf8"));
const tag = `server-v${version}`;
if (!release.draft || release.tag_name !== tag) {
  throw new Error(`Expected a draft release for ${tag}`);
}

function requireAsset(suffix) {
  const matches = release.assets.filter(asset => asset.name.endsWith(suffix));
  if (matches.length !== 1 || matches[0].state !== "uploaded" || matches[0].size <= 0) {
    throw new Error(`Expected one complete release asset ending in ${suffix}`);
  }
  return matches[0];
}

requireAsset("_aarch64.dmg");
requireAsset("_x64.dmg");

// Keep the preferred default and installer-specific entries for existing
// installations. For example, a Debian installation updates with a .deb.
const bundles = [
  ["darwin-aarch64", "app", "_aarch64.app.tar.gz", true],
  ["darwin-x86_64", "app", "_x64.app.tar.gz", true],
  ["linux-x86_64", "appimage", "_amd64.AppImage", true],
  ["linux-x86_64", "deb", "_amd64.deb"],
  ["linux-x86_64", "rpm", ".x86_64.rpm"],
  ["windows-x86_64", "msi", "_x64_en-US.msi", true],
  ["windows-x86_64", "nsis", "_x64-setup.exe"],
];

const platforms = {};
for (const [platform, installer, suffix, preferred] of bundles) {
  const asset = requireAsset(suffix);
  const signatureAsset = requireAsset(`${asset.name}.sig`);
  const signature = (await readFile(join(directory, signatureAsset.name), "utf8")).trim();
  if (!signature) throw new Error(`Empty updater signature for ${asset.name}`);
  // GitHub can expose asset URLs with temporary tags while a release is a draft.
  const url = asset.browser_download_url.replace(
    /\/download\/untagged-[^/]+\//,
    `/download/${encodeURIComponent(tag)}/`,
  );
  platforms[`${platform}-${installer}`] = { signature, url };
  if (preferred) platforms[platform] = { signature, url };
}

const manifest = { version, notes: release.body, pub_date: new Date().toISOString(), platforms };
await writeFile(join(directory, "latest.json"), JSON.stringify(manifest, null, 2) + "\n");
