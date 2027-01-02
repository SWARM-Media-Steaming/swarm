// ---- My Devices tab: approving devices, the approved list, remote access --------
//
// Each media server decides for itself which devices may use it. Everything here
// is about this server only: approving or removing a device changes nothing on any
// other server the device uses. Codes are shown by the device and typed in here; this
// app never creates one.

// "SWARM" also reaches a device at home, so it covers "Home network".
function deviceReach(device) {
  return device.approvals.includes("swarm") ? "Anywhere" : "Home network";
}

function deviceLastSeen(device) {
  const times = [
    device.last_seen_at ? new Date(device.last_seen_at).getTime() : 0,
    device.last_connected_at ? device.last_connected_at * 1000 : 0,
  ];
  const latest = Math.max(...times.filter(Number.isFinite), 0);
  return latest ? new Date(latest).toLocaleString() : "Not yet";
}

// The kind of device asking to be approved, in words. A value this app does not
// know is shown as it came; the caller escapes it.
function deviceTypeName(platform) {
  const value = String(platform || "");
  if (value === "android") return "Android phone or tablet";
  if (value === "ios") return "iPhone or iPad";
  if (value === "android-tv" || value.startsWith("firetv")) return "Fire TV";
  if (value === "roku") return "Roku";
  return value;
}

let myDevicesRequest = 0;
let myDevicesBusy = false;
let myDevicesLayout = "";

function deviceStatus(device) {
  const online = device.online ? `<span class="status-pill running">Online</span>` : `<span class="muted">Offline</span>`;
  if (!device.streaming) return online;
  const title = device.streaming_title ? `<div>${esc(device.streaming_title)}</div>` : "";
  return `${online} <span class="status-pill running">Streaming</span>${title}`;
}

async function loadMyDevices(automatic = false) {
  const list = document.getElementById("myDevicesList");
  const request = ++myDevicesRequest;
  myDevicesBusy = true;
  let result;
  try {
    result = await invoke("list_my_devices");
  } catch (err) {
    if (request !== myDevicesRequest || automatic) return;
    myDevicesLayout = "";
    list.innerHTML = `<p class="muted">Unable to load your devices.</p>`;
    showToast(String(err), "error");
    return;
  } finally {
    if (request === myDevicesRequest) myDevicesBusy = false;
  }
  // A slower, older answer must not bring back a device just removed.
  if (request !== myDevicesRequest) return;
  const { devices = [], service_reachable: serviceReachable = true } = result || {};
  // Keep focused buttons and their handlers intact during status updates.
  const layout = JSON.stringify([serviceReachable, devices.map(d => [d.id, d.name, d.approvals])]);
  if (layout === myDevicesLayout) {
    list.querySelectorAll("tbody tr").forEach((row, index) => {
      const device = devices[index];
      const status = deviceStatus(device);
      if (row.cells[1].innerHTML !== status) row.cells[1].innerHTML = status;
      const seen = deviceLastSeen(device);
      if (row.cells[3].textContent !== seen) row.cells[3].textContent = seen;
    });
    return;
  }
  myDevicesLayout = layout;
  const note = serviceReachable ? "" : `<p class="muted compact-help"><i class="bi bi-info-circle"></i> SWARM can't be reached right now, so this list may be out of date.</p>`;
  list.innerHTML = devices.length ? `${note}<table>
    <thead><tr><th>Name</th><th>Status</th><th>Works</th><th>Last seen</th><th aria-label="Actions"></th></tr></thead>
    <tbody>${devices.map((device, index) => `<tr>
      <td>${esc(device.name)}</td>
      <td>${deviceStatus(device)}</td>
      <td>${esc(deviceReach(device))}</td>
      <td>${esc(deviceLastSeen(device))}</td>
      <td><button class="danger-button compact" data-remove-device="${index}" aria-label="Remove ${esc(device.name)}"><i class="bi bi-x-lg"></i>Remove</button></td>
    </tr>`).join("")}</tbody>
  </table>` : `${note}<p class="muted">No devices yet. Approve a device above to add it.</p>`;
  list.querySelectorAll("[data-remove-device]").forEach(btn => {
    btn.addEventListener("click", () => removeMyDevice(devices[Number(btn.dataset.removeDevice)], btn));
  });
}

setInterval(() => {
  if (!myDevicesBusy && !document.hidden && document.getElementById("tabPanel-swarm").classList.contains("active")) {
    void loadMyDevices(true);
  }
}, 10000);

