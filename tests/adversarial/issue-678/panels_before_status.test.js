// Issue #678: "Start hidden until the first status arrives, so the panels do
// not flash when the page opens. If the status cannot be read, stay hidden."
// Boots the real dashboard with job statuses that never arrive, or fail from
// the very first read, then lets them succeed.
const assert = require("node:assert");
const fs = require("fs");
const path = require("path");
const { test } = require("node:test");
const { JSDOM } = require("jsdom");

const UI_DIR = path.join(__dirname, "../../../apps/server/ui");
const PANELS = ["transcriptionProgress", "creditsDetectionProgress"];
const STATUS = ["get_transcription_status", "get_credits_detection_status"];
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function boot(readStatus) {
  const calls = new Set();
  const invoke = async (command) => {
    calls.add(command);
    if (STATUS.includes(command)) return readStatus(command);
    switch (command) {
      case "get_settings":
        return {
          media_roots: [{ label: "test", path: "/tmp/unused" }], desktop_platform: "macos",
          app_version: "1.0.0", tour_seen: true, auto_update: "notify",
        };
      case "check_media_tools": return { ffmpeg: "available", ffprobe: true };
      case "get_account_status": return { phase: "not_required" };
      case "get_swarm_link_status": return { state: "connected", dependents: [], needs_attention: false };
      case "get_status": return { scanning: false, entry_count: 0 };
      case "notification_count": return 0;
      case "move_status":
      case "get_update_notice": return null;
      default: return [];
    }
  };
  const file = path.join(UI_DIR, "index.html");
  const dom = new JSDOM(fs.readFileSync(file, "utf8"), {
    url: `file://${file}`, runScripts: "dangerously", resources: "usable", pretendToBeVisual: true,
    beforeParse(window) {
      window.__TAURI__ = { core: { invoke }, event: { listen: async () => () => {} } };
      window.IntersectionObserver = class { observe() {} unobserve() {} disconnect() {} };
      window.HTMLCanvasElement.prototype.getContext = () => null;
    },
  });
  await sleep(600);
  for (const command of STATUS) assert.ok(calls.has(command), `boot never asked for ${command}`);
  const hidden = () => PANELS.map((id) => dom.window.document.getElementById(id).classList.contains("d-none"));
  return { dom, hidden };
}

test("panels stay hidden while the first status has not arrived", async () => {
  const app = await boot(() => new Promise(() => {}));
  try {
    assert.deepStrictEqual(app.hidden(), [true, true]);
  } finally {
    app.dom.window.close();
  }
});

test("panels stay hidden when status cannot be read, and appear once it can", async () => {
  let ready = false;
  const app = await boot(async (command) => {
    if (!ready) throw new Error("not ready");
    return command === "get_transcription_status"
      ? { enabled: true, phase: "transcribing", message: "Working" }
      : { phase: "analyzing", message: "Working" };
  });
  try {
    await sleep(2200); // at least one background poll also fails
    assert.deepStrictEqual(app.hidden(), [true, true]);
    ready = true;
    await sleep(2400);
    assert.deepStrictEqual(app.hidden(), [false, false]);
  } finally {
    app.dom.window.close();
  }
});
