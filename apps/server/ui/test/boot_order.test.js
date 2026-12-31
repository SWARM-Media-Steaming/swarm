#!/usr/bin/env node
//
// Regression test for a real bug found live *twice*: app.js's boot()
// (via enterDashboard() -> showTab("media")) calls functions defined in
// details.js/swarm.js/media.js -- every one of which loads *after* app.js
// in index.html's own <script> order. Calling boot() unconditionally at
// app.js's own top level (how this used to work) races the browser's script
// loading: each classic <script> tag gets a microtask checkpoint right
// after it finishes running, and if the get_settings() IPC round trip
// happens to resolve before the browser has fetched/parsed/run the
// remaining three <script> tags, boot()'s continuation calls a function
// that doesn't exist yet. First hit as `refreshErrorBadge` undefined, then
// again as `refreshDetails` undefined -- both landed in boot()'s own
// try/catch and got misread as "settings didn't persist" (the catch's
// fallback shows onboarding) rather than what actually happened.
//
// The fix (app.js wraps its boot() call in a DOMContentLoaded listener,
// which only ever fires after every classic script in the document has
// finished executing) makes this ordering impossible by construction. This
// test loads the *real* index.html and the *real* four script files in a
// jsdom window with an invoke() stub that resolves as fast as a Promise can
// possibly resolve -- the most adversarial timing available -- and fails
// loudly if that race is ever reintroduced (e.g. someone "simplifies" the
// DOMContentLoaded wrapper back out, or a new script tag gets added in the
// wrong order).
//
// Run: cd apps/server/ui/test && npm install && npm test

const { JSDOM } = require("jsdom");
const fs = require("fs");
const path = require("path");

const UI_DIR = path.join(__dirname, "..");
const invokeCalls = [];
let testLibraryEntries = [];
// Overrides for the two background-job statuses; an Error makes the read fail.
let testTranscriptionStatus = {};
let testCreditsStatus = {};
let testRootHealth = [{ label: "test", path: "/tmp/swarm-boot-order-test", available: true, error: null }];
let testMediaRoots = [];
let testServerNotifications = [];
let testClientErrors = [];
let copiedText = null;
let creditsEnabled = true;
let testPlatform = "macos";
let testHasMediaRoots = true;
let testMediaTools = { ffmpeg: "available", ffprobe: true };

function invokeStub(command, args) {
  invokeCalls.push({ command, args });
  switch (command) {
    case "get_settings":
      // Non-empty media_roots is what sends boot() down the enterDashboard()
      // path -- an empty/missing one just shows onboarding, never reaching
      // any of the functions this test exists to guard.
      return {
        media_roots: testHasMediaRoots ? [{ label: "test", path: "/tmp/swarm-boot-order-test" }] : [],
        desktop_platform: testPlatform,
        has_tmdb_key: false,
        streaming_upload_budget_enabled: true,
        tour_seen: true,
        local_transcription_enabled: false,
        local_credits_detection_enabled: creditsEnabled,
        transcription_pause_while_streaming: true,
        transcription_skip_if_subtitles_exist: false,
        mcp_port: 7890,
        mcp_access_token: null,
        auto_library_watch_enabled: true,
      };
    case "plugin:autostart|is_enabled":
      return false;
    case "plugin:autostart|enable":
    case "plugin:autostart|disable":
      return null;
    case "check_media_tools":
      return testMediaTools;
    case "open_external_url":
      return null;
    case "get_status":
      return {
        fingerprint: "test-fingerprint",
        media_roots: ["test: /tmp/swarm-boot-order-test"],
        listen_addr: "0.0.0.0:8543",
        entry_count: 0,
        thumbprint: "0".repeat(32),
        streaming_upload_budget_bps: 1000000,
        streaming_upload_budget_enabled: true,
        active_playback_sessions: 0,
        scanning: false,
      };
    case "get_artwork_cache_snapshot":
      return {
        enabled: true,
        cache_dir: "/tmp/swarm-server/artwork-cache",
        disk_bytes: 1536,
        file_count: 3,
        events: [
          { timestamp_ms: Date.now() - 12_000, client: "Living Room TV", kind: "cached" },
          { timestamp_ms: Date.now() - 8_000, client: "Living Room TV", kind: "served_from_cache" },
          { timestamp_ms: Date.now() - 4_000, client: "Bedroom TV", kind: "served_from_cache" },
        ],
      };
    case "get_transcoding_history":
      return [
        {
          timestamp_ms: Date.now() - 10_000,
          transcode_sessions: 1,
          direct_sessions: 0,
          reserved_bps: 8_000_000,
          subtitle_active: false,
          subtitle_phase: "idle",
          subtitle_queued: 3,
          transcode_cpu_percent: 42.5,
          server_cpu_percent: 6.0,
        },
        {
          timestamp_ms: Date.now() - 5_000,
          transcode_sessions: 2,
          direct_sessions: 1,
          reserved_bps: 12_000_000,
          subtitle_active: true,
          subtitle_phase: "transcribing",
          subtitle_queued: 2,
          transcode_cpu_percent: 55.0,
          server_cpu_percent: 18.0,
        },
      ];
    case "get_media_root_health":
      return testRootHealth;
    case "get_credits_detection_status":
      if (testCreditsStatus instanceof Error) throw testCreditsStatus;
      return {
        phase: creditsEnabled ? "idle" : "disabled",
        message: creditsEnabled ? "Local credits detection is waiting for episodes." : "Disabled — progress preserved",
        queued: 0,
        analyzing: 0,
        completed: 0,
        failed: 0,
        compared: 0,
        agreed: 0,
        current_title: null,
        ...testCreditsStatus,
      };
    case "set_local_credits_detection_enabled":
      creditsEnabled = args.enabled;
      return;
    case "get_transcription_status":
      if (testTranscriptionStatus instanceof Error) throw testTranscriptionStatus;
      return {
        enabled: false,
        phase: "disabled",
        message: "Local subtitle generation is disabled.",
        model_name: "base.en",
        model_installed: false,
        downloaded_bytes: 0,
        download_total_bytes: 0,
        queued: 0,
        completed: 0,
        failed: 0,
        total_segments: 0,
        completed_segments: 0,
        current_title: null,
        current_segment: 0,
        current_total_segments: 0,
        current_segment_progress: 0,
        ...testTranscriptionStatus,
      };
    case "list_entries":
      return testLibraryEntries;
    case "delete_asset":
      return { removed_files: 1, cleanup_warnings: [] };
    case "run_library_maintenance":
      return {
        scan: { added: 1, updated: 0, removed: 0, unchanged: 2 },
        scrape: { matched: 1, not_found: 0, failed: 0, skipped: 2, issues: [] },
        classifications: { changed: 0, unchanged: 3 },
      };
    case "list_media_roots":
      return testMediaRoots;
    case "list_categories":
      return [];
    case "list_client_error_groups":
      return structuredClone(testClientErrors);
    case "resolve_client_errors":
      testClientErrors = testClientErrors.map(group => group.map(error => args.ids.includes(error.id) ? {
        ...error,
        resolution_comments: args.comments,
        resolved_at_ms: Date.now(),
      } : error));
      return {};
    case "list_server_notification_groups":
      return structuredClone(testServerNotifications);
    case "delete_server_notifications":
      testServerNotifications = testServerNotifications
        .map(group => group.filter(report => !args.ids.includes(report.id)))
        .filter(group => group.length);
      return {};
    case "notification_count":
      return testServerNotifications.length + testClientErrors.filter(group => group[0].resolved_at_ms == null).length;
    case "get_account_status":
      // Builds without the account gate report "not_required"; boot continues.
      return { phase: "not_required" };
    case "get_swarm_link":
      return null;
    case "get_swarm_link_status":
      return { state: "not_linked", base_url: null, last_error: null, failing_since: null, connected_since: null, attempts: 0, signaling: false, dependents: [], needs_attention: false };
    default:
      return {};
  }
}

