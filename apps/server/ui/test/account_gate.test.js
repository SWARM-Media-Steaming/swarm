#!/usr/bin/env node
//
// Issue #593: signing out stops the media server at once, so the dashboard
// must warn before it happens and must leave the dashboard for the sign-in
// screen afterwards. The same screen must appear on its own when the
// backend's periodic recheck finds the sign-in rejected (signed out from the
// account page, or the account disabled) -- the backend emits
// "account-status" and has already stopped the server.
//
// Loads the real index.html and scripts in jsdom (same approach as
// boot_order.test.js) with invoke()/listen() stubs the test controls.
//
// Run: cd apps/server/ui/test && npm install && npm test

const { JSDOM } = require("jsdom");
const fs = require("fs");
const path = require("path");

const UI_DIR = path.join(__dirname, "..");
const invokeCalls = [];
const listeners = {};
let confirmAnswer = false;
const confirmPrompts = [];

function invokeStub(command) {
  invokeCalls.push(command);
  switch (command) {
    case "get_account_status":
      return { phase: "signed_in", email: "owner@example.com", is_admin: false };
    case "account_sign_out":
      return { phase: "signed_out", email: null, message: null };
    case "get_settings":
      return {
        media_roots: [{ label: "test", path: "/tmp/swarm-account-gate-test" }],
        desktop_platform: "macos",
        has_tmdb_key: false,
        streaming_upload_budget_enabled: true,
        artwork_disk_cache_enabled: true,
        local_transcription_enabled: false,
        transcription_pause_while_streaming: true,
        transcription_skip_if_subtitles_exist: false,
        mcp_port: 7890,
        mcp_access_token: null,
        auto_library_watch_enabled: true,
      };
    case "check_media_tools":
      return { ffmpeg: "available", ffprobe: true };
    case "get_swarm_link_status":
      return { state: "not_linked", dependents: [], needs_attention: false };
    case "get_swarm_link":
      return null;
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

const tick = (ms = 30) => new Promise((resolve) => setTimeout(resolve, ms));

async function main() {
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const failures = [];
  const expect = (condition, message) => { if (!condition) failures.push(message); };

  const dom = new JSDOM(html, {
    url: `file://${path.join(UI_DIR, "index.html")}`,
    runScripts: "dangerously",
    resources: "usable",
    pretendToBeVisual: true,
    beforeParse(window) {
      window.__TAURI__ = {
        core: { invoke: (command, args) => Promise.resolve(invokeStub(command, args)) },
        event: {
          listen: (name, handler) => {
            listeners[name] = handler;
            return Promise.resolve(() => {});
          },
        },
      };
      window.confirm = (text) => {
        confirmPrompts.push(text);
        return confirmAnswer;
      };
      window.IntersectionObserver = FakeIntersectionObserver;
      window.HTMLCanvasElement.prototype.getContext = () => ({
        setTransform() {}, clearRect() {}, beginPath() {}, moveTo() {}, lineTo() {},
        stroke() {}, fill() {}, closePath() {}, arc() {}, fillText() {},
      });
      window.navigator.clipboard = { writeText: () => Promise.resolve() };
    },
  });
  dom.window.console.error = () => {};
  if (dom.window.document.readyState !== "complete") {
    await new Promise(resolve => dom.window.addEventListener("load", resolve, { once: true }));
  }
  await tick(250);

  const { document } = dom.window;
  const visible = (id) => !document.getElementById(id).classList.contains("d-none");
  const toasts = () => [...document.querySelectorAll(".toast .toast-message")].map((el) => el.textContent);
  const signOut = document.getElementById("accountSignOutBtn");

  expect(visible("dashView"), "Expected the dashboard once the sign-in is verified.");
  expect(visible("accountFoot"), "Expected the signed-in account in the sidebar.");

  // 1. Declining the warning keeps everything running.
  invokeCalls.length = 0;
  confirmAnswer = false;
  signOut.click();
  await tick(60);
  expect(confirmPrompts.length === 1, "Sign out must ask before stopping the server.");
  expect(/stops right away/.test(confirmPrompts[0] || "") && /TVs stops/.test(confirmPrompts[0] || ""),
    `The warning must say that playback stops; got: ${confirmPrompts[0]}`);
  expect(!invokeCalls.includes("account_sign_out"), "Declining the warning must not sign out.");
  expect(visible("dashView"), "Declining the warning must leave the dashboard.");

  // 2. Accepting signs out, says the server stopped, and shows sign-in.
  confirmAnswer = true;
  signOut.click();
  await tick(60);
  expect(invokeCalls.includes("account_sign_out"), "Accepting the warning must invoke account_sign_out.");
  expect(visible("accountGateView") && !visible("dashView"), "Expected the sign-in screen after signing out.");
  expect(toasts().some((t) => /media server has stopped/.test(t)),
    `Expected a toast saying the server stopped; got: ${toasts().join(" | ")}`);
  expect(!toasts().some((t) => /after SWARM restarts/.test(t)), "The old 'after SWARM restarts' wording must be gone.");
  expect(!visible("accountFoot"), "The sidebar must stop showing the account once signed out.");

  // 3. A rejected recheck (backend event) while the dashboard is up shows the
  //    matching screen without any click.
  const statusListener = listeners["account-status"];
  expect(typeof statusListener === "function", "Expected the page to listen for account-status.");
  if (statusListener) {
    // Back to a signed-in dashboard first, as after a sign-in.
    document.getElementById("accountGateView").classList.add("d-none");
    document.getElementById("dashView").classList.remove("d-none");
    statusListener({ payload: { phase: "disabled", email: null, message: null } });
    await tick(30);
    expect(visible("accountGateView") && !visible("dashView"), "Expected the sign-in screen after a 403 recheck.");
    expect(document.getElementById("accountGateTitle").textContent === "Account disabled",
      `Expected the disabled screen; got: ${document.getElementById("accountGateTitle").textContent}`);

    statusListener({ payload: { phase: "signed_out", email: null, message: "This computer was signed out of SWARM, so the media server stopped. Sign in again to start it." } });
    await tick(30);
    expect(document.getElementById("accountGateTitle").textContent === "Sign in to SWARM", "Expected the signed-out screen after a 401 recheck.");
    expect(/media server stopped/.test(document.getElementById("accountGateMessage").textContent), "Expected the backend's reason on the signed-out screen.");
    expect(visible("accountSignInBtn"), "Expected the sign-in button on the signed-out screen.");
  }

  // 4. A failed dashboard call caused by the stop returns to the gate without
  //    contacting SWARM again (refresh=false).
  invokeCalls.length = 0;
  dom.window.showToast("account_required", "error");
  await tick(30);
  expect(invokeCalls.includes("get_account_status"), "account_required must re-read the account status.");
  expect(!toasts().some((t) => t.includes("account_required")), "The raw account_required code must never be shown.");

  dom.window.close();

  if (failures.length > 0) {
    console.error("FAIL: account_gate.test.js\n  " + failures.join("\n  "));
    process.exitCode = 1;
  } else {
    console.log("PASS: account_gate.test.js -- sign-out warns first, stops, and shows sign-in; a rejected recheck shows the right screen.");
  }
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
