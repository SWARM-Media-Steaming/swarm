"use strict";

const project = "SWARM-Media-Steaming/swarm";
const releasePage = `https://github.com/${project}/releases/`;
const downloads = document.querySelector("#downloads");
const primary = document.querySelector("#hero-download");
const note = document.querySelector("#hero-note");
const packageRules = {
  "mac-arm": /_aarch64\.dmg$/i,
  "mac-intel": /_x64\.dmg$/i,
  "win-exe": /_x64-setup\.exe$/i,
  "win-msi": /_x64(?:_[^.]+)?\.msi$/i,
  "linux-deb": /_amd64\.deb$/i,
  "linux-app": /_amd64\.appimage$/i,
  "linux-rpm": /\.x86_64\.rpm$/i,
};

function recommendedDownload() {
  const { userAgent, userAgentData, platform, maxTouchPoints } = navigator;
  const system = userAgentData?.platform || platform || userAgent;
  if (
    /Android|CrOS|iPhone|iPad|iPod/i.test(userAgent) ||
    (/Mac/i.test(system) && maxTouchPoints > 1)
  ) {
    return null;
  }
  if (/Win/i.test(system))
    return {
      os: "windows",
      name: "Windows",
      package: "win-exe",
      note: "Windows 11 · x64",
    };
  if (/Mac/i.test(system))
    return {
      os: "macos",
      name: "macOS",
      note: "Choose Apple silicon or Intel below",
    };
  if (/Linux/i.test(system))
    return {
      os: "linux",
      name: "Linux",
      package: "linux-app",
      note: "Linux · x64 AppImage",
    };
  return null;
}

const recommendation = recommendedDownload();

function showRecommendedDownload() {
  if (!recommendation) return;
  const { os, name, package: key, note: detail } = recommendation;
  document.getElementById(os).dataset.recommended = "true";
  primary.textContent = `Download for ${name}`;
  primary.href = key
    ? downloads.querySelector(`[data-package="${key}"]`).href
    : `#${os}`;
  note.textContent = detail;
}

async function loadRelease() {
  try {
    const response = await fetch(
      `https://api.github.com/repos/${project}/releases?per_page=20`,
      {
        headers: { Accept: "application/vnd.github+json" },
      },
    );
    if (!response.ok) return;
    const releases = await response.json();
    if (!Array.isArray(releases)) return;
    for (const release of releases) {
      if (
        release.draft ||
        release.prerelease ||
        !/^server-v[\d.]+$/.test(release.tag_name)
      )
        continue;
      const prefix =
        `${releasePage}download/${release.tag_name}/`.toLowerCase();
      const packages = Object.entries(packageRules).map(([key, pattern]) => [
        key,
        release.assets?.find(
          (asset) =>
            pattern.test(asset.name) &&
            asset.browser_download_url?.toLowerCase().startsWith(prefix),
        ),
      ]);
      if (packages.some(([, asset]) => !asset)) continue;
      for (const [key, asset] of packages) {
        downloads.querySelector(`[data-package="${key}"]`).href =
          asset.browser_download_url;
      }
      document.querySelector("#release-link").href =
        `${releasePage}tag/${release.tag_name}`;
      document.querySelector("#release-version").textContent =
        release.tag_name.replace("server-", "");
      showRecommendedDownload();
      return;
    }
  } catch {
    // The checked-in links stay usable when GitHub's public API is unavailable.
  }
}

for (const button of document.querySelectorAll("[data-story]")) {
  button.addEventListener("click", () => {
    for (const choice of document.querySelectorAll("[data-story]")) {
      const active = choice === button;
      choice.setAttribute("aria-pressed", String(active));
      document.querySelector(`#story-${choice.dataset.story}`).hidden = !active;
    }
  });
}

showRecommendedDownload();
loadRelease();