async function removeMyDevice(device, btn) {
  if (!confirm(`Remove ${device.name}? It stops playing from this server right away and needs a new code to come back. Other servers it uses are not affected.`)) return;
  btn.disabled = true;
  myDevicesBusy = true;
  ++myDevicesRequest;
  try {
    await invoke("remove_my_device", { id: device.id });
    showToast(`${device.name} was removed.`, "success");
  } catch (err) {
    btn.disabled = false;
    showToast(String(err), "error");
  }
  await loadMyDevices();
}

document.getElementById("refreshMyDevicesBtn").addEventListener("click", async () => {
  try {
    await invoke("resync_swarm");
  } catch (err) {
    showToast(String(err), "error");
  }
  await loadMyDevices();
});

// Approving a device is a single code box for every pairing path: LAN pairing and
// plain-HTTP pairing are both fast, fully local checks (no network round
// trip), so they're tried first and only fall through to the SWARM
// activation lookup (which hits the STUN service) if the code isn't a
// pending local request. A given 8-digit code is only ever valid for one of
// the three, so trying them in sequence is safe.
document.getElementById("approveTvBtn").addEventListener("click", async () => {
  const input = document.getElementById("approveTvCode");
  const code = input.value.replace(/\D/g, "");
  const status = document.getElementById("approveTvStatus");
  if (code.length !== 8) {
    showToast("Enter the 8-digit code shown on your device.", "error");
    return;
  }
  try {
    const pairing = await invoke("approve_lan_pairing", { code });
    input.value = "";
    showToast(`${pairing.name} was approved. It will connect automatically.`, "success");
    await loadMyDevices();
    return;
  } catch (_lanErr) {
    // Not a pending LAN code -- fall through and try plain-HTTP pairing.
  }
  try {
    const deviceName = await invoke("approve_http_media_pairing", { code });
    input.value = "";
    showToast(`${deviceName} was approved. It will connect automatically.`, "success");
    await loadMyDevices();
    return;
  } catch (_httpErr) {
    // Not a pending plain-HTTP code either -- fall through and try a SWARM activation.
  }
  try {
    const pending = await invoke("lookup_tv_activation", { code });
    status.classList.remove("d-none");
    status.innerHTML = `<div class="note">
      <strong>${esc(pending.device_name)}</strong><br>
      <span class="muted">${esc(deviceTypeName(pending.platform))} · expires ${esc(new Date(pending.expires_at).toLocaleTimeString())}</span>
      <button id="confirmTvBtn" class="primary-button confirm-tv-button"><i class="bi bi-check-lg"></i>Approve this device</button>
    </div>`;
    document.getElementById("confirmTvBtn").addEventListener("click", async () => {
      try {
        await invoke("approve_tv_activation", { activationId: pending.activation_id });
        showToast(`${pending.device_name} was added to My Devices.`, "success");
        input.value = "";
        status.classList.add("d-none");
        await refreshSwarm();
      } catch (err) {
        showToast(String(err), "error");
      }
    });
  } catch (_swarmErr) {
    showToast("Invalid or expired code.", "error");
  }
});

// ---- Remote access status --------------------------------------------------
//
// The server keeps a link to the SWARM service so devices paired through SWARM can
// reach it from outside the home network. The backend retries that link on its
// own; this only decides what to tell the person, and the rule is: say nothing
// unless something they use is affected. A LAN-only server, or one with a
// stale saved address that nothing depends on, is healthy, and warning about it
// just teaches people to ignore warnings. So the badge, the warning block and
// the toast all key off `needs_attention` (link down AND a paired device
// affected). Everything else is a quiet, neutral line. The jargon (addresses,
// errors) lives under "Details".

let lastSwarmLinkState = null;
let lastNeedsAttention = false;
let lastSwarmLinkHtml = null;
let swarmLinkDetailsOpen = false;

function formatOutage(failingSince) {
  if (!failingSince) return "";
  const seconds = Math.max(0, Math.floor(Date.now() / 1000) - failingSince);
  if (seconds < 60) return "less than a minute";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  return hours < 48 ? `${hours} h` : `${Math.floor(hours / 24)} days`;
}

