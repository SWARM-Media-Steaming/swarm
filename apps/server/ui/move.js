// ---- Moving this server to another computer (issue #596) -------------------
// One full-screen view (#moveView) covers the whole move on both computers:
// showing the code, copying, choosing folders, and what is left to decide if
// the connection drops mid-switch. `move_status` (and the `move-status`
// event) says where things stand; `moveScreen` turns that into what to show.

let moveView = null; // latest answer from the backend
let moveFormOpen = false; // choosing where to send this server
let moveReturnTo = null; // the view to go back to
let moveFoldersShown = null; // which move the folder list was built for

const moveEl = id => document.getElementById(id);
const moveDate = ms => new Date(ms).toLocaleDateString(undefined, { dateStyle: "medium" });

/** What to show: title, message, and the ids of the parts that belong to it. */
function moveScreen(view) {
  const status = view.status || {};
  const standing = view.standing || {};
  const name = standing.name || status.peer_name || "the other computer";
  if (view.active) {
    const parts = status.can_cancel ? ["moveCancelBtn"] : [];
    if (status.phase === "waiting") {
      return {
        title: "Receive from another server",
        message: "On the computer that runs your server now, open Settings, go to Move to another machine, and type this code.",
        parts: ["moveCodeBox", "moveCodeHelp", ...parts],
      };
    }
    if (status.role === "receive" && status.phase === "shares") {
      return {
        title: "Choose your media folders",
        message: status.message,
        parts: ["moveFolders", "moveSwitchBtn", ...parts],
      };
    }
    return {
      title: status.role === "receive" ? "Receiving your server" : "Moving your server",
      message: status.message,
      parts: ["moveProgress", ...parts],
    };
  }
  if (status.phase === "failed" || status.phase === "cancelled") {
    return {
      title: status.phase === "failed" ? "The move stopped" : "Move cancelled",
      message: status.phase === "failed" ? status.message : "",
      note: status.role === "send"
        ? "This server is running as before."
        : "Nothing on this computer changed.",
      parts: ["moveAgainBtn", "moveCloseBtn"],
    };
  }
  if (status.phase === "done" || status.phase === "in_doubt") {
    return { title: "Restarting SWARM", message: status.message, parts: ["moveProgress"] };
  }
  if (moveFormOpen) {
    return {
      title: "Move to another machine",
      message: "On the other computer, open SWARM, sign in to the same account, and choose Receive from another server.",
      parts: ["moveSendForm", "moveSendBtn", "moveCloseBtn"],
    };
  }
  switch (standing.state) {
    case "moved_out":
      return {
        title: `This server moved to ${name}`,
        message: `It moved on ${moveDate(standing.at_ms)}. Everything is still on this computer, but its server stays off so that two computers never run it at once.`,
        parts: ["moveUseThisBtn", "moveReceiveBackBtn"],
        useThis: "Start this server again…",
      };
    case "send_in_doubt":
    case "receive_in_doubt":
      return {
        title: "Which computer should run this server?",
        message: `The connection to ${name} was lost during the switch, so both computers are off until you choose. Choose the same computer on both.`,
        parts: ["moveUseThisBtn", "moveUseOtherBtn"],
        useThis: "Use this computer",
        useOther: `Use ${name}`,
      };
    case "running_elsewhere":
      return {
        title: `${name} is running this server`,
        message: `Both computers have a copy of this server, and only one may run it. To run it here, quit SWARM on ${name} first.`,
        parts: ["moveUseThisBtn", "moveUseOtherBtn", "moveReceiveBackBtn"],
        useThis: "Try again",
        useOther: `Leave it on ${name}`,
      };
    case "install_pending":
      return {
        title: "The move is not finished",
        message: "SWARM could not put the server in place on this computer. Your data is safe.",
        parts: ["moveUseThisBtn", "moveUseOtherBtn"],
        useThis: "Try again",
        useOther: "Keep this computer as it was",
      };
    default:
      return null;
  }
}

