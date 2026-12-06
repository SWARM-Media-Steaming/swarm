"use strict";

const login = document.getElementById("login");
const dashboard = document.getElementById("dashboard");
const message = document.getElementById("message");

async function request(path, method = "GET", body) {
  const response = await fetch("/api/platform/v1/admin/" + path, {
    method,
    cache: "no-store",
    headers: { "Content-Type": "application/json", "x-swarm-admin-request": "1" },
    body: body && JSON.stringify(body),
  });
  if (!response.ok) {
    const error = new Error((await response.json().catch(() => ({}))).message || "The request failed.");
    error.status = response.status;
    throw error;
  }
  return response.status === 204 ? null : response.json();
}

function addRow(parent, ...values) {
  const row = document.createElement("tr");
  for (const value of values) {
    const cell = document.createElement("td");
    if (value instanceof Node) cell.append(value);
    else cell.textContent = value;
    row.append(cell);
  }
  parent.append(row);
}

async function showMetrics() {
  try {
    const days = document.getElementById("range").value;
    const metrics = await request("metrics?days=" + days);
    login.hidden = true;
    dashboard.hidden = false;
    message.textContent = "";
    const readiness = await fetch("/ready", { cache: "no-store" }).catch(() => null);
    document.getElementById("storeStatus").textContent = readiness?.ok
      ? "Account datastore available"
      : "Account datastore unavailable";
    const totals = document.getElementById("totals");
    totals.replaceChildren();
    for (const [label, count] of [
      ["Accounts", metrics.accounts], ["New accounts in range", metrics.new_accounts],
      ["Registered servers", metrics.servers], ["Remote paired devices", metrics.devices],
      ["Online servers", metrics.online_servers], ["Offline servers", metrics.servers - metrics.online_servers],
      ["Current QUIC connections", metrics.current_quic_connections],
      ["Peak concurrent connections", metrics.peak_connections],
    ]) {
      const group = document.createElement("div");
      const term = document.createElement("dt");
      const value = document.createElement("dd");
      term.textContent = label;
      value.textContent = count?.toLocaleString() ?? "Unavailable";
      group.append(term, value);
      totals.append(group);
    }
    const activity = document.getElementById("activity");
    activity.replaceChildren();
    for (const [label, row] of [["Servers", metrics.active_servers], ["Remote devices", metrics.active_remote_devices]]) {
      addRow(activity, label, row.daily, row.weekly, row.monthly);
    }
    const trend = document.getElementById("trend");
    trend.replaceChildren();
    document.getElementById("emptyTrend").hidden = metrics.connection_trend.length > 0;
    const maximum = Math.max(1, ...metrics.connection_trend.map(row => row.connections));
    for (const row of metrics.connection_trend) {
      const volume = document.createElement("meter");
      volume.max = maximum;
      volume.value = row.connections;
      volume.setAttribute("aria-label", "Connections relative to the busiest day in range");
      addRow(trend, new Date(row.day * 1000).toISOString().slice(0, 10), row.transport.toUpperCase(),
        row.connections, volume, Math.round(row.duration_seconds / row.connections) + " s");
    }
    const versions = document.getElementById("versions");
    versions.replaceChildren();
    for (const row of metrics.server_versions) addRow(versions, row.platform, row.app_version, row.total);
    const devicePlatforms = document.getElementById("devicePlatforms");
    const platforms = metrics.device_platforms ?? [];
    devicePlatforms.replaceChildren();
    document.getElementById("emptyDevicePlatforms").hidden = platforms.length > 0;
    for (const row of platforms) addRow(devicePlatforms, row.platform, row.total);
  } catch (error) {
    if (error.status === 401) {
      login.hidden = false;
      dashboard.hidden = true;
    } else {
      message.textContent = error.message;
    }
  }
}

login.addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const { password, code } = Object.fromEntries(new FormData(login));
    login.reset();
    await request("login", "POST", { password, code });
    await showMetrics();
  } catch (error) { message.textContent = error.message; }
});
document.getElementById("controls").addEventListener("submit", (event) => {
  event.preventDefault();
  void showMetrics();
});
document.getElementById("logout").addEventListener("click", async () => {
  try {
    await request("logout", "POST");
    await showMetrics();
  } catch (error) { message.textContent = error.message; }
});
void showMetrics();