// "A", "A and B", "A, B and 2 others".
function joinNames(names) {
  if (names.length <= 1) return names[0] || "";
  if (names.length === 2) return `${names[0]} and ${names[1]}`;
  const others = names.length - 2;
  return `${names[0]}, ${names[1]} and ${others} other${others === 1 ? "" : "s"}`;
}

function swarmLinkDetailsHtml(status, { showRetry }) {
  const outage = formatOutage(status.failing_since);
  return `<details id="swarmLinkDetails" class="link-details"${swarmLinkDetailsOpen ? " open" : ""}>
      <summary>Details</summary>
      <div class="link-status-meta">
        ${status.base_url ? `<span class="mono">${esc(status.base_url)}</span>` : ""}
        ${status.last_error ? `<span>${esc(status.last_error)}</span>` : ""}
        ${outage ? `<span>Not connected for ${esc(outage)}</span>` : ""}
      </div>
      <div class="row action-row">
        ${showRetry ? `<button id="retrySwarmLinkBtn" class="secondary-button compact"><i class="bi bi-arrow-repeat"></i>Try again now</button>` : ""}
        <button id="forgetSwarmLinkBtn" class="danger-button compact" title="Stop trying to connect. Devices paired through SWARM will need to be paired again."><i class="bi bi-x-circle"></i>Turn off remote access</button>
      </div>
    </details>`;
}

function swarmLinkStatusHtml(status) {
  const dependents = Array.isArray(status.dependents) ? status.dependents : [];
  if (status.state === "unreachable" && status.needs_attention) {
    return `<div class="link-status link-status-warn">
      <strong><i class="bi bi-exclamation-triangle-fill"></i>Remote access is offline</strong>
      <p>${esc(joinNames(dependents))} can't connect from outside your network until it's back. Devices at home still work. This keeps retrying on its own.</p>
      <div class="row action-row">
        <button id="retrySwarmLinkBtn" class="primary-button compact"><i class="bi bi-arrow-repeat"></i>Try again now</button>
      </div>
      ${swarmLinkDetailsHtml(status, { showRetry: false })}
    </div>`;
  }
  if (status.state === "unreachable") {
    return `<div class="link-status">
      <span class="muted"><i class="bi bi-info-circle"></i> Remote access isn't connected. Nothing is using it, so nothing is affected.</span>
      ${swarmLinkDetailsHtml(status, { showRetry: true })}
    </div>`;
  }
  if (status.state === "connecting") {
    return `<div class="link-status"><span class="muted"><i class="bi bi-arrow-repeat"></i> Connecting…</span></div>`;
  }
  if (status.state === "connected") {
    return `<div class="link-status"><span class="note"><i class="bi bi-check-circle-fill"></i> Remote access is on</span></div>`;
  }
  return "";
}

const platformAccountBtn = document.getElementById("platformAccountBtn");
platformAccountBtn.addEventListener("click", async () => {
  platformAccountBtn.disabled = true;
  try {
    await invoke("platform_open_enrollment");
    showToast("Finish linking this server in your browser.", "success");
  } catch (error) {
    showToast(String(error), "error");
  } finally {
    platformAccountBtn.disabled = false;
  }
});

async function refreshPlatformAccountStatus() {
  try {
    const registered = await invoke("platform_account_registered");
    document.getElementById("platformAccountStatus").textContent = registered
      ? "This server is registered. You can renew its account credential here."
      : "Link this media server to manage it from your SWARM account.";
    platformAccountBtn.textContent = registered ? "Renew server credential" : "Link this server";
  } catch {
    // Leave the enrollment action available during startup.
  }
}

// Whether the account website may approve devices. The SWARM service keeps the
// choice, so the switch shows a change only once the service has saved it.
const websiteApprovalCheck = document.getElementById("websiteApprovalCheck");
let websiteApprovalSaving = false;

async function refreshWebsiteApproval() {
  let allowed;
  try {
    allowed = await invoke("get_website_approval");
  } catch {
    return; // Background poll, like the link status below.
  }
  if (websiteApprovalSaving) return;
  const linked = typeof allowed === "boolean";
  websiteApprovalCheck.disabled = !linked;
  websiteApprovalCheck.checked = allowed === true;
  document.getElementById("websiteApprovalStatus").classList.toggle("d-none", linked);
}

