const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");

const readUi = (file) => fs.readFileSync(path.join(__dirname, "..", file), "utf8");
const flush = () => new Promise(setImmediate);
const stable = { version: "1.2.3", currentVersion: "1.2.2", prerelease: false };

function setup(t, invoke) {
  const { window } = new JSDOM(readUi("index.html"), { runScripts: "outside-only" });
  t.after(() => window.close());
  const listeners = new Map();
  const errors = [];
  window.listen = async (name, callback) => listeners.set(name, callback);
  window.invoke = invoke;
  window.showToast = (message, type) => errors.push({ message, type });
  window.eval(readUi("details.js"));
  return {
    get: (id) => window.document.getElementById(id),
    emit: (name, payload) => listeners.get(name)({ payload }),
    errors,
  };
}

test("a startup notice is visible outside every tab, and staging removes the action", async (t) => {
  const { get, emit } = setup(t, async () => ({ status: "available", summary: stable }));
  const banner = get("softwareUpdateBanner");
  assert.equal(banner.closest(".view"), null);
  assert.equal(banner.classList.contains("d-none"), true);
  await flush();
  assert.equal(banner.classList.contains("d-none"), false);
  assert.match(get("softwareUpdateBannerText").textContent, /1\.2\.3 \(Stable\) is available/);
  assert.equal(get("installUpdateBtn").classList.contains("d-none"), false);

  emit("update-staged", stable);
  assert.match(get("softwareUpdateBannerText").textContent, /installed.*next restart/);
  assert.equal(get("upgradeUpdateBtn").classList.contains("d-none"), true);
  assert.equal(get("installUpdateBtn").classList.contains("d-none"), true);

  emit("update-staged", { ...stable, installOnQuit: true });
  assert.match(get("softwareUpdateBannerText").textContent, /system tray/);
  emit("update-cleared");
  assert.equal(banner.classList.contains("d-none"), true);
});

test("a new notice beats a late initial snapshot and Upgrade recovers from an error", async (t) => {
  let resolveSnapshot;
  let rejectInstall;
  const calls = [];
  const { get, emit, errors } = setup(t, (command, args) => {
    calls.push({ command, args });
    if (command === "get_update_notice") return new Promise((resolve) => { resolveSnapshot = resolve; });
    return new Promise((_, reject) => { rejectInstall = reject; });
  });
  await flush();
  emit("update-available", { version: "1.3.0-beta.1", prerelease: true });
  resolveSnapshot(null);
  await flush();
  assert.match(get("softwareUpdateBannerText").textContent, /1\.3\.0-beta\.1 \(Beta\) is available/);
  const upgrade = get("upgradeUpdateBtn");
  upgrade.click();
  assert.equal(calls.at(-1).command, "install_update");
  assert.equal(calls.at(-1).args.tag, null);
  assert.equal(upgrade.disabled, true);
  assert.equal(upgrade.textContent, "Downloading…");
  emit("update-waiting-for-idle");
  assert.equal(upgrade.textContent, "Waiting for playback…");
  rejectInstall("Download failed.");
  await flush();
  assert.equal(upgrade.disabled, false);
  assert.equal(upgrade.textContent, "Upgrade");
  assert.deepEqual(errors, [{ message: "Download failed.", type: "error" }]);
});
