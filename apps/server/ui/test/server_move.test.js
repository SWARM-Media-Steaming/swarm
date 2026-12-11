#!/usr/bin/env node
//
// Issue #596: moving the server to another computer. Loads the real
// index.html and scripts in jsdom (same approach as account_gate.test.js)
// with invoke()/listen() stubs the test controls, and walks both computers'
// screens: receiving, sending, choosing folders, stopping, and the choices
// left when the connection drops mid-switch.
//
// Run: cd apps/server/ui/test && npm install && npm test

const { JSDOM } = require("jsdom");
const fs = require("fs");
const path = require("path");

const UI_DIR = path.join(__dirname, "..");
const tick = (ms = 30) => new Promise(resolve => setTimeout(resolve, ms));
const failures = [];
let scenario = "";
const expect = (condition, message) => { if (!condition) failures.push(`${scenario}: ${message}`); };

class FakeIntersectionObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

const idle = { role: null, phase: "idle", message: "", addresses: [], roots: [], done_bytes: 0, total_bytes: 0 };
const clear = { state: "clear", moved_in: null };
const view = (status = {}, standing = clear, active = true) => ({ status: { ...idle, ...status }, standing, active });

/** A dashboard whose backend answers `state.move` to move_status. */
async function open(state) {
  const calls = [];
  const listeners = {};
  const confirms = [];
  const html = fs.readFileSync(path.join(UI_DIR, "index.html"), "utf8");
  const answer = (command, args) => {
    calls.push({ command, args });
    if (state.answers && command in state.answers) {
      const value = state.answers[command];
      return typeof value === "function" ? value(args) : value;
    }
    switch (command) {
      case "get_account_status":
        return state.account || { phase: "signed_in", email: "owner@example.com", is_admin: false };
      case "get_settings":
        return {
          media_roots: state.fresh ? [] : [{ label: "test", path: "/tmp/swarm-move-test" }],
          desktop_platform: state.platform || "macos",
          app_version: "1.2.3",
          tour_seen: true,
        };
      case "move_status": return state.move;
      case "move_dismiss":
        state.move = view({}, state.move.standing, false);
        return state.move;
      case "check_media_tools": return { ffmpeg: "available", ffprobe: true };
      case "get_swarm_link_status": return { state: "not_linked", dependents: [], needs_attention: false };
      case "get_swarm_link": return null;
      case "notification_count":
      case "client_error_count": return 0;
      default: return [];
    }
  };
  const dom = new JSDOM(html, {
    url: `file://${path.join(UI_DIR, "index.html")}`,
    runScripts: "dangerously",
    resources: "usable",
    pretendToBeVisual: true,
    beforeParse(window) {
      window.__TAURI__ = {
        core: { invoke: async (command, args) => answer(command, args) },
        event: { listen: async (name, handler) => { listeners[name] = handler; return () => {}; } },
      };
      window.confirm = text => { confirms.push(text); return state.confirm !== false; };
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
  await tick(150);
  const { document } = dom.window;
  const $ = id => document.getElementById(id);
  return {
    dom, document, calls, confirms, $,
    visible: id => {
      for (let el = $(id); el; el = el.parentElement) if (el.classList.contains("d-none")) return false;
      return true;
    },
    text: id => $(id).textContent,
    toasts: () => [...document.querySelectorAll(".toast .toast-message")].map(el => el.textContent),
    called: command => calls.filter(call => call.command === command),
    click: async id => { (typeof id === "string" ? $(id) : id).click(); await tick(); },
    emit: async next => { state.move = next; listeners["move-status"]({ payload: next }); await tick(); },
    emitAccount: async payload => { listeners["account-status"]({ payload }); await tick(); },
  };
}

async function receivingDuringFirstRunSetup() {
  scenario = "receive";
  const state = { fresh: true, move: view({}, clear, false) };
  state.answers = {
    move_receive_start: () => {
      state.move = view({
        role: "receive", phase: "waiting", message: "Waiting for the other computer.", can_cancel: true,
        code: "1234 5678", code_expires_at_ms: Date.now() + 600000, addresses: ["192.168.1.20"],
      });
    },
    move_check_folders: ({ rootMap }) => Object.entries(rootMap).map(([label, folder]) => ({
      label, path: folder, available: folder === "/good",
    })),
    pick_folder_path: "/good",
    move_connect_share: "/Volumes/media",
  };
  const ui = await open(state);
  expect(ui.visible("onboardFolderView"), "a fresh computer starts with setup");
  await ui.click("onboardReceiveBtn");
  expect(ui.visible("moveView") && !ui.visible("onboardFolderView"), "shows the receive screen");
  expect(ui.visible("moveCodeBox") && ui.text("moveCodeValue") === "1234 5678", "shows the code");
  expect(/192\.168\.1\.20/.test(ui.text("moveCodeHelp")), "shows the address to type");
  expect(ui.visible("moveCancelBtn") && !ui.visible("moveFolders"), "only the code is shown");

  await ui.emit(view({ role: "receive", phase: "waiting", message: "A wrong code was entered. 4 tries left.", code: "1234 5678", can_cancel: true }));
  expect(/4 tries left/.test(ui.text("moveCodeHelp")), "says that a wrong code was entered");

  await ui.emit(view({ role: "receive", phase: "copying", message: "Copying from Old Mac.", done_bytes: 25e7, total_bytes: 1e9, can_cancel: true }));
  expect(ui.text("moveCodeValue") === "" && !ui.visible("moveCodeBox"), "the used code is gone");
  expect(ui.visible("moveProgress") && /^25% · 250 MB of 1\.0 GB$/.test(ui.text("moveProgressText")), `progress: ${ui.text("moveProgressText")}`);
  expect(ui.$("moveProgressBar").getAttribute("aria-valuenow") === "25", "progress is announced");

  const roots = [
    { label: "Movies", path: "/Volumes/media/Movies", asset_type: "movies", share: "smb://ann@nas/media" },
    { label: `TV <b>"x"`, path: "/tv", asset_type: "shows", share: null },
  ];
  const shares = view({ role: "receive", phase: "shares", message: "Everything is copied.", peer_name: "Old Mac", roots, can_cancel: true, keeps_safety_copy: true });
  await ui.emit(shares);
  expect(ui.visible("moveFolders") && ui.visible("moveSwitchBtn") && ui.visible("moveSafetyNote"), "asks for the folders");
  const rows = [...ui.document.querySelectorAll("#moveFolderList .import-root-row")];
  expect(rows.length === 2 && !ui.document.querySelector("#moveFolderList b"), "lists every folder, escaped");
  expect(rows[0].querySelector("input").value === "/Volumes/media/Movies", "starts from the old path");
  expect(!rows[0].querySelector("[data-connect]").classList.contains("d-none"), "offers to connect a share");
  expect(rows[1].querySelector("[data-connect]").classList.contains("d-none"), "only where there is one");
  expect(/cannot read/.test(rows[0].textContent), "says what cannot be read");
  expect(ui.visible("moveSkipFolders"), "offers to continue without it");

  await ui.click(rows[0].querySelector("[data-browse]"));
  expect(rows[0].querySelector("input").value === "/good" && /Ready/.test(rows[0].textContent), "a readable folder is ready");
  // Progress events must not wipe what was typed.
  await ui.emit({ ...shares, status: { ...shares.status, message: "Still here." } });
  expect(ui.document.querySelector("#moveFolderList input").value === "/good", "keeps the choice");

  state.answers.move_receive_switch = () => { throw "This computer cannot read: TV."; };
  state.confirm = false;
  await ui.click("moveSwitchBtn");
  expect(ui.confirms.length === 1 && /Old Mac stops being the server/.test(ui.confirms[0]), "asks before switching");
  expect(ui.called("move_receive_switch").length === 0, "declining does nothing");
  state.confirm = true;
  await ui.click("moveSwitchBtn");
  expect(ui.called("move_receive_switch").at(-1).args.skipUnreachable === false, "blocks by default");
  expect(ui.toasts().some(text => /cannot read: TV/.test(text)) && ui.visible("moveFolders"), "a refusal leaves the list open");
  ui.$("moveSkipCheckbox").checked = true;
  state.answers.move_receive_switch = null;
  await ui.click("moveSwitchBtn");
  const sent = ui.called("move_receive_switch").at(-1).args;
  expect(sent.skipUnreachable === true && sent.rootMap.Movies === "/good" && sent.rootMap[`TV <b>"x"`] === "/tv", "sends the choices");

  await ui.emit(view({ role: "receive", phase: "switching", message: "Switching over.", can_cancel: false }));
  expect(!ui.visible("moveCancelBtn") && ui.visible("moveProgress"), "no way back once switching");
  await ui.emit(view({ role: "receive", phase: "done", message: "Restarting SWARM to take over." }, clear, false));
  expect(/Restarting/.test(ui.text("moveTitle")), "restarts");
  ui.dom.window.close();
}

async function cancellingAndFailing() {
  scenario = "stop";
  const state = { move: view({}, clear, false) };
  state.answers = {
    move_receive_start: () => { state.move = view({ role: "receive", phase: "waiting", code: "1111 2222", can_cancel: true }); },
    move_cancel: () => { state.move = view({ role: "receive", phase: "cancelled" }, clear, false); },
  };
  const ui = await open(state);
  expect(ui.visible("dashView"), "starts on the dashboard");
  await ui.click("moveReceiveOpenBtn");
  expect(ui.visible("moveView"), "receives from Settings too");
  await ui.click("moveCancelBtn");
  expect(ui.called("move_cancel").length === 1, "cancels");
  await ui.emit(state.move);
  expect(ui.visible("dashView") && !ui.visible("moveView"), "cancelling goes straight back");

  await ui.click("moveReceiveOpenBtn");
  await ui.emit(view({ role: "receive", phase: "failed", message: "The code expired." }, clear, false));
  expect(/The code expired/.test(ui.text("moveMessage")) && /Nothing on this computer changed/.test(ui.text("moveNote")), "explains a failure");
  await ui.click("moveAgainBtn");
  expect(ui.visible("moveCodeBox"), "shows a new code");

  // Signing out wins over a move in progress.
  await ui.emitAccount({ phase: "signed_out" });
  await ui.emit(view({ role: "receive", phase: "copying", message: "Copying.", total_bytes: 10 }));
  expect(ui.visible("accountGateView") && !ui.visible("moveView"), "the sign-in screen stays");
  ui.dom.window.close();
}

async function sending() {
  scenario = "send";
  const state = { move: view({}, clear, false) };
  state.answers = {
    move_find_receivers: [{ name: "New <PC>", address: "192.168.1.30" }],
    move_send_start: () => { throw "Enter the 8-digit code shown on the other computer."; },
  };
  const ui = await open(state);
  await ui.click("moveSendOpenBtn");
  expect(ui.visible("moveSendForm") && ui.visible("moveSendBtn"), "asks where to move");
  expect(ui.document.querySelector("#moveReceiverList button").textContent === "New <PC>", "lists waiting computers");
  expect(ui.$("moveAddress").value === "192.168.1.30", "picks the only one");
  await ui.click("moveSendBtn");
  expect(ui.toasts().some(text => /8-digit code/.test(text)) && ui.visible("moveSendForm"), "a bad code leaves the form open");
  state.answers.move_send_start = () => { state.move = view({ role: "send", phase: "connecting", message: "Connecting.", can_cancel: true }); };
  ui.$("moveCode").value = "1234 5678";
  await ui.click("moveSendBtn");
  const sent = ui.called("move_send_start").at(-1).args;
  expect(sent.address === "192.168.1.30" && sent.code === "1234 5678", "sends what was typed");
  expect(ui.visible("moveProgress") && ui.$("moveCode").value === "", "shows progress and forgets the code");
  await ui.emit(view({ role: "send", phase: "shares", message: "Copied. Continue on New PC.", can_cancel: true }));
  expect(!ui.visible("moveFolders") && /Continue on New PC/.test(ui.text("moveMessage")), "folders are chosen on the other computer");
  await ui.emit(view({ role: "send", phase: "failed", message: "That code is not right." }, clear, false));
  expect(/running as before/.test(ui.text("moveNote")), "this server still runs");
  await ui.click("moveAgainBtn");
  expect(ui.visible("moveSendForm"), "try again goes back to the form");
  await ui.click("moveCloseBtn");
  expect(ui.visible("dashView"), "back to the dashboard");
  ui.dom.window.close();
}

async function afterwards() {
  for (const [standing, buttons, choose] of [
    [{ state: "moved_out", name: "New PC", at_ms: 1750000000000 }, ["moveUseThisBtn", "moveReceiveBackBtn"], "moveUseThisBtn"],
    [{ state: "send_in_doubt", name: "New PC" }, ["moveUseThisBtn", "moveUseOtherBtn"], "moveUseOtherBtn"],
    [{ state: "receive_in_doubt", name: "Old Mac" }, ["moveUseThisBtn", "moveUseOtherBtn"], "moveUseThisBtn"],
    [{ state: "install_pending", name: "Old Mac" }, ["moveUseThisBtn", "moveUseOtherBtn"], "moveUseOtherBtn"],
    [{ state: "running_elsewhere", name: "Old Mac" }, ["moveUseThisBtn", "moveUseOtherBtn", "moveReceiveBackBtn"], "moveUseOtherBtn"],
  ]) {
    scenario = standing.state;
    const state = { move: view({}, standing, false), confirm: false };
    state.answers = { move_resolve: () => { throw "New PC is running this server right now."; } };
    const ui = await open(state);
    expect(ui.visible("moveView") && !ui.visible("dashView"), "is shown instead of the dashboard");
    expect(ui.called("get_status").length === 0, "nothing tries to start the server");
    for (const id of buttons) expect(ui.visible(id), `${id} is offered`);
    expect(!ui.visible("moveCancelBtn") && !ui.visible("moveProgress"), "nothing else is");
    await ui.click(choose);
    expect(ui.confirms.length === 1 && ui.called("move_resolve").length === 0, "asks first");
    state.confirm = true;
    await ui.click(choose);
    expect(ui.called("move_resolve").at(-1).args.useThisComputer === (choose === "moveUseThisBtn"), "passes the choice on");
    expect(ui.toasts().some(text => /running this server right now/.test(text)), "says why not");
    expect(ui.visible("moveView"), "and stays");
    ui.dom.window.close();
  }

  scenario = "signed out first";
  const state = { move: view({}, { state: "moved_out", name: "New PC", at_ms: 1 }, false), account: { phase: "signed_out" } };
  let ui = await open(state);
  expect(ui.visible("accountGateView") && !ui.visible("moveView"), "sign-in comes first");
  await ui.emitAccount({ phase: "signed_in", email: "owner@example.com" });
  await tick(100);
  expect(ui.visible("moveView"), "then the move");
  ui.dom.window.close();

  scenario = "found running elsewhere";
  const twin = { move: view({}, clear, false) };
  ui = await open(twin);
  expect(ui.visible("dashView"), "nothing on record, so the dashboard opens");
  // What starting the server then finds out.
  twin.move = view({}, { state: "running_elsewhere", name: "Old Mac" }, false);
  ui.dom.window.showToast("server_moved", "error");
  await tick();
  expect(ui.visible("moveView") && /Old Mac is running this server/.test(ui.text("moveTitle")), "the move screen explains");
  expect(ui.toasts().length === 0, "rather than an error code");
  twin.answers = { move_resolve: () => (twin.move = view({}, { state: "moved_out", name: "Old Mac", at_ms: 1 }, false)) };
  await ui.click("moveUseOtherBtn");
  expect(/moved to Old Mac/.test(ui.text("moveTitle")), "leaving it there settles it");
  ui.dom.window.close();

  scenario = "moved in";
  const moved = { state: "clear", moved_in: { from: "Old Mac", at_ms: 1750000000000, previous: "/x" } };
  ui = await open({ move: view({}, moved, false) });
  expect(ui.visible("dashView"), "the dashboard opens as usual");
  expect(!ui.$("movedInBox").classList.contains("d-none") && /Old Mac/.test(ui.text("movedInText")), "Settings offers the way back");
  await ui.click("moveUndoBtn");
  expect(ui.confirms.length === 1 && ui.called("move_undo").length === 1, "goes back after asking");
  ui.dom.window.close();

  scenario = "nothing kept";
  ui = await open({ move: view({}, { state: "clear", moved_in: { from: "Old Mac", at_ms: 1, previous: null } }, false) });
  expect(ui.$("movedInBox").classList.contains("d-none"), "no way back without a previous setup");
  ui.dom.window.close();
}

(async () => {
  await receivingDuringFirstRunSetup();
  await cancellingAndFailing();
  await sending();
  await afterwards();
  if (failures.length) {
    console.error(`FAIL\n${failures.join("\n")}`);
    process.exit(1);
  }
  console.log("PASS: moving a server between computers");
  process.exit(0);
})().catch(error => {
  console.error("FAIL", scenario, error);
  process.exit(1);
});