websiteApprovalCheck.addEventListener("change", async () => {
  const enabled = websiteApprovalCheck.checked;
  websiteApprovalSaving = true;
  websiteApprovalCheck.disabled = true;
  websiteApprovalCheck.checked = !enabled;
  try {
    await invoke("set_website_approval", { enabled });
    websiteApprovalCheck.checked = enabled;
    showToast(enabled ? "You can approve devices from the website." : "Devices can't be approved from the website any more. Ones already approved keep working.", "success");
  } catch (err) {
    showToast(String(err), "error");
  } finally {
    websiteApprovalSaving = false;
    websiteApprovalCheck.disabled = false;
  }
});

async function refreshSwarmLinkStatus() {
  void refreshPlatformAccountStatus();
  void refreshWebsiteApproval();
  void refreshRouterPortStatus();
  let status;
  try {
    status = await invoke("get_swarm_link_status");
  } catch {
    // Best-effort background poll — a failed check isn't worth a toast every interval.
    return;
  }
  const state = status && status.state ? status.state : "not_linked";
  const needsAttention = state === "unreachable" && !!(status && status.needs_attention);
  const dependents = status && Array.isArray(status.dependents) ? status.dependents : [];

  const badge = document.getElementById("swarmLinkBadge");
  if (badge) badge.classList.toggle("d-none", !needsAttention);

  // Re-render only when the content changed, so a button under the cursor is
  // not replaced out from under a click.
  const box = document.getElementById("swarmLinkStatus");
  const html = swarmLinkStatusHtml({ ...status, state });
  if (box && html !== lastSwarmLinkHtml) {
    lastSwarmLinkHtml = html;
    box.innerHTML = html;
    box.classList.toggle("d-none", html === "");
    const details = document.getElementById("swarmLinkDetails");
    if (details) {
      details.addEventListener("toggle", () => { swarmLinkDetailsOpen = details.open; });
    }
    const retry = document.getElementById("retrySwarmLinkBtn");
    if (retry) {
      retry.addEventListener("click", async () => {
        try {
          await invoke("retry_swarm_link");
          showToast("Trying to reconnect…", "success");
          setTimeout(refreshSwarmLinkStatus, 1500);
        } catch (err) {
          showToast(String(err), "error");
        }
      });
    }
    const forget = document.getElementById("forgetSwarmLinkBtn");
    if (forget) {
      forget.addEventListener("click", async () => {
        try {
          await invoke("forget_swarm_link");
          showToast("Remote access turned off.", "success");
          await refreshSwarm();
        } catch (err) {
          showToast(String(err), "error");
        }
      });
    }
  }

  // Toasts follow attention, not raw state: an outage nobody is affected by is
  // not news.
  if (needsAttention && !lastNeedsAttention) {
    showToast(`Remote access is offline. ${joinNames(dependents)} can't connect from outside your network.`, "warning");
  } else if (!needsAttention && lastNeedsAttention && state === "connected") {
    showToast("Remote access is back.", "success");
  }
  lastNeedsAttention = needsAttention;
  lastSwarmLinkState = state;
}

// ---- Home router port ------------------------------------------------------
//
// Whether the home router lets devices in from outside. Only ever this one
// line: no toast or badge, because the server keeps trying by itself and most
// devices connect without it.

const ROUTER_PORT_STATUS = {
  checking: { icon: "bi-arrow-repeat", text: "Checking your router…" },
  working: { icon: "bi-check-circle-fill", text: "Your router is set up. Devices can connect directly." },
  unsupported: { icon: "bi-exclamation-triangle", text: "Your router doesn't allow automatic setup. Some mobile networks may not be able to connect.", help: true },
  blocked: { icon: "bi-exclamation-triangle", text: "Your internet provider or a second router is blocking direct connections. Some mobile networks may not be able to connect.", help: true },
  off: { icon: "bi-info-circle", text: "Automatic router setup is off." },
};

// The same for a Roku, which needs a port of its own.
const ROKU_ACCESS_STATUS = {
  checking: { icon: "bi-arrow-repeat", text: "Checking if a Roku can connect away from home…" },
  working: { icon: "bi-check-circle-fill", text: "Roku works away from home." },
  unsupported: { icon: "bi-exclamation-triangle", text: "Roku only works at home, because your router doesn't allow automatic setup.", help: true },
  blocked: { icon: "bi-exclamation-triangle", text: "Roku only works at home, because your internet provider or a second router is blocking direct connections.", help: true },
  unreachable: { icon: "bi-exclamation-triangle", text: "Roku only works at home. The port is open, but nothing gets through from outside. A firewall may be blocking it.", help: true },
  busy: { icon: "bi-exclamation-triangle", text: "Roku only works at home, because another program on this computer uses the port it needs." },
  failed: { icon: "bi-exclamation-triangle", text: "Roku only works at home, because something went wrong on this computer. Restart SWARM Server to try again." },
  off: { icon: "bi-info-circle", text: "Roku only works at home while automatic router setup is off." },
};

