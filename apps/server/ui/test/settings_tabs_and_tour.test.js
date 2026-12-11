#!/usr/bin/env node
//
// Issue #598: the simplified dashboard. Covers the four Settings tabs and the
// links that open a specific one, the saved API key states (text box vs.
// "Connected" + "Remove key", never showing the key, an empty box never
// saving), and the first-run tour (shown once, skippable with Escape,
// replayable from About without being recorded again).
//
// Run: cd apps/server/ui/test && npm install && npm test

const { JSDOM } = require("jsdom");
const fs = require("fs");
const path = require("path");

const UI_DIR = path.join(__dirname, "..");
const tick = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms));

function makeBackend(overrides = {}) {
  const state = {
    tourSeen: false,
    tmdbKey: null,
    openSubtitlesKey: "existing-secret-key",
    retirementNotice: null,
    ...overrides,
  };
  const calls = [];
  const invoke = async (command, args) => {
    calls.push({ command, args });
    switch (command) {
      case "get_settings":
        return {
          media_roots: [{ label: "test", path: "/tmp/swarm-settings-tabs-test" }],
          desktop_platform: "macos",
          has_tmdb_key: state.tmdbKey != null,
          has_opensubtitles_key: state.openSubtitlesKey != null,
          streaming_upload_budget_enabled: true,
          local_transcription_enabled: false,
          local_credits_detection_enabled: true,
          transcription_pause_while_streaming: true,
          transcription_skip_if_subtitles_exist: false,
          auto_library_watch_enabled: true,
          auto_update: "notify",
          app_version: "1.2.3",
          tour_seen: state.tourSeen,
          retirement_notice: state.retirementNotice,
        };
      case "mark_tour_seen":
        state.tourSeen = true;
        return null;
      case "set_tmdb_api_key":
        // Same rule as the backend: a blank key means "no key".
        state.tmdbKey = args.key.trim() ? args.key.trim() : null;
        return null;
      case "set_opensubtitles_api_key":
        state.openSubtitlesKey = args.key.trim() ? args.key.trim() : null;
        return null;
      case "check_media_tools":
        return { ffmpeg: "available", ffprobe: true };
      case "get_account_status":
        return { phase: "not_required" };
      case "get_swarm_link_status":
        return { state: "connected", dependents: [], needs_attention: false };
      case "get_media_root_health":
        return [{ label: "test", path: "/Volumes/missing", available: false, permission_denied: false }];
      case "get_status":
        return { scanning: false, entry_count: 0 };
      case "move_status":
        return null;
      case "notification_count":
        return 0;
      case "get_transcription_status":
        return { message: "Off", model_installed: false };
      case "get_credits_detection_status":
        return { message: "Idle", phase: "idle" };
      case "get_update_notice":
        return null;
      default:
        return [];
    }
  };
  return { state, calls, invoke };
}

async function boot(backend) {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const dom = new JSDOM(html, {
    url: `file://${path.join(UI_DIR, "index.html")}`,
    runScripts: "dangerously",
    resources: "usable",
    pretendToBeVisual: true,
    beforeParse(window) {
      window.__TAURI__ = {
        core: { invoke: backend.invoke },
        event: { listen: () => Promise.resolve(() => {}) },
      };
      window.IntersectionObserver = class { observe() {} unobserve() {} disconnect() {} };
      window.HTMLCanvasElement.prototype.getContext = () => ({
        setTransform() {}, clearRect() {}, beginPath() {}, moveTo() {}, lineTo() {},
        stroke() {}, fill() {}, closePath() {}, arc() {}, fillText() {},
      });
    },
  });
  dom.window.console.error = () => {};
  if (dom.window.document.readyState !== "complete") {
    await new Promise((resolve) => dom.window.addEventListener("load", resolve, { once: true }));
  }
  await tick(250);
  return dom;
}

const hidden = (el) => !el || el.classList.contains("d-none") || Boolean(el.closest(".d-none"));
const key = (dom, k) => dom.window.document.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: k, bubbles: true }));