const MOVE_PARTS = [
  "moveCodeBox", "moveCodeHelp", "moveProgress", "moveFolders", "moveSendForm", "moveSendBtn",
  "moveSwitchBtn", "moveUseThisBtn", "moveUseOtherBtn", "moveReceiveBackBtn", "moveAgainBtn",
  "moveCancelBtn", "moveCloseBtn",
];

/**
 * Show the move, or leave its view. Returns whether there is one to show.
 * `booting` shows it over anything; otherwise the sign-in screen stays.
 */
function renderMove(view, booting = false) {
  moveView = view;
  renderMovedIn(view.standing);
  const screen = moveScreen(view);
  if (!screen) {
    if (!moveEl("moveView").classList.contains("d-none")) {
      leaveMove().catch(err => showToast(String(err), "error"));
    }
    return false;
  }
  const status = view.status || {};
  const signingIn = !moveEl("accountGateView").classList.contains("d-none");
  if (moveEl("moveView").classList.contains("d-none") && (booting || !signingIn)) {
    moveReturnTo = ["dashView", "onboardFolderView"].find(id => !moveEl(id).classList.contains("d-none")) || null;
    show("moveView");
    moveEl("moveTitle").focus();
  }
  // Only real changes, so a screen reader is not read the same line again.
  const set = (id, text) => { if (moveEl(id).textContent !== text) moveEl(id).textContent = text; };
  set("moveTitle", screen.title);
  set("moveMessage", screen.message || "");
  set("moveNote", screen.note || "");
  moveEl("moveNote").classList.toggle("d-none", !screen.note);
  set("moveUseThisBtn", screen.useThis || "");
  set("moveUseOtherBtn", screen.useOther || "");
  for (const id of MOVE_PARTS) moveEl(id).classList.toggle("d-none", !screen.parts.includes(id));

  set("moveCodeValue", status.code || "");
  if (status.phase === "waiting") {
    const until = status.code_expires_at_ms
      ? new Date(status.code_expires_at_ms).toLocaleTimeString(undefined, { timeStyle: "short" })
      : "";
    set("moveCodeHelp", [
      status.addresses?.length ? `If it does not find this computer, type the address ${status.addresses[0]}.` : "",
      until ? `The code works once, until ${until}.` : "",
      status.message,
    ].filter(Boolean).join(" "));
  }
  const percent = status.total_bytes ? Math.min(100, Math.floor(status.done_bytes * 100 / status.total_bytes)) : 0;
  const copying = status.phase === "copying";
  moveEl("moveProgressFill").style.width = `${copying ? percent : status.phase === "connecting" ? 0 : 100}%`;
  moveEl("moveProgressBar").setAttribute("aria-valuenow", String(copying ? percent : 100));
  set("moveProgressText", copying ? `${percent}% · ${moveSize(status.done_bytes)} of ${moveSize(status.total_bytes)}` : "");
  if (screen.parts.includes("moveFolders")) buildMoveFolders(status);
  else moveFoldersShown = null;
  return true;
}

