#!/usr/bin/env node
//
// The My Devices tab lists every TV approved for this server, however it was
// approved, and removes one at a time. Covers: one merged list, names shown
// as text (a TV picks its own name), removal only after a confirmation, the
// list refreshing afterwards, a failed removal keeping the TV on screen, the
// website switch showing only what the service saved, and no leftover "join/leave/switch a swarm" wording anywhere in the app.
//
// Run: cd apps/server/ui/test && npm install && npm test

const { JSDOM } = require("jsdom");
const fs = require("fs");
const path = require("path");

const UI_DIR = path.join(__dirname, "..");

let serviceReachable = true;
let removeError = null;
let devices = [
  { id: "aa", name: "Living Room TV", approvals: ["network", "swarm"], online: true, last_seen_at: "2026-01-02T03:04:05Z", last_connected_at: 1700000000 },
  { id: "bb", name: "<img id=\"injected\" src=x>", approvals: ["network"], online: false, last_seen_at: null, last_connected_at: null },
  { id: "http:cc", name: "Den Roku", approvals: ["http"], online: false, last_seen_at: null, last_connected_at: 1700000000 },
];
const removed = [];
let pendingPlatform = "";
let websiteApproval = null; // Not linked to an account yet.
let websiteApprovalError = null;

function invokeStub(command, args) {
  switch (command) {
    case "get_settings":
      return {
        media_roots: [{ label: "test", path: "/tmp/swarm-my-devices-test" }],
        desktop_platform: "macos",
        has_tmdb_key: false,
        streaming_upload_budget_enabled: true,
        tour_seen: true,
        local_transcription_enabled: false,
        transcription_pause_while_streaming: true,
        transcription_skip_if_subtitles_exist: false,
        mcp_port: 7890,
        mcp_access_token: null,
        auto_library_watch_enabled: true,
      };
    case "check_media_tools":
      return { ffmpeg: "available", ffprobe: true };
    case "get_account_status":
      return { phase: "not_required" };
    case "get_swarm_link_status":
      return { state: "connected", dependents: [], needs_attention: false };
    case "get_swarm_link":
      return { base_url: "https://example.test", swarms: [{ id: "s", name: "Den's SWARM" }], allowed_peer_count: 1 };
    case "list_my_devices":
      return { devices: devices.map((d) => ({ ...d })), service_reachable: serviceReachable };
    case "remove_my_device":
      if (removeError) throw removeError;
      removed.push(args.id);
      devices = devices.filter((d) => d.id !== args.id);
      return null;
    case "get_website_approval":
      return websiteApproval;
    case "set_website_approval":
      if (websiteApprovalError) throw websiteApprovalError;
      websiteApproval = args.enabled;
      return null;
    case "approve_lan_pairing":
    case "approve_http_media_pairing":
      throw "no such local code";
    case "lookup_tv_activation":
      return { activation_id: "act", device_name: "Pocket", platform: pendingPlatform, expires_at: "2026-01-02T03:04:05Z" };
    case "notification_count":
    case "client_error_count":
      return 0;
    default:
      return [];
  }
}

class FakeIntersectionObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

const tick = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms));

