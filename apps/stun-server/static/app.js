"use strict";

// ---- helpers -------------------------------------------------------------

function escapeHtml(value) {
  return String(value ?? "").replace(/[&<>"']/g, (ch) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  })[ch]);
}

function csrfToken() {
  const match = document.cookie.match(/(?:^|;\s*)swarm_csrf=([^;]+)/);
  return match ? decodeURIComponent(match[1]) : "";
}

async function api(path, options = {}) {
  const headers = { ...(options.headers || {}) };
  if (options.body !== undefined) headers["Content-Type"] = "application/json";
  if ((options.method || "GET") !== "GET") headers["x-swarm-csrf"] = csrfToken();
  const response = await fetch(path, {
    ...options,
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
  });
  let payload = null;
  try { payload = await response.json(); } catch { /* bodyless */ }
  if (!response.ok) {
    throw new Error(payload?.message || `request failed (${response.status})`);
  }
  return payload;
}

function alertBox(kind, message) {
  const box = document.getElementById("alerts");
  box.innerHTML = `<div class="alert alert-${kind}" role="alert">${escapeHtml(message)}</div>`;
}

// ---- auth view -----------------------------------------------------------

let authMode = "login";

document.getElementById("authTabs").addEventListener("click", (event) => {
  const tab = event.target.closest("[data-tab]");
  if (!tab) return;
  authMode = tab.dataset.tab;
  document.querySelectorAll("#authTabs .nav-link").forEach((el) => {
    el.classList.toggle("active", el === tab);
    el.setAttribute("aria-selected", String(el === tab));
  });
  document.getElementById("authSubmit").textContent = authMode === "login" ? "Sign in" : "Create account";
  document.getElementById("authHint").textContent = authMode === "login" ? "" : "At least 10 characters.";
  document.getElementById("authPassword").autocomplete = authMode === "login" ? "current-password" : "new-password";
});

document.getElementById("authForm").addEventListener("submit", async (event) => {
  event.preventDefault();
  const email = document.getElementById("authEmail").value;
  const password = document.getElementById("authPassword").value;
  try {
    if (authMode === "register") {
      await api("/api/v1/auth/register", { method: "POST", body: { email, password } });
      alertBox("success", "Account created — signing you in…");
    }
    const session = await api("/api/v1/auth/login", { method: "POST", body: { email, password } });
    if (enrollment) enrollingEmail = session.email;
    await boot();
  } catch (err) {
    alertBox("danger", err.message);
  }
});

document.getElementById("forgotLink").addEventListener("click", async (event) => {
  event.preventDefault();
  const email = document.getElementById("authEmail").value;
  if (!email) { alertBox("warning", "Enter your email first, then click Forgot password."); return; }
  await api("/api/v1/auth/request-reset", { method: "POST", body: { email } });
  alertBox("info", "If that account exists, check your email for a password reset link.");
});

document.getElementById("logoutBtn").addEventListener("click", async () => {
  await api("/api/v1/auth/logout", { method: "POST" });
  enrollingEmail = null;
  location.hash = "";
  await boot();
});

// ---- dashboard -----------------------------------------------------------

async function loadSwarms() {
  const { swarms } = await api("/api/v1/swarms");
  const container = document.getElementById("swarmList");
  if (!swarms.length) {
    container.innerHTML = `<span class="text-muted">No swarms yet — create one above, then generate a join code for each device.</span>`;
    return;
  }
  container.classList.remove("p-3");
  container.innerHTML = swarms.map((swarm) => `
    <details class="p-3 border-bottom">
      <summary><strong>${escapeHtml(swarm.name)}</strong> · ${swarm.device_count} devices</summary>
      <div class="d-flex gap-2 my-3">
        <button class="btn btn-sm btn-swarm" data-action="code" data-id="${escapeHtml(swarm.id)}" data-name="${escapeHtml(swarm.name)}">Generate join code</button>
        <button class="btn btn-sm btn-outline-danger" data-action="delete-swarm" data-id="${escapeHtml(swarm.id)}" data-name="${escapeHtml(swarm.name)}">Delete swarm</button>
      </div>
      <div data-devices-for="${escapeHtml(swarm.id)}" class="text-muted small">Loading devices…</div>
    </details>`).join("");

  for (const swarm of swarms) loadSwarmDevices(swarm.id);
}

async function loadSwarmDevices(swarmId) {
  const target = document.querySelector(`[data-devices-for="${CSS.escape(swarmId)}"]`);
  if (!target) return;
  const { devices } = await api(`/api/v1/swarms/${encodeURIComponent(swarmId)}/devices`);
  if (!devices.length) {
    target.textContent = "No devices in this swarm yet.";
    return;
  }
  target.classList.remove("small", "text-muted");
  target.innerHTML = `<div class="table-responsive"><table class="table table-sm align-middle mb-0">
    <thead><tr class="text-muted small"><th>Device</th><th>Type</th><th>Status</th><th>Last seen</th><th>Fingerprint</th></tr></thead>
    <tbody>` + devices.map((device) => `
      <tr>
        <td>${escapeHtml(device.name)}</td>
        <td><span class="badge text-bg-dark border">${escapeHtml(device.device_type)}</span></td>
        <td><span class="badge ${device.online ? "badge-online" : "badge-offline"}">${device.online ? "online" : "offline"}</span></td>
        <td class="small text-muted">${escapeHtml(device.last_seen_at || "never")}</td>
        <td class="fingerprint" title="${escapeHtml(device.cert_fingerprint)}">${escapeHtml(device.cert_fingerprint.slice(0, 16))}…</td>
      </tr>`).join("") + `</tbody></table></div>`;
}

async function loadMyDevices() {
  const { devices } = await api("/api/v1/me/devices");
  const container = document.getElementById("deviceList");
  if (!devices.length) {
    container.innerHTML = `<span class="text-muted">No devices registered. Generate a join code in a swarm and enter it on a device.</span>`;
    return;
  }
  container.classList.remove("p-3");
  container.innerHTML = `<div class="table-responsive"><table class="table table-sm align-middle mb-0">
    <thead><tr class="text-muted small"><th>Device</th><th>Type</th><th>Platform</th><th>Status</th><th>Swarms</th><th></th></tr></thead>
    <tbody>` + devices.map((device) => `
      <tr>
        <td>${escapeHtml(device.name)}</td>
        <td><span class="badge text-bg-dark border">${escapeHtml(device.device_type)}</span></td>
        <td class="small">${escapeHtml(device.platform)}</td>
        <td><span class="badge ${device.online ? "badge-online" : "badge-offline"}">${device.online ? "online" : "offline"}</span></td>
        <td class="small">${device.swarms.map((s) => escapeHtml(s.name)).join(", ") || "—"}</td>
        <td class="text-end"><button class="btn btn-sm btn-outline-danger" data-action="revoke" data-id="${escapeHtml(device.device_id)}" data-name="${escapeHtml(device.name)}">Revoke</button></td>
      </tr>`).join("") + `</tbody></table></div>`;
}

document.getElementById("createSwarmForm").addEventListener("submit", async (event) => {
  event.preventDefault();
  const input = document.getElementById("newSwarmName");
  try {
    await api("/api/v1/swarms", { method: "POST", body: { name: input.value } });
    input.value = "";
    await loadSwarms();
  } catch (err) { alertBox("danger", err.message); }
});

document.getElementById("passwordForm").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    await api("/api/v1/auth/password", { method: "POST", body: {
      current_password: document.getElementById("curPassword").value,
      new_password: document.getElementById("newPassword").value,
    }});
    document.getElementById("curPassword").value = "";
    document.getElementById("newPassword").value = "";
    alertBox("success", "Password changed. Other sessions were signed out.");
  } catch (err) { alertBox("danger", err.message); }
});

