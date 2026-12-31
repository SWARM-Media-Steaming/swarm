// Each group is a snapshot of the occurrences displayed when the list loaded.
const notificationModalBackdrop = document.getElementById("notificationModalBackdrop");
const notificationBody = document.getElementById("notificationModalBody");
const notificationClose = document.getElementById("notificationModalClose");
const notificationResolve = document.getElementById("notificationModalResolve");
let notificationOpener;
let activeNotificationGroup;

function closeNotificationModal() {
  notificationModalBackdrop.classList.add("d-none");
  activeNotificationGroup = null;
  notificationOpener?.focus();
}

function notificationTime(report) {
  return new Date(report.created_at_ms ?? report.occurred_at_ms).toLocaleString();
}

function reportDetails(report) {
  if (report.created_at_ms != null) return report.message || "No additional details.";
  const resolved = report.resolved_at_ms != null;
  return [
    report.device_name,
    report.kind,
    resolved && `Resolved ${new Date(report.resolved_at_ms).toLocaleString()}`,
    resolved && `Resolution: ${report.resolution_comments || "No comments were provided."}`,
    resolved ? `Original report: ${report.message}` : report.message,
    report.context,
  ].filter(Boolean).join("\n");
}

function openNotificationModal(group, opener) {
  activeNotificationGroup = group;
  notificationOpener = opener;
  const { reports, title, level, client } = group;
  const canResolve = client && level === "error";
  const comments = document.getElementById("notificationResolutionComments");
  comments.value = "";
  document.getElementById("notificationResolutionFields").classList.toggle("d-none", !canResolve);
  notificationResolve.classList.toggle("d-none", !canResolve);
  const icon = document.getElementById("notificationModalIcon");
  icon.className = `bi ${level === "warning" ? "bi-exclamation-triangle-fill" : level === "success" ? "bi-check-circle-fill" : client ? "bi-tv" : "bi-x-circle-fill"}`;
  icon.parentElement.className = `modal-icon notification-icon-${level}`;

  function renderDetails() {
    const count = reports.length;
    document.getElementById("notificationModalTitle").textContent = title;
    document.getElementById("notificationModalMeta").textContent = count > 1 ? `${count} occurrences` : "";
    notificationBody.replaceChildren();
    reports.forEach((report, index) => {
      const time = notificationTime(report);
      const entry = document.createElement("div");
      entry.className = "notification-occurrence";
      entry.innerHTML = `<div><time>${esc(time)}</time>\n<div>${esc(reportDetails(report))}</div></div>` +
        `<button class="danger-button notification-delete" aria-label="Delete occurrence ${index + 1} of ${count}, ${esc(time)}" title="Delete this occurrence"><i class="bi bi-x-lg" aria-hidden="true"></i></button>`;
      entry.querySelector("button").onclick = async () => {
        if (!await changeNotifications(group, [report.id]) || activeNotificationGroup !== group) return;
        reports.splice(index, 1);
        if (!reports.length) return closeNotificationModal();
        renderDetails();
        notificationBody.querySelectorAll("button")[Math.min(index, reports.length - 1)].focus();
      };
      notificationBody.append(entry);
    });
    notificationResolve.textContent = count > 1 ? `Mark all ${count} resolved` : "Mark resolved";
  }

  renderDetails();
  notificationResolve.onclick = async () => {
    if (await changeNotifications(group, reports.map(report => report.id), comments.value.trim() || null)
        && activeNotificationGroup === group) {
      closeNotificationModal();
    }
  };
  notificationModalBackdrop.classList.remove("d-none");
  (canResolve ? comments : notificationClose).focus();
}

notificationClose.addEventListener("click", closeNotificationModal);
document.getElementById("notificationModalCopy").addEventListener("click", async () => {
  const notificationText = [
    document.getElementById("notificationModalTitle").textContent,
    document.getElementById("notificationModalMeta").textContent,
    Array.from(notificationBody.querySelectorAll(".notification-occurrence"), entry => entry.textContent).join("\n\n"),
  ].filter(Boolean).join("\n\n");
  try {
    await navigator.clipboard.writeText(notificationText);
    showToast("Notification copied.", "success");
  } catch (error) {
    showToast(`Could not copy the notification: ${error}`, "error");
  }
});
notificationModalBackdrop.addEventListener("click", event => {
  if (event.target === notificationModalBackdrop) closeNotificationModal();
});

document.addEventListener("keydown", event => {
  if (notificationModalBackdrop.classList.contains("d-none")) return;
  if (event.key === "Escape") closeNotificationModal();
  if (event.key !== "Tab") return;
  const controls = notificationModalBackdrop.querySelectorAll("button:not(.d-none), #notificationResolutionFields:not(.d-none) textarea");
  const first = controls[0];
  const last = controls[controls.length - 1];
  if (document.activeElement === (event.shiftKey ? first : last)) {
    event.preventDefault();
    (event.shiftKey ? last : first).focus();
  }
});