async function main() {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const failures = [];
  const timers = [];
  const expect = (condition, message) => { if (!condition) failures.push(message); };

  const dom = new JSDOM(html, {
    url: `file://${path.join(UI_DIR, "index.html")}`,
    runScripts: "dangerously",
    resources: "usable",
    pretendToBeVisual: true,
    beforeParse(window) {
      window.setInterval = (callback) => timers.push(callback);
      window.__TAURI__ = {
        core: { invoke: async (command, args) => invokeStub(command, args) },
        event: { listen: () => Promise.resolve(() => {}) },
      };
      window.IntersectionObserver = FakeIntersectionObserver;
      window.HTMLCanvasElement.prototype.getContext = () => ({
        setTransform() {}, clearRect() {}, beginPath() {}, moveTo() {}, lineTo() {},
        stroke() {}, fill() {}, closePath() {}, arc() {}, fillText() {},
      });
    },
  });
  dom.window.console.error = () => {};
  if (dom.window.document.readyState !== "complete") {
    await new Promise(resolve => dom.window.addEventListener("load", resolve, { once: true }));
  }
  await tick(250);

  const { document } = dom.window;
  const list = () => document.getElementById("myDevicesList");
  const rows = () => [...list().querySelectorAll("tbody tr")];
  const removeButton = (name) => rows().find((row) => row.textContent.includes(name))?.querySelector("button");

  document.getElementById("tabBtn-swarm").click();
  await tick();
  expect(document.getElementById("pageTitle").textContent === "My Devices", "Expected the tab to be titled My Devices.");
  expect(rows().length === 3, `Expected one merged list of three devices, got ${rows().length}.`);
  expect(!list().querySelector("#injected"), "A device's own name was parsed as HTML -- it must go through esc().");
  expect(rows()[0].textContent.includes("Anywhere") && rows()[0].textContent.includes("Online"), "Expected a SWARM-approved TV to say it works anywhere and is online.");
  expect(rows()[1].textContent.includes("Home network") && rows()[1].textContent.includes("Not yet"), "Expected a never-seen LAN TV to say so.");

  const button = removeButton("Den Roku");
  button.focus();
  devices[2].online = true;
  devices[2].streaming = true;
  devices[2].streaming_title = '<img id="injected" src=x>';
  devices[2].last_connected_at = 1800000000;
  timers.forEach(callback => callback());
  await tick();
  const status = rows()[2].cells[1];
  expect(status.textContent.includes("Online") && status.textContent.includes("Streaming"), "Expected playback to appear without clicking Refresh.");
  expect(status.textContent.includes(devices[2].streaming_title) && !status.querySelector("#injected"), "Expected the title as plain text.");
  expect(rows()[2].cells[3].textContent === new Date(1800000000000).toLocaleString(), "Expected the latest activity time.");
  expect(document.activeElement === button, "A status update must preserve keyboard focus.");
  devices[2].streaming = false;
  devices[2].online = false;
  timers.forEach(callback => callback());
  await tick();
  expect(status.textContent.includes("Offline") && !status.textContent.includes("Streaming"), "Expected playback to clear when the device goes offline.");

  // Saying no to the confirmation changes nothing.
  const questions = [];
  dom.window.confirm = (question) => { questions.push(question); return false; };
  removeButton("Living Room TV").click();
  await tick();
  expect(removed.length === 0 && rows().length === 3, "Declining the confirmation must not remove anything.");
  expect(/Other servers it uses are not affected/.test(questions[0] || ""), "The confirmation must say other servers are unaffected.");

  dom.window.confirm = () => true;
  removeButton("Living Room TV").click();
  await tick();
  expect(removed.join() === "aa", `Expected exactly that device to be removed, got: ${removed.join()}`);
  expect(rows().length === 2 && !list().textContent.includes("Living Room TV"), "Expected the list to refresh after a removal.");

  removeError = "SWARM can't be reached to remove this device.";
  removeButton("Den Roku").click();
  await tick();
  expect(list().textContent.includes("Den Roku"), "A failed removal must leave the device listed.");
  expect([...document.querySelectorAll(".toast-message")].some((el) => el.textContent.includes("can't be reached")), "Expected a failed removal to say why.");

  const websiteSwitch = document.getElementById("websiteApprovalCheck");
  expect(websiteSwitch.disabled, "A server with no account has nothing to switch.");
  websiteApproval = true;
  timers.forEach(callback => callback());
  await tick();
  expect(!websiteSwitch.disabled && websiteSwitch.checked, "Expected the switch to show the service's choice.");
  websiteApprovalError = "SWARM can't be reached, so the setting was not changed.";
  websiteSwitch.click();
  await tick();
  expect(websiteSwitch.checked && !websiteSwitch.disabled, "A failed save must leave the switch where it was.");
  expect([...document.querySelectorAll(".toast-message")].some((el) => el.textContent.includes("setting was not changed")), "Expected a failed save to say so.");
  websiteApprovalError = null;
  websiteSwitch.click();
  await tick();
  expect(websiteApproval === false && !websiteSwitch.checked, "Expected the switch to save through the service.");

  // The kind of device asking to be approved, in words; anything unknown is
  // shown as it came, as text.
  const kinds = [
    ["android", "Android phone or tablet"],
    ["ios", "iPhone or iPad"],
    ["android-tv", "Fire TV"],
    ["firetv-api25", "Fire TV"],
    ["roku", "Roku"],
    ["constructor", "constructor"],
    ['<img id="injected" src=x>', '<img id="injected" src=x>'],
  ];
  for (const [platform, shown] of kinds) {
    pendingPlatform = platform;
    document.getElementById("approveTvCode").value = "12345678";
    document.getElementById("approveTvBtn").click();
    await tick();
    const card = document.getElementById("approveTvStatus");
    const line = card.querySelector(".muted")?.textContent || "";
    expect(line.startsWith(`${shown} · `), `Platform ${platform}: expected "${shown}", got "${line}".`);
    expect(!card.querySelector("#injected"), "A pending device's platform was parsed as HTML.");
  }

  serviceReachable = false;
  devices = [];
  document.getElementById("refreshMyDevicesBtn").click();
  await tick();
  expect(list().textContent.includes("may be out of date"), "Expected a note when SWARM could not be asked.");
  expect(list().textContent.includes("No devices yet"), "Expected an empty state.");

  const sources = ["index.html", "app.js", "swarm.js", "details.js"]
    .map((file) => fs.readFileSync(path.join(UI_DIR, file), "utf8")).join("\n");
  for (const phrase of [/join (a|another) swarm/i, /leave (a|this|the) swarm/i, /switch (a |the )?swarm/i, /your swarm\b/]) {
    expect(!phrase.test(sources), `"SWARM" is the whole network: found ${phrase} in the dashboard.`);
  }

  dom.window.close();
  if (failures.length) {
    console.error(`FAIL my_devices:\n- ${failures.join("\n- ")}`);
    process.exit(1);
  }
  console.log("PASS my_devices");
  process.exit(0);
}

main().catch((err) => { console.error(err); process.exit(1); });