document.addEventListener("click", async (event) => {
  const button = event.target.closest("[data-action]");
  if (!button) return;
  const { action, id, name } = button.dataset;
  try {
    if (action === "code") {
      const result = await api(`/api/v1/swarms/${encodeURIComponent(id)}/codes`, { method: "POST", body: {} });
      document.getElementById("codeSwarmName").textContent = name;
      document.getElementById("codeValue").textContent = result.code.replace(/(\d{4})(\d{4})/, "$1 $2");
      document.getElementById("codeExpiry").textContent = new Date(result.expires_at).toLocaleTimeString();
      document.getElementById("codeModal").showModal();
    } else if (action === "delete-swarm") {
      if (!confirm(`Delete swarm "${name}"? Devices stay registered but leave this swarm.`)) return;
      await api(`/api/v1/swarms/${encodeURIComponent(id)}`, { method: "DELETE" });
      await loadSwarms();
    } else if (action === "revoke") {
      if (!confirm(`Revoke device "${name}"? Its access token stops working immediately.`)) return;
      await api(`/api/v1/devices/${encodeURIComponent(id)}`, { method: "DELETE" });
      await Promise.all([loadMyDevices(), loadSwarms()]);
    }
  } catch (err) { alertBox("danger", err.message); }
});

// ---- verify / reset deep links (#verify=…, #reset=…) ---------------------