let routerPortNumber = 8543;
let rokuPortNumber = 8548;
const shownRouterLines = {};

// Without remote access there is nothing to report ("unused").
function showRouterLine(boxId, state, line, helpTopic) {
  if (shownRouterLines[boxId] === state) return; // Keeps a focused help link in place.
  shownRouterLines[boxId] = state;
  const box = document.getElementById(boxId);
  box.classList.toggle("d-none", !line);
  box.innerHTML = line
    ? `<i class="bi ${line.icon}"></i> ${esc(line.text)}${line.help ? ` <button type="button" class="text-button" data-info="${helpTopic}">Open the port yourself</button>` : ""}`
    : "";
}

async function refreshRouterPortStatus() {
  let status;
  try {
    status = await invoke("get_router_port_status");
  } catch {
    return; // Background poll, like the link status above.
  }
  if (!status) return;
  if (status.port) routerPortNumber = status.port;
  if (status.roku_port) rokuPortNumber = status.roku_port;
  showRouterLine("routerPortStatus", status.state, ROUTER_PORT_STATUS[status.state], "router-port-by-hand");
  showRouterLine("rokuAccessStatus", status.roku, ROKU_ACCESS_STATUS[status.roku], "roku-port-by-hand");
}

async function loadRouterPortSettings() {
  try {
    const settings = await invoke("get_settings");
    document.getElementById("routerPortCheck").checked = settings.router_port_automatic;
    document.getElementById("routerPortManualInput").value = settings.router_port_manual ?? "";
    document.getElementById("rokuPortManualInput").value = settings.roku_port_manual ?? "";
  } catch (err) {
    showToast(String(err), "error");
  }
}

document.getElementById("routerPortCheck").addEventListener("change", async (event) => {
  const check = event.currentTarget;
  const enabled = check.checked;
  check.disabled = true;
  try {
    await invoke("set_router_port_automatic", { enabled });
    await refreshRouterPortStatus();
  } catch (err) {
    check.checked = !enabled;
    showToast(String(err), "error");
  } finally {
    check.disabled = false;
  }
});

async function saveManualPort(btn, inputId, command) {
  const text = document.getElementById(inputId).value.trim();
  const port = text === "" ? null : Number(text);
  if (port !== null && !(/^\d+$/.test(text) && port >= 1 && port <= 65535)) {
    showToast("Enter a port number from 1 to 65535.", "error");
    return;
  }
  btn.disabled = true;
  try {
    await invoke(command, { port });
    showToast(port === null ? "Port number cleared." : `Port ${port} saved.`, "success");
    await refreshRouterPortStatus();
  } catch (err) {
    showToast(String(err), "error");
  } finally {
    btn.disabled = false;
  }
}

for (const [buttonId, inputId, command] of [
  ["saveRouterPortManualBtn", "routerPortManualInput", "set_router_port_manual"],
  ["saveRokuPortManualBtn", "rokuPortManualInput", "set_roku_port_manual"],
]) {
  document.getElementById(buttonId).addEventListener("click", (event) => saveManualPort(event.currentTarget, inputId, command));
}

async function refreshSwarm() {
  await refreshSwarmLinkStatus();
  void loadMyDevices();
  void loadRouterPortSettings();
  const content = document.getElementById("swarmContent");
  let link;
  try {
    link = await invoke("get_swarm_link");
  } catch (err) {
    content.innerHTML = `<p class="muted">Unable to load remote access status.</p>`;
    showToast(String(err), "error");
    return;
  }

  if (!link) {
    // The status block above already explains a link that exists but is not
    // connected; saying "not set up" underneath it would contradict it.
    content.innerHTML = lastSwarmLinkState === "unreachable" || lastSwarmLinkState === "connecting"
      ? ""
      : `<p class="muted"><i class="bi bi-link-45deg"></i> Remote access isn't set up.</p>`;
    return;
  }

  content.innerHTML = "";
}