function moveSize(bytes) {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil((bytes || 0) / 1e6)} MB`;
}

async function refreshMove(booting = false) {
  const view = await invoke("move_status");
  // Anything else is a build (or test) without moves.
  return view?.standing ? renderMove(view, booting) : false;
}

/** For boot(): show an unfinished or finished move instead of the dashboard. */
async function showMoveAtBoot() {
  try {
    return await refreshMove(true);
  } catch (err) {
    showToast(String(err), "error");
    return false;
  }
}

async function leaveMove() {
  moveFormOpen = false;
  const back = moveReturnTo;
  moveReturnTo = null;
  if (back) {
    show(back);
    return;
  }
  // The move was showing since startup, so nothing else has loaded yet.
  await boot();
}

/** Put away a move that ended and go back to where the user was. */
async function closeMove() {
  moveFormOpen = false;
  renderMove(await invoke("move_dismiss"));
}

/** Run a button's command, reporting whatever goes wrong. */
async function moveAction(button, action) {
  button.disabled = true;
  try {
    await action();
  } catch (err) {
    showToast(String(err), "error", { duration: 9000 });
  } finally {
    button.disabled = false;
  }
}

function onMoveClick(id, action) {
  const button = moveEl(id);
  button.addEventListener("click", () => moveAction(button, action));
}

listen("move-status", ({ payload }) => {
  // Cancelling goes straight back rather than asking for another click.
  if (!payload.active && payload.status?.phase === "cancelled") {
    moveFormOpen = false;
    void closeMove().catch(err => showToast(String(err), "error"));
    return;
  }
  renderMove(payload);
});

// ---- receiving ----

async function startReceiving() {
  await invoke("move_receive_start");
  await refreshMove();
}
onMoveClick("moveReceiveOpenBtn", startReceiving);
onMoveClick("onboardReceiveBtn", startReceiving);
onMoveClick("moveReceiveBackBtn", startReceiving);
onMoveClick("moveCancelBtn", () => invoke("move_cancel"));
onMoveClick("moveCloseBtn", closeMove);
onMoveClick("moveAgainBtn", async () => {
  const receiving = moveView?.status?.role === "receive";
  await invoke("move_dismiss");
  if (receiving) await startReceiving();
  else await openMoveForm();
});

function moveRootMap() {
  const map = {};
  for (const input of document.querySelectorAll("#moveFolderList .import-root-path")) {
    map[input.dataset.rootLabel] = input.value.trim();
  }
  return map;
}

/** Ask this computer which of the chosen folders it can read. */
async function checkMoveFolders() {
  const asked = moveRootMap();
  for (const el of document.querySelectorAll("#moveFolderList [data-folder-state]")) el.textContent = "Checking…";
  const folders = await invoke("move_check_folders", { rootMap: asked });
  // Edited meanwhile: a newer check is on its way.
  if (JSON.stringify(asked) !== JSON.stringify(moveRootMap())) return;
  let missing = 0;
  for (const el of document.querySelectorAll("#moveFolderList [data-folder-state]")) {
    const folder = folders.find(found => found.label === el.dataset.folderState);
    if (!folder?.available) missing += 1;
    el.className = folder?.available ? "note" : "error";
    el.textContent = folder?.available ? "Ready" : "This computer cannot read this folder yet.";
  }
  moveEl("moveSkipFolders").classList.toggle("d-none", missing === 0);
  if (missing === 0) moveEl("moveSkipCheckbox").checked = false;
}

const checkMoveFoldersOrToast = () => checkMoveFolders().catch(err => showToast(String(err), "error"));

/** Built once per move: rebuilding would wipe what the user typed. */
function buildMoveFolders(status) {
  const key = JSON.stringify(status.roots);
  if (moveFoldersShown === key) return;
  moveFoldersShown = key;
  moveEl("moveSafetyNote").classList.toggle("d-none", !status.keeps_safety_copy);
  moveEl("moveSkipCheckbox").checked = false;
  moveEl("moveSkipFolders").classList.add("d-none");
  const list = moveEl("moveFolderList");
  list.innerHTML = status.roots?.length ? "" : `<p class="muted">This server has no media folders.</p>`;
  for (const root of status.roots || []) {
    const row = document.createElement("div");
    row.className = "import-root-row";
    row.innerHTML =
      `<span class="import-root-label">${esc(root.label)} was at ${esc(root.path)}</span>` +
      `<input class="import-root-path" aria-label="Folder for ${esc(root.label)} on this computer">` +
      `<button class="secondary-button compact" data-browse>Browse…</button>` +
      `<button class="secondary-button compact d-none" data-connect>Connect share…</button>` +
      `<span role="status" aria-live="polite" data-folder-state="${esc(root.label)}"></span>`;
    const input = row.querySelector("input");
    input.value = root.path;
    input.dataset.rootLabel = root.label;
    input.addEventListener("change", checkMoveFoldersOrToast);
    const use = async folder => {
      if (!folder) return;
      input.value = folder;
      await checkMoveFolders();
    };
    const browse = row.querySelector("[data-browse]");
    browse.addEventListener("click", () => moveAction(browse, async () => use(await invoke("pick_folder_path"))));
    const connect = row.querySelector("[data-connect]");
    // Elsewhere the share is connected in the operating system itself.
    connect.classList.toggle("d-none", !(root.share && ["macos", "windows"].includes(desktopPlatform)));
    connect.addEventListener("click", () => moveAction(connect, async () =>
      use(await invoke("move_connect_share", { label: root.label }))));
    list.appendChild(row);
  }
  void checkMoveFoldersOrToast();
}

onMoveClick("moveRecheckBtn", checkMoveFolders);
onMoveClick("moveSwitchBtn", async () => {
  const from = moveView?.status?.peer_name || "the other computer";
  if (!confirm(`Switch over now? Anything playing stops, ${from} stops being the server, and this computer takes over.`)) return;
  await invoke("move_receive_switch", {
    rootMap: moveRootMap(),
    skipUnreachable: moveEl("moveSkipCheckbox").checked,
  });
});

// ---- sending ----

async function findMoveReceivers() {
  const list = moveEl("moveReceiverList");
  list.textContent = "Looking for computers on your network…";
  const found = await invoke("move_find_receivers");
  list.textContent = found?.length ? "" : "No computer is waiting yet. Look again, or type its address below.";
  for (const receiver of found || []) {
    const button = document.createElement("button");
    button.className = "secondary-button";
    button.textContent = receiver.name;
    button.addEventListener("click", () => {
      moveEl("moveAddress").value = receiver.address;
      moveEl("moveCode").focus();
    });
    list.appendChild(button);
  }
  // Only one: no need to pick it.
  if (found?.length === 1 && !moveEl("moveAddress").value) moveEl("moveAddress").value = found[0].address;
}

async function openMoveForm() {
  moveFormOpen = true;
  moveEl("moveCode").value = "";
  await refreshMove();
  findMoveReceivers().catch(err => showToast(String(err), "error"));
}
onMoveClick("moveSendOpenBtn", openMoveForm);
onMoveClick("moveLookAgainBtn", findMoveReceivers);
onMoveClick("moveSendBtn", async () => {
  await invoke("move_send_start", {
    address: moveEl("moveAddress").value,
    code: moveEl("moveCode").value,
  });
  moveEl("moveCode").value = "";
  moveFormOpen = false;
  await refreshMove();
});

// ---- afterwards ----

async function resolveMove(useThisComputer) {
  const standing = moveView?.standing || {};
  const name = standing.name || "the other computer";
  const questions = {
    "moved_out true": `Start this server on this computer again? Quit SWARM on ${name} first. Anything that changed there since the move stays there.`,
    "send_in_doubt true": `Use this computer? Only if ${name} is not running the server.`,
    "receive_in_doubt true": `Use this computer? Only if ${name} is not running the server.`,
    "send_in_doubt false": `Use ${name}? The server stays off on this computer.`,
    "receive_in_doubt false": `Use ${name}? What was copied to this computer is discarded.`,
    "running_elsewhere false": `Leave the server on ${name}? It stays off on this computer.`,
    "install_pending false": "Keep this computer as it was? What was copied to this computer is discarded.",
  };
  const question = questions[`${standing.state} ${useThisComputer}`];
  if (question && !confirm(question)) return;
  const view = await invoke("move_resolve", { useThisComputer });
  // The dashboard behind this was refused everything, so it starts over.
  if (standing.state === "running_elsewhere" && useThisComputer) location.reload();
  else renderMove(view);
}
onMoveClick("moveUseThisBtn", () => resolveMove(true));
onMoveClick("moveUseOtherBtn", () => resolveMove(false));

/** Settings: where this server came from, and the way back. */
function renderMovedIn(standing) {
  const record = standing?.state === "clear" ? standing.moved_in : null;
  moveEl("movedInBox").classList.toggle("d-none", !record?.previous);
  moveEl("moveUndoBtn").classList.toggle("d-none", !record?.previous);
  if (record) {
    moveEl("movedInText").textContent =
      `This computer took over from ${record.from} on ${moveDate(record.at_ms)}. Its previous setup was kept.`;
  }
}
onMoveClick("moveUndoBtn", async () => {
  if (!confirm("Go back to this computer's previous setup? SWARM restarts, and the server that was moved here is set aside.")) return;
  await invoke("move_undo");
});