/** Minimal fake -- just enough that media.js's module-scope `new IntersectionObserver(...)` doesn't throw; this test never scrolls anything into view. */
class FakeIntersectionObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

// Issue #678: each Media progress panel shows only while its job is working or
// needs attention, and Settings keeps the status and counts either way.
async function checkJobPanels(window, failures) {
  const { document } = window;
  const hidden = (id) => document.getElementById(id).classList.contains("d-none");
  const text = (id) => document.getElementById(id).textContent;
  if (!hidden("transcriptionProgress") || !hidden("creditsDetectionProgress")) {
    failures.push("Expected disabled subtitles and finished credits detection to leave no panels on Media.");
  }

  const jobs = [
    { panel: "transcriptionProgress", refresh: "refreshTranscriptionProgress",
      set: (status) => { testTranscriptionStatus = status; },
      shown: ["downloading_model", "verifying_model", "preparing", "transcribing", "finalizing", "error", "waiting_for_media"] },
    { panel: "creditsDetectionProgress", refresh: "refreshCreditsDetectionProgress",
      set: (status) => { testCreditsStatus = status; },
      shown: ["analyzing", "error", "waiting_for_media"] },
  ];
  const hiddenPhases = ["disabled", "waiting_for_scan", "waiting_for_streams", "idle"];
  for (const job of jobs) {
    const other = jobs.find((candidate) => candidate !== job).panel;
    for (const phase of job.shown) {
      // shown -> hidden -> shown again for every working/attention phase.
      for (const next of [phase, ...hiddenPhases.flatMap((quiet) => [quiet, phase])]) {
        job.set({ phase: next, failed: 1 });
        await window[job.refresh]();
        if (hidden(job.panel) === job.shown.includes(next)) {
          failures.push(`Expected ${job.panel} to be ${job.shown.includes(next) ? "shown" : "hidden"} for ${next}.`);
        }
        if (!hidden(other)) failures.push(`Expected ${other} to stay hidden while ${job.panel} changes.`);
      }
    }
    // A read that fails never reveals a hidden panel.
    job.set({ phase: "idle" });
    await window[job.refresh]();
    job.set(new Error("not ready"));
    await window[job.refresh]();
    if (!hidden(job.panel)) failures.push(`Expected ${job.panel} to stay hidden when its status cannot be read.`);
    job.set({});
  }

  // Work remaining never reads as 100%.
  testTranscriptionStatus = { phase: "transcribing", total_segments: 1000, completed_segments: 999, current_segment_progress: 90 };
  testCreditsStatus = { phase: "analyzing", completed: 999, analyzing: 1 };
  await window.refreshTranscriptionProgress();
  await window.refreshCreditsDetectionProgress();
  for (const id of ["transcriptionProgressPercent", "creditsDetectionProgressPercent"]) {
    if (text(id) !== "99%") failures.push(`Expected ${id} to read 99% with work remaining, got ${text(id)}.`);
  }

  testTranscriptionStatus = { phase: "idle", enabled: true, message: "All processed.", completed: 7, queued: 2, failed: 1 };
  testCreditsStatus = { phase: "idle", completed: 5, queued: 3, failed: 4 };
  await window.refreshTranscriptionProgress();
  await window.refreshCreditsDetectionProgress();
  for (const [id, expected] of [
    ["localTranscriptionSettingStatus", "All processed."],
    ["localTranscriptionSettingCounts", "7 completed · 2 queued · 1 failed"],
    ["localCreditsDetectionSettingCounts", "5 completed · 3 queued · 4 failed"],
  ]) {
    if (text(id) !== expected) failures.push(`Expected Settings ${id} to read "${expected}", got "${text(id)}".`);
  }

  // Polling continues while a panel is hidden, so resumed work brings it back.
  testTranscriptionStatus = { phase: "transcribing" };
  testCreditsStatus = { phase: "analyzing" };
  await new Promise((resolve) => setTimeout(resolve, 2200));
  if (hidden("transcriptionProgress") || hidden("creditsDetectionProgress")) {
    failures.push("Expected the background poll to reveal hidden panels when work resumes.");
  }
  testTranscriptionStatus = {};
  testCreditsStatus = {};
}

