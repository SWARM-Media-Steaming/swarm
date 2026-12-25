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

const PLATFORM_NAMES = { android: "Android phone or tablet", ios: "iPhone or iPad", "android-tv": "Fire TV", roku: "Roku" };
function platformName(value) {
  return Object.hasOwn(PLATFORM_NAMES, value) ? PLATFORM_NAMES[value] : value;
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

function addTotal(parent, label, value) {
  const group = document.createElement("div");
  const term = document.createElement("dt");
  const count = document.createElement("dd");
  term.textContent = label;
  count.textContent = value?.toLocaleString() ?? "Unavailable";
  group.append(term, " ", count);
  parent.append(group, "\n");
}

function renderReports(rows, days) {
  const quality = document.getElementById("quality");
  const errors = document.getElementById("errors");
  quality.replaceChildren();
  errors.replaceChildren();
  document.getElementById("emptyReports").hidden = rows.length > 0;
  let direct = 0, relayed = 0, failed = 0, bytes = 0;
  for (const row of rows) {
    direct += row.direct;
    relayed += row.relayed;
    failed += row.handshake_failures + row.punch_failures;
    bytes += row.bytes;
    addRow(errors, utcDate(row.day), row.handshake_failures, row.punch_failures, row.stream_errors);
  }
  const completed = direct + relayed;
  const attempts = completed + failed;
  const percent = (count, total) => total ? (100 * count / total).toFixed(1) + "%" : null;
  const now = Date.now() / 1000;
  const seconds = Math.max(1, (Number(days) - 1) * 86400 + now % 86400);
  addTotal(quality, "Connection success rate", percent(completed, attempts));
  addTotal(quality, "Connection failure rate", percent(failed, attempts));
  addTotal(quality, "Direct connections", percent(direct, completed));
  addTotal(quality, "Relayed connections", percent(relayed, completed));
  addTotal(quality, "Aggregate transfer", rows.length ? (bytes / 1048576).toFixed(2) + " MiB" : null);
  addTotal(quality, "Average bandwidth in range", rows.length ? (bytes * 8 / seconds / 1000000).toFixed(3) + " Mbps" : null);
}

function utcDate(day) {
  return new Date(day * 1000).toISOString().slice(0, 10);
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
      ["Demo devices", metrics.demo_devices],
      ["Online servers", metrics.online_servers], ["Offline servers", metrics.servers - metrics.online_servers],
      ["Current QUIC connections", metrics.current_quic_connections],
      ["Peak concurrent connections", metrics.peak_connections],
    ]) {
      addTotal(totals, label, count);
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
      addRow(trend, utcDate(row.day), row.transport.toUpperCase(),
        row.connections, volume, Math.round(row.duration_seconds / row.connections) + " s");
    }
    const versions = document.getElementById("versions");
    versions.replaceChildren();
    for (const row of metrics.server_versions) addRow(versions, row.platform, row.app_version, row.total);
    const devicePlatforms = document.getElementById("devicePlatforms");
    const platforms = metrics.device_platforms ?? [];
    devicePlatforms.replaceChildren();
    document.getElementById("emptyDevicePlatforms").hidden = platforms.length > 0;
    for (const row of platforms) addRow(devicePlatforms, platformName(row.platform), row.total);
    const deviceVersions = document.getElementById("deviceVersions");
    deviceVersions.replaceChildren();
    for (const row of metrics.device_versions ?? []) addRow(deviceVersions, platformName(row.platform), row.app_version, row.total);
    const population = document.getElementById("population");
    population.replaceChildren();
    for (const row of metrics.population_trend ?? []) addRow(population, utcDate(row.day), row.accounts, row.servers, row.devices);
    renderReports(metrics.connection_reports ?? [], days);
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