async function handleHashTokens() {
  const verifyMatch = location.hash.match(/^#verify=([0-9a-f]+)$/);
  if (verifyMatch) {
    try {
      await api("/api/v1/auth/verify", { method: "POST", body: { token: verifyMatch[1] } });
      alertBox("success", "Email verified.");
    } catch (err) { alertBox("danger", err.message); }
    location.hash = "";
  }
  const resetMatch = location.hash.match(/^#reset=([0-9a-f]+)$/);
  if (resetMatch) {
    const newPassword = prompt("Enter a new password (at least 10 characters):");
    if (newPassword) {
      try {
        await api("/api/v1/auth/reset", { method: "POST", body: { token: resetMatch[1], new_password: newPassword } });
        alertBox("success", "Password reset — sign in with the new password.");
      } catch (err) { alertBox("danger", err.message); }
    }
    location.hash = "";
  }
}

// The link is in a fragment so neither the web request nor proxy logs see it.
let enrollment = location.hash.match(/^#enroll=([0-9a-f]{64})$/)?.[1] || null;
let enrollingEmail = null;
let pendingClaim = null;
if (enrollment) history.replaceState(null, "", location.pathname + location.search);
const platform = "/api/platform/v1";

function localDate(seconds) {
  return seconds ? new Date(seconds * 1000).toLocaleString() : "Never";
}

async function loadPlatformServers() {
  const [servers, preferences] = await Promise.all([api(platform + "/servers"), api(platform + "/preferences")]);
  document.getElementById("analyticsPreference").checked = preferences.analytics;
  const list = document.getElementById("platformServers");
  list.textContent = servers.length ? "" : "Open Swarm in the media server and choose Link this server.";
  for (const server of servers) {
    const card = document.createElement("details");
    card.className = "py-2 border-bottom";
    const title = document.createElement("summary");
    const online = server.heartbeat_at && Date.now() / 1000 - server.heartbeat_at < 180;
    title.textContent = `${server.name} · ${online ? "Online" : "Offline"}`;
    card.append(title);
    const status = document.createElement("p");
    status.className = "text-muted small my-2";
    status.textContent = `Last heartbeat ${localDate(server.heartbeat_at)}`;
    card.append(status);
    const path = platform + "/servers/" + encodeURIComponent(server.id);
    const devices = document.createElement("div");
    devices.className = "pt-3";
    const action = (caption, run, parent = card, danger = false) => {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = caption;
      button.className = `btn btn-sm me-2 btn-outline-${danger ? "danger" : "light"}`;
      button.onclick = async () => {
        button.disabled = true;
        try { await run(); } catch (err) { alertBox("danger", err.message); }
        finally { button.disabled = false; }
      };
      parent.append(button);
    };
    action("Rename", async () => {
      const name = prompt("Server name", server.name);
      if (!name?.trim()) return;
      await api(path, { method: "PUT", body: { name } });
      await loadPlatformServers();
    });
    action("Deregister", async () => {
      if (!confirm(`Remove "${server.name}" from your account? Its existing TV pairings stay in place.`)) return;
      await api(path, { method: "DELETE" });
      await loadPlatformServers();
    }, card, true);
    card.append(devices);
    card.addEventListener("toggle", async () => {
      if (!card.open) return;
      try {
        const [rows, stats] = await Promise.all([api(path + "/devices"), api(path + "/statistics")]);
        devices.textContent = "";
        const summary = document.createElement("p");
        summary.textContent = `Optional metrics, last 7 days · ${stats.connections} connections · ${Math.round(stats.duration_seconds / 60)} minutes`;
        devices.append(summary);
        const heading = document.createElement("p");
        heading.textContent = rows.length ? "Remote paired devices" : "No remote devices paired.";
        devices.append(heading);
        for (const device of rows) {
          const row = document.createElement("p");
          row.textContent = `${device.name} · ${device.online ? "Online" : "Offline"} · Last seen ${localDate(device.last_seen_at)} `;
          action("Revoke", async () => {
            if (!confirm(`Revoke "${device.name}" on this server?`)) return;
            await api(path + "/devices/" + encodeURIComponent(device.id), { method: "DELETE" });
            row.remove();
          }, row, true);
          devices.append(row);
        }
      } catch (err) { alertBox("danger", err.message); }
    });
    list.append(card);
  }
}

function claimEnrollment() {
  if (!pendingClaim && enrollment) {
    pendingClaim = api(platform + "/enrollments/claim", { method: "POST", body: { token: enrollment } })
      .then(() => {
        enrollment = null;
        document.getElementById("enrollmentPanel").classList.add("d-none");
        alertBox("success", "Media server linked to your account.");
      })
      .catch(err => alertBox("danger", err.message))
      .finally(() => { pendingClaim = null; });
  }
  return pendingClaim;
}
document.getElementById("confirmEnrollment").onclick = async () => {
  await claimEnrollment();
  await loadPlatformServers().catch(err => alertBox("danger", err.message));
};
document.getElementById("resendVerification").onclick = async () => {
  try {
    await api("/api/v1/auth/resend-verification", { method: "POST" });
    alertBox("info", "Check your email for a verification link.");
  } catch (err) { alertBox("danger", err.message); }
};
document.getElementById("analyticsPreference").onchange = async (event) => {
  const analytics = event.target.checked;
  event.target.disabled = true;
  try {
    await api(platform + "/preferences", { method: "PUT", body: { analytics } });
  } catch (err) {
    event.target.checked = !analytics;
    alertBox("danger", err.message);
  } finally { event.target.disabled = false; }
};
document.getElementById("deleteAccount").onclick = async () => {
  if (!confirm("Permanently delete your account, account-owned swarms and server registrations?")) return;
  const password = prompt("Enter your SWARM account password to confirm.");
  if (!password) return;
  try {
    await api("/api/v1/auth/account", { method: "DELETE", body: { password } });
    alertBox("success", "Account deleted.");
    await boot();
  } catch (err) { alertBox("danger", err.message); }
};

// ---- boot ----------------------------------------------------------------

async function boot() {
  await handleHashTokens();
  const session = await api("/api/v1/auth/session");
  document.getElementById("authView").classList.toggle("d-none", session.authenticated);
  document.getElementById("dashView").classList.toggle("d-none", !session.authenticated);
  document.getElementById("navRight").classList.toggle("d-none", !session.authenticated);
  document.getElementById("enrollmentPanel").classList.toggle("d-none", !enrollment);
  document.getElementById("confirmEnrollment").classList.toggle("d-none", !session.email_verified);
  document.getElementById("enrollmentStatus").textContent = session.email_verified
    ? `Register this media server to ${session.email}.`
    : session.authenticated
      ? "Verify your email, then return to this tab to finish linking your media server."
      : "Sign in or create an account to register this media server to your account.";
  document.getElementById("resendVerification").classList.toggle("d-none", !!session.email_verified);
  if (session.authenticated) {
    document.getElementById("navEmail").textContent = session.email;
    if (enrollment && session.email_verified && enrollingEmail && enrollingEmail === session.email) {
      await claimEnrollment();
    }
    await Promise.all([loadSwarms(), loadMyDevices(), loadPlatformServers()]);
  }
}

window.addEventListener("focus", () => {
  if (enrollment) void boot().catch((err) => alertBox("danger", err.message));
});
boot().catch((err) => alertBox("danger", err.message));