async function changeNotifications(group, ids, comments) {
  if (group.busy) return false;
  group.busy = true;
  const { list, index } = group;
  const resolving = comments !== undefined;
  try {
    if (resolving) {
      await invoke("resolve_client_errors", { ids, comments });
      showToast("The client will be notified when it next connects.", "success");
    } else {
      await invoke(group.client ? "delete_client_errors" : "delete_server_notifications", { ids });
    }
    return true;
  } catch (error) {
    showToast(String(error), "error");
    return false;
  } finally {
    await refreshNotifications();
    const next = list.children[Math.min(index, list.children.length - 1)]?.querySelector(".notification-copy")
      || document.getElementById("tabBtn-notifications");
    if (activeNotificationGroup === group) notificationOpener = next;
    else if (document.activeElement === document.body) next.focus();
    group.busy = false;
  }
}

async function refreshNotifications() {
  await Promise.all([loadServerNotifications(), loadClientErrors()]);
  await refreshNotificationBadge();
}

function renderNotificationRows(list, groups, client) {
  list.replaceChildren();
  if (!groups.length) {
    list.innerHTML = client ? '<p class="muted">No client errors reported.</p>' : '<p class="muted">No server notifications.</p>';
    return;
  }
  for (const reports of groups) {
    const latest = reports[0];
    const count = reports.length;
    const resolved = latest.resolved_at_ms != null;
    const level = client ? (resolved ? "success" : "error") : latest.level;
    const title = client ? latest.asset_title || latest.device_name || "Client error" : latest.title;
    const preview = client
      ? [latest.device_name, latest.kind, resolved ? latest.resolution_comments || "Resolved" : latest.message, latest.context].filter(Boolean).join(" • ")
      : latest.message;
    const time = notificationTime(latest);
    const label = [title, client && latest.device_name, client && latest.kind, client && (resolved ? "Resolved" : "Open"),
      client && latest.message, count > 1 && `${count} occurrences`, time].filter(Boolean).join(", ");
    const group = { reports, client, level, title, list, index: list.children.length };
    const row = document.createElement("div");
    row.className = `client-error-row notification-level-${level}`;
    row.innerHTML = `
      <button class="notification-copy" data-open-notification="${client ? "client" : "server"}-${esc(latest.id)}"
        aria-label="${esc(level)}, ${esc(label)}" aria-haspopup="dialog">
        <span class="client-error-message">${esc(title)}</span>
        ${count > 1 ? `<span class="notification-count">×${esc(count)}</span>` : ""}
        <span class="notification-preview">${esc(preview)}</span>
        <time>${esc(time)}</time>
      </button>
      ${client && !resolved ? `<button class="secondary-button compact" data-resolve-error="${esc(latest.id)}" aria-label="Resolve ${esc(label)}">Resolve</button>` : ""}
      <button class="danger-button notification-delete" title="Delete" aria-label="Delete ${esc(label)}"><i class="bi bi-x-lg" aria-hidden="true"></i></button>`;
    const open = row.querySelector(".notification-copy");
    open.onclick = () => openNotificationModal(group, open);
    const resolve = row.querySelector("[data-resolve-error]");
    if (resolve) resolve.onclick = () => openNotificationModal(group, resolve);
    row.querySelector(".notification-delete").onclick = () => changeNotifications(group, reports.map(report => report.id));
    list.append(row);
  }
}

async function loadServerNotifications() {
  const list = document.getElementById("serverNotificationsList");
  try {
    const groups = await invoke("list_server_notification_groups");
    const count = groups.length;
    document.getElementById("serverNotificationsCount").textContent = count ? `${count} notification${count === 1 ? "" : "s"}` : "";
    document.getElementById("clearServerNotificationsBtn").classList.toggle("d-none", !count);
    renderNotificationRows(list, groups, false);
  } catch (error) {
    list.innerHTML = '<p class="muted">Unable to load server notifications.</p>';
    showToast(String(error), "error");
  }
}

async function loadClientErrors() {
  const list = document.getElementById("clientErrorsList");
  try {
    const groups = await invoke("list_client_error_groups");
    const openCount = groups.filter(group => group[0].resolved_at_ms == null).length;
    const resolvedCount = groups.length - openCount;
    document.getElementById("clientErrorsCount").textContent = groups.length ? `${openCount} open${resolvedCount ? ` • ${resolvedCount} resolved` : ""}` : "";
    document.getElementById("clearClientErrorsBtn").classList.toggle("d-none", !groups.length);
    renderNotificationRows(list, groups, true);
  } catch (error) {
    list.innerHTML = '<p class="muted">Unable to load client errors.</p>';
    showToast(String(error), "error");
  }
}

document.getElementById("clearServerNotificationsBtn").addEventListener("click", async () => {
  try {
    await invoke("clear_server_notifications");
    showToast("Cleared server notifications.", "success");
    await refreshNotifications();
  } catch (error) {
    showToast(String(error), "error");
  }
});

document.getElementById("clearClientErrorsBtn").addEventListener("click", async () => {
  try {
    await invoke("clear_client_errors");
    showToast("Cleared client errors.", "success");
    await refreshNotifications();
  } catch (error) {
    showToast(String(error), "error");
  }
});