async function main() {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const consoleErrors = [];
  const windowErrors = [];

  const dom = new JSDOM(html, {
    // file:// so index.html's relative <script src="app.js"> etc. resolve
    // to real files on disk via jsdom's own resource loader, exactly like a
    // browser would resolve them relative to the page's own URL.
    url: `file://${path.join(UI_DIR, "index.html")}`,
    runScripts: "dangerously",
    resources: "usable",
    pretendToBeVisual: true,
    beforeParse(window) {
      // Must exist before app.js's own top-level `window.__TAURI__.core.invoke`
      // reference runs -- beforeParse fires before any parsing/script
      // execution starts, so this is the only correct place to install it.
      window.__TAURI__ = {
        core: { invoke: (command, args) => Promise.resolve(invokeStub(command, args)) },
        event: { listen: () => Promise.resolve(() => {}) },
      };
      window.IntersectionObserver = FakeIntersectionObserver;
      window.HTMLCanvasElement.prototype.getContext = () => ({
        setTransform() {}, clearRect() {}, beginPath() {}, moveTo() {}, lineTo() {},
        stroke() {}, fill() {}, closePath() {}, arc() {}, fillText() {},
      });
      window.navigator.clipboard = {
        writeText: (text) => {
          copiedText = text;
          return Promise.resolve();
        },
      };
      window.addEventListener("error", (event) => {
        const err = event.error;
        windowErrors.push(err && err.stack ? err.stack : String(event.message || err));
      });
    },
  });

  dom.window.console.error = (...args) => consoleErrors.push(args.map(String).join(" "));

  // DOMContentLoaded (and hence boot()) fires synchronously as part of
  // jsdom parsing/running the document's scripts when runScripts:
  // "dangerously" is set -- by the time the JSDOM constructor above
  // returns, every classic <script> tag (including this one) has already
  // executed. What's still pending is boot()'s own async continuation
  // (the get_settings() promise chain) and enterDashboard()'s further
  // async work, so a short drain of the microtask/timer queue is what's
  // actually being waited on here, not script loading.
  if (dom.window.document.readyState !== "complete") {
    await new Promise(resolve => dom.window.addEventListener("load", resolve, { once: true }));
  }
  await new Promise((resolve) => setTimeout(resolve, 200));

  const { document } = dom.window;
  const dashVisible = !document.getElementById("dashView").classList.contains("d-none");
  const onboardVisible = !document.getElementById("onboardFolderView").classList.contains("d-none");
  const toastTexts = [...document.querySelectorAll(".toast-message")].map((el) => el.textContent);
  const referenceErrors = [...windowErrors, ...consoleErrors, ...toastTexts].filter((msg) => /ReferenceError/i.test(msg));

  const failures = [];
  if (referenceErrors.length > 0) {
    failures.push(`ReferenceError(s) during boot: ${referenceErrors.join(" | ")}`);
  }
  if (windowErrors.length > 0) {
    failures.push(`Uncaught error(s) during boot: ${windowErrors.join(" | ")}`);
  }
  if (!dashVisible) {
    failures.push(`Expected #dashView to be visible after boot (a real, persisted media_roots settings response) but it was hidden${onboardVisible ? " -- fell back to onboarding, the exact symptom of this bug class" : ""}.`);
  }
  const expectedTabOrder = ["tabBtn-media", "tabBtn-metrics", "tabBtn-settings", "tabBtn-swarm", "tabBtn-notifications", "tabBtn-ai", "tabBtn-about"];
  const actualTabOrder = [...document.querySelectorAll(".tabnav > button[id^='tabBtn-']")]
    .map((button) => button.id);
  if (JSON.stringify(actualTabOrder) !== JSON.stringify(expectedTabOrder)) {
    failures.push(`Expected tab order ${expectedTabOrder.join(", ")}, got ${actualTabOrder.join(", ")}.`);
  }
  if (!document.querySelector("#dashView.app-shell > .sidebar .tabnav")) {
    failures.push("Expected the dashboard navigation to use the shared sidebar shell.");
  }
  if (!document.querySelector("#dashView.app-shell > main.workspace > .topbar")) {
    failures.push("Expected the dashboard content to use the shared sticky topbar shell.");
  }
  if (document.getElementById("pageTitle").textContent !== "Media library") {
    failures.push("Expected the topbar title to reflect the active Media view.");
  }
  if (document.querySelector(".section-intro")) {
    failures.push("Expected the sticky topbar to be the only page-level heading.");
  }
  const sidebarToggle = document.getElementById("toggleSidebarBtn");
  sidebarToggle.click();
  if (!document.getElementById("dashView").classList.contains("sidebar-collapsed") || sidebarToggle.getAttribute("aria-expanded") !== "false") {
    failures.push("Expected the side menu control to collapse the dashboard shell accessibly.");
  }
  sidebarToggle.click();
  if (document.getElementById("dashView").classList.contains("sidebar-collapsed") || sidebarToggle.getAttribute("aria-expanded") !== "true") {
    failures.push("Expected the side menu control to restore the expanded dashboard shell.");
  }
  if (/<style\b|style\s*=/.test(html)) {
    failures.push("Expected index.html to keep all visual rules in style.css instead of inline styles.");
  }
  if (!document.getElementById("tabBtn-media").classList.contains("tab-active")) {
    failures.push("Expected Media to be the active default tab after boot.");
  }
  if (document.getElementById("tabPanel-media").classList.contains("d-none")) {
    failures.push("Expected the Media panel to be visible after boot.");
  }
  if (document.getElementById("scrapeBtn") || document.getElementById("reclassifyBtn") || document.getElementById("rescanBtn")) {
    failures.push("Expected scan, scrape, and classification repair to be consolidated into one library action.");
  }
  document.getElementById("maintainLibraryBtn").click();
  if (document.getElementById("libraryMaintenanceModalBackdrop").classList.contains("d-none")) {
    failures.push("Expected the consolidated library action to ask how existing metadata should be handled.");
  }
  if (!document.getElementById("libraryMaintenanceModalBody").textContent.includes("downloads everything again")) {
    failures.push("Expected the library update dialog to explain replacement concisely.");
  }
  invokeCalls.length = 0;
  document.getElementById("libraryMaintenanceMissingBtn").click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  const maintenanceCall = invokeCalls.find((call) => call.command === "run_library_maintenance");
  if (!maintenanceCall || maintenanceCall.args.force !== false) {
    failures.push("Expected missing-only library maintenance to run the consolidated command without overriding metadata.");
  }
  if (document.querySelectorAll("#libraryMaintenanceProgress .progress-bar").length !== 1) {
    failures.push("Expected consolidated library maintenance to expose one progress bar.");
  }
  if (!document.getElementById("tabPanel-about").classList.contains("d-none")) {
    failures.push("Expected the About panel to be hidden when Media is the default.");
  }
  await checkJobPanels(dom.window, failures);
  document.getElementById("tabBtn-settings").click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  document.querySelector('[data-settings-section-target="subtitles"]').click();
  const creditsCheck = document.getElementById("localCreditsDetectionEnabledCheck");
  const creditsStatus = document.getElementById("localCreditsDetectionSettingStatus");
  if (!creditsCheck.checked || creditsCheck.disabled || !creditsStatus.textContent.includes("waiting for episodes")) {
    failures.push("Expected Settings to show the saved credits preference and current status.");
  }
  creditsCheck.click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  if (creditsEnabled || creditsStatus.textContent !== "Disabled — progress preserved") {
    failures.push("Expected the credits control to pause analysis and show that progress is preserved.");
  }
  creditsCheck.click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  if (!creditsEnabled || !creditsStatus.textContent.includes("waiting for episodes")) {
    failures.push("Expected the credits control to resume analysis and show live status.");
  }
  document.getElementById("tabBtn-media").click();
  // Companion regression: style.css's `body.boot-pending` visibility guard
  // (a flash-of-onboarding fix, same "wrong view painted first" family
  // as this file's main bug) only ever gets lifted by show() -- if body
  // stayed hidden, the user would see nothing at all rather than the wrong
  // view, but it's the same "did boot() actually finish deciding what to
  // show" question this whole file is about.
  if (dom.window.getComputedStyle(document.body).visibility !== "visible") {
    failures.push("Expected document.body to be revealed (visibility: visible) after boot, but it was still hidden.");
  }
  if (document.getElementById("statusGrid")) {
    failures.push("Expected the standalone Status panel to be removed from the Metrics tab.");
  }
  await dom.window.refreshBandwidth();
  const bandwidthGrid = document.getElementById("bandwidthStatusGrid").textContent;
  if (!bandwidthGrid.includes("Active playback sessions") || !bandwidthGrid.includes("Streaming upload budget")) {
    failures.push(`Expected active sessions and the upload budget to move into the Streaming bandwidth panel, got: ${bandwidthGrid}.`);
  }
  if (!document.getElementById("uploadBudgetEnabledCheck")) {
    failures.push("Expected the internet streaming limit toggle to live in the Streaming bandwidth panel.");
  }
  if (document.getElementById("bandwidthStatusGrid").textContent.includes("fingerprint")
      || document.getElementById("bandwidthStatusGrid").textContent.includes("thumbprint")) {
    failures.push("Expected device fingerprint / library thumbprint tiles to be gone.");
  }
  await dom.window.refreshArtworkCache();
  if (!document.getElementById("artworkCacheStatusGrid").textContent.includes("1.5 KB")) {
    failures.push(`Expected the artwork cache panel to report live disk usage, got: ${document.getElementById("artworkCacheStatusGrid").textContent}.`);
  }
  // Issue #598: the artwork cache is always on and kept compact -- key
  // numbers and a chart, with no on/off toggle, client filter, recent list
  // or "how it works" panel.
  if (!document.getElementById("artworkCacheStatusGrid").textContent.includes("1 saved · 2 reused")) {
    failures.push(`Expected the artwork cache to summarise the last hour, got: ${document.getElementById("artworkCacheStatusGrid").textContent}.`);
  }
  for (const removed of ["artworkDiskCacheEnabledCheck", "artworkCacheClientSelect", "artworkCacheRecent", "artworkCachePath"]) {
    if (document.getElementById(removed)) failures.push(`Expected #${removed} to be removed from the Artwork cache.`);
  }
  if (document.querySelector(".cache-explainer")) {
    failures.push("Expected the \"How the artwork cache works\" panel to be removed.");
  }
  if (/How the artwork cache works/.test(fs.readFileSync(path.join(UI_DIR, "app.js"), "utf8"))) {
    failures.push("Expected the artwork cache popup to stop pointing at the removed panel.");
  }
  const metricsSections = [...document.querySelectorAll("#tabPanel-metrics .section h2")].map((h) => h.textContent.trim());
  if (metricsSections[0] !== "Transcoding" || metricsSections[metricsSections.length - 1] !== "Artwork cache") {
    failures.push(`Expected Transcoding first and Artwork cache last on Metrics, got: ${metricsSections.join(", ")}.`);
  }
  await dom.window.refreshTranscoding();
  const transcodingGrid = document.getElementById("transcodingStatusGrid").textContent;
  if (!transcodingGrid.includes("Active transcodes") || !transcodingGrid.includes("Subtitle generation")) {
    failures.push(`Expected the transcoding panel to summarize live ffmpeg and subtitle activity, got: ${transcodingGrid}.`);
  }
  if (!transcodingGrid.includes("Running")) {
    failures.push("Expected the transcoding panel to report subtitle generation as running when the latest sample is transcribing.");
  }
  if (!transcodingGrid.includes("73%")) {
    failures.push(`Expected the transcoding panel to report combined CPU use (55 + 18), got: ${transcodingGrid}.`);
  }
  if (document.getElementById("transcodingChartEmpty").classList.contains("d-none") === false) {
    failures.push("Expected the transcoding empty-state to be hidden once samples exist.");
  }

  if (!document.getElementById("mediaRootWarning").classList.contains("d-none")) {
    failures.push("Expected the media-root warning to stay hidden while every root is readable.");
  }
  testMediaRoots = [{ label: "nas", path: "/Volumes/share/movies", reconnect_url: "smb://nas/share" }];
  testRootHealth = [{ ...testMediaRoots[0], available: false, slow: true, network_protocol: "SMB" }];
  await dom.window.refreshMediaRootHealth();
  await dom.window.refreshMediaRoots();
  if (!document.getElementById("mediaRootWarning").classList.contains("d-none") ||
      document.querySelector('[data-repair-smb="nas"]')) {
    failures.push("A pending SMB read must not show an outage banner or offer a remount.");
  }
  testRootHealth = [{ label: "nas", path: "/Volumes/missing-share/movies", available: false, error: "not found" }];
  await dom.window.refreshMediaRootHealth();
  if (document.getElementById("mediaRootWarning").classList.contains("d-none")) {
    failures.push("Expected an unavailable media root to show the persistent storage warning.");
  }
  if (!document.getElementById("mediaRootWarningText").textContent.includes("/Volumes/missing-share/movies")) {
    failures.push("Expected the storage warning to identify the unavailable media-root path.");
  }
  testRootHealth = [{ label: "nas", path: "/Volumes/missing-share/movies", available: true, error: null }];
  await dom.window.refreshMediaRootHealth();
  if (!document.getElementById("mediaRootWarning").classList.contains("d-none")) {
    failures.push("Expected the storage warning to clear automatically after the root recovers.");
  }
  testRootHealth = [{ label: "nas", path: "/Volumes/share/movies", available: false, error: "not found", network_protocol: "SMB" }];
  await dom.window.refreshMediaRootHealth();
  if (!document.getElementById("mediaRootWarningText").textContent.includes("retries network shares automatically")) {
    failures.push("Expected an unavailable SMB root to say SWARM retries it automatically.");
  }
  testMediaRoots = [{ label: "nas", path: "/Volumes/share/movies", reconnect_url: "smb://batocera.local/share" }];
  testRootHealth = [{
    label: "nas",
    path: "/Volumes/share/movies",
    available: false,
    error: "stale file handle",
    network_protocol: "SMB",
  }];
  await dom.window.refreshMediaRoots();
  const repairSmbButton = document.querySelector('[data-repair-smb="nas"]');
  if (!repairSmbButton) {
    failures.push("Expected an unavailable SMB root to offer an explicit Repair SMB action.");
  } else {
    repairSmbButton.click();
    await new Promise((resolve) => setTimeout(resolve, 25));
    const repairCall = invokeCalls.find((call) => call.command === "repair_smb_root");
    if (!repairCall || repairCall.args.label !== "nas") {
      failures.push("Expected Repair SMB to invoke repair_smb_root for the affected media root.");
    }
  }
  testMediaRoots = [];
  document.querySelector('[data-info="mcp-server"]').click();
  if (document.getElementById("infoModalBackdrop").classList.contains("d-none")) {
    failures.push("Expected clicking the MCP Server heading to open its information modal.");
  }
  if (document.querySelectorAll("#infoModalLinks a").length !== 3) {
    failures.push("Expected MCP Server help to offer the MCP spec, Codex, and Claude links.");
  }

  document.getElementById("connectNetworkRootBtn").click();
  if (document.getElementById("networkRootModalBackdrop").classList.contains("d-none")) {
    failures.push("Expected Connect SMB share to open the SMB dialog.");
  }
  if (document.getElementById("networkRootProtocol")) {
    failures.push("Expected the SMB dialog not to expose a protocol selector.");
  }
  document.getElementById("networkRootLabel").value = "nas-movies";
  document.getElementById("networkRootServer").value = "nas.local";
  document.getElementById("networkRootShare").value = "Media";
  document.getElementById("networkRootUsername").value = "media-user";
  document.getElementById("networkRootConnectBtn").click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  const networkConnectCall = invokeCalls.find((call) => call.command === "connect_smb_root");
  if (!networkConnectCall || networkConnectCall.args.share !== "Media") {
    failures.push("Expected the SMB dialog to invoke connect_smb_root with the selected settings.");
  }
  if (document.querySelector("#networkRootModalBackdrop input[type='password']")) {
    failures.push("Expected SMB passwords to stay in the macOS prompt instead of entering the SWARM webview.");
  }

  const scrapeReport = {
    id: 7,
    level: "error",
    title: "Metadata scrape finished with issues",
    message: "Matched: 2\nFailed: 1\n\nIssues:\n• Example Movie — request timed out",
    created_at_ms: Date.now(),
  };
  const storageReports = Array.from({ length: 12 }, (_, index) => ({
    id: 30 - index,
    level: "error",
    title: "Media storage unavailable",
    message: `Folder ${index} <img src=x>
Storage is offline`,
    created_at_ms: scrapeReport.created_at_ms + (12 - index) * 1000,
  }));
  testServerNotifications = [storageReports, [scrapeReport]];
  await dom.window.refreshNotifications();
  const notificationRow = document.querySelector('[data-open-notification="server-7"]');
  if (!notificationRow) {
    failures.push("Expected persistent server notifications to render on the Notifications page.");
  } else {
    notificationRow.click();
    if (document.getElementById("notificationModalBackdrop").classList.contains("d-none")) {
      failures.push("Expected clicking a notification preview to open its full-detail modal.");
    }
    if (!document.getElementById("notificationModalBody").textContent.includes("request timed out")) {
      failures.push("Expected the notification modal to contain the full scrape error report.");
    }
    const notificationModalMaxWidth = dom.window.getComputedStyle(document.querySelector(".notification-modal-box")).maxWidth;
    if (notificationModalMaxWidth !== "1360px") {
      failures.push(`Expected the notification modal to have a 1360px maximum width, got ${notificationModalMaxWidth || "no value"}.`);
    }
    document.getElementById("notificationModalCopy").click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    const expectedCopiedText = [
      document.getElementById("notificationModalTitle").textContent,
      document.getElementById("notificationModalMeta").textContent,
      document.getElementById("notificationModalBody").textContent,
    ].filter(Boolean).join("\n\n");
    if (copiedText !== expectedCopiedText) {
      failures.push("Expected Copy notification to include the title, metadata, and full notification details.");
    }
  }

  document.getElementById("notificationModalClose").click();
  const storageRow = document.querySelector('[data-open-notification="server-30"]');
  if (!storageRow?.textContent.includes("×12") || !storageRow.getAttribute("aria-label").includes("12") ||
      !storageRow.textContent.includes(new Date(storageReports[0].created_at_ms).toLocaleString()) ||
      notificationRow?.textContent.includes("×") || !document.getElementById("serverNotificationsCount").textContent.includes("2")) {
    failures.push("Expected the latest storage alert and repeat count, with one heading count per group.");
  }
  storageRow?.click();
  const details = document.getElementById("notificationModalBody");
  if (details.querySelector("img") || !storageReports.every(report =>
    details.textContent.includes(report.message) && details.textContent.includes(new Date(report.created_at_ms).toLocaleString()))) {
    failures.push("Expected all storage reports and their timestamps as plain text.");
  }
  details.querySelector("button")?.click();
  await new Promise(resolve => setTimeout(resolve, 0));
  if (testServerNotifications[0].length !== 11 || details.textContent.includes(storageReports[0].message)) {
    failures.push("Expected deleting one occurrence to keep the other reports available.");
  }
  document.getElementById("notificationModalClose").click();
  testServerNotifications[0] = [{ ...storageReports[0], id: 31 }, ...testServerNotifications[0]];
  document.querySelector("#serverNotificationsList .notification-delete")?.click();
  await new Promise(resolve => setTimeout(resolve, 0));
  if (testServerNotifications[0].length !== 1 || testServerNotifications[0][0].id !== 31) {
    failures.push("Expected deleting a group to preserve the new arrival.");
  }

  dom.window.showTab("notifications");
  testServerNotifications.push([{ id: 8, level: "warning", title: "Storage", message: "Slow", created_at_ms: Date.now() }]);
  await dom.window.pollNotifications();
  if (!document.querySelector('[data-open-notification="server-8"]')) {
    failures.push("Expected the open Notifications tab to show a new storage warning.");
  }
  testServerNotifications.pop();
  await dom.window.pollNotifications();
  if (document.querySelector('[data-open-notification="server-8"]') ||
      !document.querySelector('[data-open-notification="server-7"]')) {
    failures.push("Expected only the cleared storage warning to disappear from the open tab.");
  }
  const clientReport = {
    id: 11,
    device_id: "client-1",
    device_name: "Living Room Fire TV",
    asset_title: "Example Movie",
    kind: "movie",
    message: "Playback failed.",
    context: "HTTP 503",
    occurred_at_ms: Date.now(),
    received_at_ms: Date.now(),
    resolution_comments: null,
    resolved_at_ms: null,
    dismissed_at_ms: null,
  };
  testClientErrors = [[clientReport, { ...clientReport, id: 10 }]];
  await dom.window.refreshNotifications();
  if (document.getElementById("notificationBadge").textContent !== "3") {
    failures.push("Expected the badge to count both server groups and one open client group.");
  }
  document.querySelector('[data-resolve-error="11"]')?.click();
  if (document.getElementById("notificationResolutionFields").classList.contains("d-none")) {
    failures.push("Expected resolving a client problem to offer optional comments.");
  }
  document.getElementById("notificationResolutionComments").value = "Replaced the damaged file.";
  document.getElementById("notificationModalResolve").click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  const resolveCall = invokeCalls.find(call => call.command === "resolve_client_errors");
  if (!resolveCall || resolveCall.args.ids.join(",") !== "11,10" || resolveCall.args.comments !== "Replaced the damaged file.") {
    failures.push("Expected Mark resolved to persist optional resolution comments.");
  }
  if (!document.querySelector('[data-open-notification="client-11"]')?.closest(".notification-level-success") ||
      document.getElementById("notificationBadge").textContent !== "2") {
    failures.push("Expected a resolved client problem to remain visible with resolved status.");
  }

  // A sibling-folder extra has a catalog path and a parent key, but no
  // location relative to the feature's folder.
  testLibraryEntries = [
    { entry_key: "feature", kind: "movie", title: "Bridesmaids", year: 2011, relative_path: "Movies/Bridesmaids (2011)/Bridesmaids.mkv", genres: [], cast: [] },
    { entry_key: "extra", kind: "movie", title: "Bridesmaids Unrated - Gag Reel", relative_path: "Movies/Bridesmaids Unrated - Gag Reel (2011)/clip.mkv", extra_title: "Gag Reel", extra_type: "featurette", parent_entry_key: "feature", genres: [], cast: [] },
  ];
  dom.window.eval(`libraryEntries = ${JSON.stringify(testLibraryEntries)}; mediaSection = "browse"; browsePath = { kind: "root" }; renderMediaTab();`);
  const movieTiles = document.querySelectorAll("[data-movie]");
  if (movieTiles.length !== 1 || movieTiles[0].dataset.movie !== "feature") {
    failures.push("Expected the movie shelf to show only the feature.");
  }
  document.querySelector('[data-movie="feature"]')?.click();
  const extraRow = document.querySelector(".detail-view table tbody tr");
  const extraCells = [...(extraRow?.cells ?? [])].map(cell => cell.textContent);
  if (JSON.stringify(extraCells) !== JSON.stringify(["Featurette", "Gag Reel", testLibraryEntries[1].relative_path])) {
    failures.push("Expected the movie detail Extras table to show the sibling clip and its library path.");
  }

  // Missing artwork is counted at its real scrape granularity. Two tracks
  // in one coverless album are one missing item, and a coverless extra does
  // not make an otherwise-artworked show look incomplete.
  testLibraryEntries = [
    { entry_key: "a1t1", kind: "track", title: "One", relative_path: "Music/Artist/A1/01.flac", artist: "Artist", album: "Album One", genres: [], cast: [], has_artwork: false, like_count: 0 },
    { entry_key: "a1t2", kind: "track", title: "Two", relative_path: "Music/Artist/A1/02.flac", artist: "Artist", album: "Album One", genres: [], cast: [], has_artwork: false, like_count: 0 },
    { entry_key: "a2t1", kind: "track", title: "Three", relative_path: "Music/Artist/A2/01.flac", artist: "Artist", album: "Album Two", genres: [], cast: [], has_artwork: false, like_count: 0 },
    { entry_key: "show-episode", kind: "episode", title: "Pilot", relative_path: "Shows/Test/S01/E01.mkv", show_title: "Artwork Show", season: 1, episode: 1, genres: [], cast: [], has_artwork: true, like_count: 0 },
    { entry_key: "show-extra", kind: "episode", title: "Making Of", relative_path: "Shows/Test/Featurettes/Making Of.mkv", show_title: "Artwork Show", season: 0, extra_type: "featurette", genres: [], cast: [], has_artwork: false, like_count: 0 },
  ];
  dom.window.eval(`libraryEntries = ${JSON.stringify(testLibraryEntries)}; mediaSection = "browse"; completenessFilter = "all"; browsePath = { kind: "root" }; renderMediaTab();`);
  const missingArtwork = dom.window.eval("entriesMissingGroupArtwork(libraryEntries)");
  if (missingArtwork.count !== 2 || missingArtwork.entryKeys.size !== 3) {
    failures.push(`Expected two missing album covers covering three tracks, got ${missingArtwork.count} groups / ${missingArtwork.entryKeys.size} entries.`);
  }
  const missingArtworkOption = [...document.getElementById("mediaCompletenessFilter").options]
    .find(option => option.value === "missing_artwork");
  if (!missingArtworkOption?.textContent.includes("(2)")) {
    failures.push(`Expected the missing-artwork control to count albums, got: ${missingArtworkOption?.textContent}.`);
  }

  // Artist and album views rescrape at album granularity: one representative
  // track per album, relying on the backend to expand each representative to
  // all sibling tracks in that album.
  dom.window.eval(`browsePath = { kind: "artist", artist: "Artist" }; renderBrowse();`);
  invokeCalls.length = 0;
  document.getElementById("rescrapeArtistAlbumsBtn")?.click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  const artistAlbumKeys = invokeCalls.filter(call => call.command === "rescrape_album").map(call => call.args.entryKey);
  if (JSON.stringify(artistAlbumKeys) !== JSON.stringify(["a1t1", "a2t1"])) {
    failures.push(`Expected artist re-scrape to process one representative per album, got ${artistAlbumKeys.join(", ")}.`);
  }

  dom.window.eval(`browsePath = { kind: "album", artist: "Artist", album: "Album One" }; renderBrowse();`);
  invokeCalls.length = 0;
  document.getElementById("rescrapeAlbumBtn")?.click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  const albumKeys = invokeCalls.filter(call => call.command === "rescrape_album").map(call => call.args.entryKey);
  if (JSON.stringify(albumKeys) !== JSON.stringify(["a1t1"])) {
    failures.push(`Expected album re-scrape to invoke one album representative, got ${albumKeys.join(", ")}.`);
  }

  // Group re-scrape regression: the show action must include episodes from
  // every season, while the season action must stay scoped to only that
  // season. Both reuse the real rescrape_entry command sequentially.
  testLibraryEntries = [
    { entry_key: "s1e1", kind: "episode", title: "Pilot", relative_path: "Shows/Test/S01/E01.mkv", genres: [], cast: [], show_title: "Test Show", season: 1, episode: 1, like_count: 0 },
    { entry_key: "s1e2", kind: "episode", title: "Second", relative_path: "Shows/Test/S01/E02.mkv", genres: [], cast: [], show_title: "Test Show", season: 1, episode: 2, like_count: 0 },
    { entry_key: "s2e1", kind: "episode", title: "Return", relative_path: "Shows/Test/S02/E01.mkv", genres: [], cast: [], show_title: "Test Show", season: 2, episode: 1, like_count: 0 },
  ];
  dom.window.eval(`libraryEntries = ${JSON.stringify(testLibraryEntries)}; browsePath = { kind: "show", show: "Test Show" }; renderMediaTab();`);
  invokeCalls.length = 0;
  document.getElementById("rescrapeShowBtn")?.click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  const showKeys = invokeCalls.filter(call => call.command === "rescrape_entry").map(call => call.args.entryKey);
  if (JSON.stringify(showKeys) !== JSON.stringify(["s1e1", "s1e2", "s2e1"])) {
    failures.push(`Expected show re-scrape to process every season in order, got ${showKeys.join(", ")}.`);
  }

  dom.window.eval(`browsePath = { kind: "season", show: "Test Show", season: 1 }; renderBrowse();`);
  invokeCalls.length = 0;
  document.getElementById("rescrapeSeasonBtn")?.click();
  await new Promise((resolve) => setTimeout(resolve, 50));
  const seasonKeys = invokeCalls.filter(call => call.command === "rescrape_entry").map(call => call.args.entryKey);
  if (JSON.stringify(seasonKeys) !== JSON.stringify(["s1e1", "s1e2"])) {
    failures.push(`Expected season re-scrape to process only that season, got ${seasonKeys.join(", ")}.`);
  }

  // Permanent deletion must be gated behind the real modal: opening the
  // Manage panel and clicking Delete does no destructive work until the
  // explicit confirmation button is clicked.
  testLibraryEntries = [{
    entry_key: "delete-me", kind: "movie", title: "Delete Me", relative_path: "Movies/Delete Me.mkv",
    size: 1024, genres: [], cast: [], has_artwork: false, like_count: 0,
  }];
  dom.window.eval(`libraryEntries = ${JSON.stringify(testLibraryEntries)}; mediaSection = "table"; openManageKey = null; renderMediaTab();`);
  document.querySelector('[data-manage="delete-me"]')?.click();
  invokeCalls.length = 0;
  document.getElementById("deleteAssetBtn")?.click();
  if (document.getElementById("deleteAssetModalBackdrop").classList.contains("d-none")) {
    failures.push("Expected Delete asset to open a confirmation modal.");
  }
  if (invokeCalls.some(call => call.command === "delete_asset")) {
    failures.push("Expected opening the delete modal not to delete anything before confirmation.");
  }
  const deleteItems = document.getElementById("deleteAssetModalItems").textContent;
  if (!/artwork/.test(deleteItems) || !/subtitles/.test(deleteItems) || !/preview images/.test(deleteItems)
      || !document.querySelector(".delete-asset-warning")?.textContent.includes("This cannot be undone.")) {
    failures.push("Expected the delete modal to explain which companion files will be removed.");
  }
  document.getElementById("deleteAssetModalConfirm").click();
  await new Promise((resolve) => setTimeout(resolve, 25));
  const deleteCall = invokeCalls.find(call => call.command === "delete_asset");
  if (!deleteCall || deleteCall.args.entryKey !== "delete-me") {
    failures.push("Expected confirming deletion to invoke delete_asset for the selected entry.");
  }
  if (!document.getElementById("deleteAssetModalBackdrop").classList.contains("d-none")) {
    failures.push("Expected a successful deletion to close the confirmation modal.");
  }

  const visible = selector => !document.querySelector(selector).classList.contains("d-none");
  if (visible("#mediaToolsBanner")) failures.push("Expected healthy media tools to keep the banner hidden.");
  testHasMediaRoots = false;
  for (const platform of ["windows", "linux"]) {
    testPlatform = platform;
    await dom.window.boot();
    // The capability check runs independently of onboarding.
    await new Promise(resolve => setImmediate(resolve));
    const windows = platform === "windows";
    if (visible("#onboardNetworkRootBtn") !== windows ||
        visible("#connectNetworkRootBtn") !== windows ||
        visible("[data-mounted-share-help]") === windows ||
        visible("#tabPanel-settings [data-macos-only]") ||
        !visible("#startAtLoginPanel")) {
      failures.push(`Expected platform-specific setup and settings for ${platform}.`);
    }
    const startAtLogin = document.getElementById("startAtLoginCheck");
    invokeCalls.length = 0;
    startAtLogin.click();
    if (!invokeCalls.some(call => call.command === "plugin:autostart|enable")) {
      failures.push(`Expected the start-at-login toggle to enable startup on ${platform}.`);
    }
    await new Promise(resolve => setImmediate(resolve));
  }

  const downloadDestinations = {
    windows: "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
    linux: "https://ffmpeg.org/download.html#build-linux",
    macos: "https://formulae.brew.sh/formula/ffmpeg",
  };
  for (const [platform, url] of Object.entries(downloadDestinations)) {
    testPlatform = platform;
    testMediaTools = { ffmpeg: "incompatible", ffprobe: false };
    await dom.window.boot();
    await new Promise(resolve => setImmediate(resolve));
    if (!visible("#mediaToolsBanner") || !visible("#onboardFolderView") ||
        !document.getElementById("mediaToolsStatus").textContent.includes("libx264") ||
        !document.getElementById("mediaToolsStatus").textContent.includes("ffprobe")) {
      failures.push(`Expected a persistent media tools banner during ${platform} onboarding.`);
    }
    invokeCalls.length = 0;
    document.getElementById("downloadMediaToolsBtn").click();
    if (!invokeCalls.some(call => call.command === "open_external_url" && call.args.url === url)) {
      failures.push(`Expected the FFmpeg download for ${platform}.`);
    }
    testMediaTools = { ffmpeg: "available", ffprobe: true };
    document.getElementById("recheckMediaToolsBtn").click();
    await new Promise(resolve => setImmediate(resolve));
    if (visible("#mediaToolsBanner")) {
      failures.push(`Expected the banner to clear after a successful recheck on ${platform}.`);
    }
  }

  dom.window.close();

  if (failures.length > 0) {
    console.error("FAIL: boot_order.test.js\n  " + failures.join("\n  "));
    process.exitCode = 1;
  } else {
    console.log("PASS: boot_order.test.js -- boot() reached the dashboard with no ReferenceError, even with invoke() resolving instantly.");
  }
}

main().catch((err) => {
  console.error("FAIL: boot_order.test.js threw while running the test itself:", err);
  process.exitCode = 1;
});