async function main() {
  const failures = [];
  const expect = (condition, message) => { if (!condition) failures.push(message); };

  // ---- First run: the tour opens once, and Escape closes it ---------------
  const backend = makeBackend();
  let dom = await boot(backend);
  let document = dom.window.document;
  const tour = () => document.getElementById("tourBackdrop");
  expect(!hidden(tour()), "Expected the tour to open on its own the first time.");
  expect(document.getElementById("tourCard").getAttribute("role") === "dialog"
    && document.getElementById("tourCard").getAttribute("aria-modal") === "true", "The tour card must be a modal dialog.");
  expect(backend.calls.filter((c) => c.command === "mark_tour_seen").length === 1, "Opening the tour must record it as seen exactly once.");
  expect(document.activeElement === document.getElementById("tourNextBtn"), "Keyboard focus should start on the tour's main button.");
  expect(/1 of \d+/.test(document.getElementById("tourProgress").textContent), "The tour should say which step it is on.");
  document.getElementById("tourNextBtn").click();
  expect(document.getElementById("tourTitle").textContent === "Media", "Next should move to the Media step.");
  expect(!hidden(document.getElementById("tourBackBtn")), "Back should appear after the first step.");
  key(dom, "ArrowLeft");
  expect(document.getElementById("tourTitle").textContent === "Welcome to SWARM", "The left arrow should go back a step.");
  key(dom, "Escape");
  expect(hidden(tour()), "Escape must close the tour at any point.");

  // A second launch of the same install does not show it again.
  dom.window.close();
  dom = await boot(backend);
  document = dom.window.document;
  expect(hidden(document.getElementById("tourBackdrop")), "The tour must only open on its own once.");

  // Replaying from About works, can be finished, and isn't recorded again.
  const marks = backend.calls.filter((c) => c.command === "mark_tour_seen").length;
  document.getElementById("tabBtn-about").click();
  document.getElementById("takeTourBtn").click();
  expect(!hidden(document.getElementById("tourBackdrop")), "Take the tour should open the tour.");
  let guard = 0;
  while (!hidden(document.getElementById("tourBackdrop")) && guard++ < 20) document.getElementById("tourNextBtn").click();
  expect(hidden(document.getElementById("tourBackdrop")) && guard > 2, "Stepping through to Done should close the tour.");
  expect(backend.calls.filter((c) => c.command === "mark_tour_seen").length === marks, "Replaying the tour should not record it again.");
  document.getElementById("takeTourBtn").click();
  document.getElementById("tourSkipBtn").click();
  expect(hidden(document.getElementById("tourBackdrop")), "Skip tour should close it.");

  // ---- Settings tabs -------------------------------------------------------
  const sectionVisible = (name) => !hidden(document.querySelector(`[data-settings-section="${name}"]`));
  const tabButtons = [...document.querySelectorAll("#settingsSectionTabs [data-settings-section-target]")];
  expect(tabButtons.map((b) => b.textContent.trim()).join("|") === "Library|Subtitles & credits|General|Backup",
    `Expected four Settings tabs, got: ${tabButtons.map((b) => b.textContent.trim()).join("|")}.`);
  expect(document.getElementById("settingsSectionTabs").classList.contains("pill-tabs"), "Settings tabs should reuse .pill-tabs.");
  document.getElementById("tabBtn-settings").click();
  await tick();
  expect(sectionVisible("library") && !sectionVisible("backup"), "Settings should open on Library.");
  const inSection = (id, name) => document.getElementById(id)?.closest("[data-settings-section]")?.dataset.settingsSection === name;
  expect(inSection("mediaRootsList", "library") && inSection("autoLibraryWatchEnabledCheck", "library") && inSection("tmdbKeyInput", "library"),
    "Library should hold media folders, scanning options and TMDb.");
  expect(inSection("localTranscriptionEnabledCheck", "subtitles") && inSection("openSubtitlesKeyInput", "subtitles") && inSection("localCreditsDetectionEnabledCheck", "subtitles"),
    "Subtitles & credits should hold Whisper, subtitle downloads and end credits.");
  expect(inSection("startAtLoginCheck", "general") && inSection("autoUpdateModeSelect", "general") && inSection("grantFileAccessBtn", "general"),
    "General should hold start at login, software updates and macOS permissions.");
  expect(inSection("createBackupBtn", "backup") && inSection("importBackupBtn", "backup") && inSection("retireServerBtn", "backup"),
    "Backup should hold back up, import and retire.");
  document.querySelector('[data-settings-section-target="general"]').click();
  expect(sectionVisible("general") && !sectionVisible("library"), "Clicking a tab should show only that tab.");
  expect(!hidden(document.getElementById("grantFileAccessBtn")), "macOS permissions should show on macOS.");
  document.querySelector('[data-settings-section-target="general"]').focus();
  document.querySelector('[data-settings-section-target="general"]').dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  expect(sectionVisible("backup"), "The right arrow should move to the next Settings tab.");

  // The "View media roots" warning button goes to Library.
  document.getElementById("tabBtn-media").click();
  await tick(60);
  document.getElementById("mediaRootWarningDetailsBtn").click();
  await tick();
  expect(!hidden(document.getElementById("tabPanel-settings")) && sectionVisible("library"), "View media roots should open Settings on Library.");

  // ---- Saved API keys ------------------------------------------------------
  const keyRow = (id) => ({
    entry: document.getElementById(`${id}KeyEntry`),
    saved: document.getElementById(`${id}KeySaved`),
    input: document.getElementById(`${id}KeyInput`),
  });
  const tmdb = keyRow("tmdb");
  expect(!hidden(tmdb.entry) && hidden(tmdb.saved), "With no TMDb key, show the text box and Save key.");
  const before = backend.calls.length;
  tmdb.input.value = "   ";
  document.getElementById("saveTmdbKeyBtn").click();
  await tick();
  expect(!backend.calls.slice(before).some((c) => c.command === "set_tmdb_api_key"), "Saving an empty box must not save a key.");
  expect(backend.state.tmdbKey === null && !hidden(tmdb.entry), "An empty save leaves the key missing.");
  tmdb.input.value = "my-secret-tmdb-key";
  document.getElementById("saveTmdbKeyBtn").click();
  await tick();
  expect(backend.state.tmdbKey === "my-secret-tmdb-key", "Save key should save the key.");
  expect(hidden(tmdb.entry) && !hidden(tmdb.saved), "Once saved, hide the text box and show Connected.");
  expect(/Connected/.test(tmdb.saved.textContent), "The saved state should say Connected.");
  expect(tmdb.input.value === "" && !document.body.innerHTML.includes("my-secret-tmdb-key"), "The key must never be shown.");
  document.getElementById("removeTmdbKeyBtn").click();
  await tick();
  expect(backend.state.tmdbKey === null && !hidden(tmdb.entry) && hidden(tmdb.saved), "Remove key should return to the text box.");

  const os = keyRow("openSubtitles");
  document.querySelector('[data-settings-section-target="subtitles"]').click();
  expect(hidden(os.entry) && !hidden(os.saved), "A saved OpenSubtitles key should show Connected, not the text box.");
  expect(!document.body.innerHTML.includes("existing-secret-key"), "A saved key must never be displayed.");
  expect(!document.getElementById("openSubtitlesKeyStatus") && !document.getElementById("tmdbKeyStatus"), "The old green status text should be gone.");
  document.getElementById("removeOpenSubtitlesKeyBtn").click();
  await tick();
  expect(!hidden(os.entry) && backend.state.openSubtitlesKey === null, "Removing the OpenSubtitles key should return to the text box.");
  dom.window.close();

  // ---- The retirement notice opens Backup ------------------------------------
  const retired = makeBackend({ tourSeen: true, retirementNotice: "This server was retired. Retry retirement if needed." });
  dom = await boot(retired);
  document = dom.window.document;
  expect(!hidden(document.getElementById("tabPanel-settings")) && !hidden(document.querySelector('[data-settings-section="backup"]')),
    "The retirement notice should open Settings on Backup.");
  expect(/retired/.test(document.getElementById("backupStatus").textContent) && !hidden(document.getElementById("retireBox")),
    "The retirement notice and retire action should be visible on Backup.");
  expect(hidden(document.getElementById("tourBackdrop")), "No tour over the retirement notice.");
  dom.window.close();

  if (failures.length) {
    console.error(`FAIL settings_tabs_and_tour.test.js (${failures.length}):\n - ${failures.join("\n - ")}`);
    process.exit(1);
  }
  console.log("PASS settings_tabs_and_tour.test.js");
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
