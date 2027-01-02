"use strict";

// SWARM account site: sign-in, dashboard, account, desktop approval, admin.
// Plain JS, no framework. Views are <section id="view-*"> toggled by the
// hash router; every list is rendered from the JSON API.

// ---------- helpers ----------

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => [...root.querySelectorAll(selector)];

function esc(value) {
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
    const error = new Error(payload?.message || `Request failed (${response.status})`);
    error.status = response.status;
    error.code = payload?.code;
    throw error;
  }
  return payload;
}

function toast(message, kind = "info") {
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = message;
  $("#toasts").append(el);
  setTimeout(() => el.remove(), kind === "error" ? 8000 : 4500);
}

function confirmAction(title, text, okLabel = "Confirm") {
  const dialog = $("#confirm-dialog");
  $("#confirm-title").textContent = title;
  $("#confirm-text").textContent = text;
  $("#confirm-ok").textContent = okLabel;
  dialog.showModal();
  return new Promise((resolve) => {
    const done = (value) => {
      dialog.close();
      $("#confirm-ok").onclick = null;
      $("#confirm-cancel").onclick = null;
      resolve(value);
    };
    $("#confirm-ok").onclick = () => done(true);
    $("#confirm-cancel").onclick = () => done(false);
    dialog.oncancel = () => done(false);
  });
}

function ago(iso) {
  if (!iso) return "never";
  const secs = Math.round((Date.now() - new Date(iso).getTime()) / 1000);
  if (secs < 0) return "just now";
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86400) return `${Math.floor(secs / 3600)}h ago`;
  if (secs < 86400 * 30) return `${Math.floor(secs / 86400)}d ago`;
  return new Date(iso).toLocaleDateString();
}

function when(iso) {
  if (!iso) return `<span class="subtle">never</span>`;
  return `<span title="${esc(new Date(iso).toLocaleString())}">${esc(ago(iso))}</span>`;
}

function date(iso) {
  return iso ? `<span title="${esc(new Date(iso).toLocaleString())}">${esc(new Date(iso).toLocaleDateString())}</span>` : "—";
}

function plural(n, word) {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

const PROVIDER_NAMES = { google: "Google", microsoft: "Microsoft", github: "GitHub", password: "Password", passkey: "Passkey", desktop: "Desktop app" };
const PROVIDER_MARKS = { google: "G", microsoft: "⊞", github: "◆" };
// Google's logo may only appear unaltered on its own button (.button.google).
// https://developers.google.com/identity/branding-guidelines
const GOOGLE_LOGO = `<img src="/google-g.png" width="20" height="20" alt="" />`;
const KEY_MARK = `<svg class="key-mark" viewBox="0 0 24 24" width="16" height="16"><circle cx="8" cy="12" r="4.5" /><path d="M12.5 12H21v3.5M17 12v3" /></svg>`;

// Every way an account can sign in, for the admin lists.
function signInMethods(u) {
  return [u.has_password ? "Password" : "", ...u.providers.map((p) => PROVIDER_NAMES[p]), u.passkeys ? "Passkey" : ""].filter(Boolean).join(", ");
}
const DEVICE_TYPES = { server: "Media server", client: "Client device", both: "Server + client" };

const PLATFORMS = { macos: "macOS", windows: "Windows", linux: "Linux", android: "Android phone or tablet", "android-tv": "Fire TV", firetv: "Fire TV", roku: "Roku", ios: "iPhone or iPad", "swarm app": "Fire TV, phone or tablet", test: "Test" };
function platform(value) {
  const key = String(value || "").toLowerCase();
  if (key.startsWith("firetv")) return "Fire TV";
  return Object.hasOwn(PLATFORMS, key) ? PLATFORMS[key] : value || "";
}

function deviceIcon(type) {
  return type === "client"
    ? `<span class="item-icon" aria-hidden="true">▭</span>`
    : `<span class="item-icon server" aria-hidden="true">▣</span>`;
}

function status(online) {
  return `<span class="dot${online ? " on" : ""}" title="${online ? "Online now" : "Offline"}"></span>`;
}

// ---------- state & routing ----------

let session = { authenticated: false };
let providers = [];
let passkeysOffered = false;
let authMode = "login";
let adminTab = "overview";
let adminData = {};

const VIEWS = ["loading", "auth", "reset", "desktop", "dashboard", "account", "admin"];
const TITLES = {
  auth: "Sign in", reset: "Reset password", desktop: "Approve sign-in",
  dashboard: "Dashboard", account: "Account", admin: "Admin",
};

function showView(name) {
  for (const view of VIEWS) $(`#view-${view}`).hidden = view !== name;
  document.title = `SWARM — ${TITLES[name] || "Account"}`;
  for (const link of $$("[data-nav]")) {
    link.toggleAttribute("aria-current", link.dataset.nav === name);
    if (link.dataset.nav === name) link.setAttribute("aria-current", "page");
  }
}

function pendingDesktopFlow() {
  return sessionStorage.getItem("swarm-desktop-flow");
}

function pendingEnrollment() {
  return sessionStorage.getItem("swarm-enroll");
}

// One-shot hash tokens from emails and provider redirects are consumed
// here, then replaced with a normal route.
async function consumeHashTokens() {
  const hash = location.hash.slice(1);
  const verify = hash.match(/^verify=([0-9a-f]+)$/);
  if (verify) {
    try {
      await api("/api/v1/auth/verify", { method: "POST", body: { token: verify[1] } });
      toast("Email confirmed. Thanks!", "success");
      // What the pages offer depends on it, so don't keep the old answer.
      await refreshSession();
    } catch (err) { toast(err.message, "error"); }
    history.replaceState(null, "", "#/dashboard");
  }
  const desktop = hash.match(/^desktop=([0-9a-f]{32})$/);
  if (desktop) {
    sessionStorage.setItem("swarm-desktop-flow", desktop[1]);
    history.replaceState(null, "", "#/desktop");
  }
  const enroll = hash.match(/^enroll=([0-9a-f]{64})$/);
  if (enroll) {
    sessionStorage.setItem("swarm-enroll", enroll[1]);
    history.replaceState(null, "", "#/dashboard");
  }
  const oauthError = hash.match(/^oauth_error=([a-z_]+)$/);
  if (oauthError) {
    const messages = {
      cancelled: "Sign-in was cancelled.",
      email_unverified: "That email already has a SWARM account. Sign in with your password, then link this provider from your Account page.",
      already_linked: "That provider account is already linked to a different SWARM account.",
      disabled: "This account has been disabled.",
      provider_unavailable: "That sign-in option isn't available right now.",
      login_required: "Sign in first, then link the provider.",
    };
    toast(messages[oauthError[1]] || "Sign-in didn't complete. Please try again.", "error");
    history.replaceState(null, "", pendingDesktopFlow() ? "#/desktop" : "#/");
  }
  const linked = hash.match(/^linked=([a-z]+)$/);
  if (linked) {
    toast(`${PROVIDER_NAMES[linked[1]] || linked[1]} is now linked.`, "success");
    history.replaceState(null, "", "#/account");
  }
  if (hash === "signed-in") history.replaceState(null, "", pendingDesktopFlow() ? "#/desktop" : "#/dashboard");
}

async function route() {
  await consumeHashTokens();
  const hash = location.hash.slice(1);
  const reset = hash.match(/^reset=([0-9a-f]+)$/);
  if (reset) {
    showView("reset");
    $("#reset-form").dataset.token = reset[1];
    return;
  }
  const signedIn = session.authenticated;
  $("#nav-signed-in").hidden = !signedIn;
  $("#nav-signed-out").hidden = signedIn;
  if (!signedIn) {
    $("#desktop-hint").hidden = !pendingDesktopFlow();
    $("#enroll-hint").hidden = !pendingEnrollment();
    renderSso();
    showView("auth");
    return;
  }
  const path = hash.replace(/^\//, "") || "dashboard";
  if (pendingDesktopFlow() && path !== "account" && path !== "admin") {
    showView("desktop");
    await renderDesktopApproval();
    return;
  }
  if (path.startsWith("admin") && session.is_admin) {
    showView("admin");
    await renderAdmin();
  } else if (path === "account") {
    showView("account");
    await renderAccount();
  } else {
    if (path !== "dashboard") history.replaceState(null, "", "#/dashboard");
    showView("dashboard");
    await renderDashboard();
  }
}

async function refreshSession() {
  session = await api("/api/v1/auth/session");
  if (session.authenticated) {
    $("#nav-email").textContent = session.email;
    $("#nav-avatar").textContent = (session.email || "?").slice(0, 1).toUpperCase();
    $("#nav-admin").hidden = !session.is_admin;
  }
}

// ---------- sign in ----------

function renderSso() {
  const box = $("#sso-buttons");
  const ret = pendingDesktopFlow() ? `?return=${encodeURIComponent(`desktop=${pendingDesktopFlow()}`)}` : "";
  box.innerHTML = providers.map((p) => `
    <a class="button ${p === "google" ? "google" : "secondary"}" href="/api/v1/oauth/${p}/start${ret}">
      <span class="sso-mark" aria-hidden="true">${p === "google" ? GOOGLE_LOGO : PROVIDER_MARKS[p]}</span>
      Continue with ${PROVIDER_NAMES[p]}</a>`).join("");
  const passkey = authMode === "login" && passkeysSupported();
  $("#passkey-login").hidden = !passkey;
  $("#sso-divider").hidden = providers.length === 0 && !passkey;
  // Lets the browser offer saved passkeys when the email field is focused.
  $("#auth-email").autocomplete = passkey ? "username webauthn" : "username";
  if (passkey) offerPasskeyAutofill(); else stopPasskeyPrompt();
}

// ---------- passkeys ----------

// The service offers passkeys and this browser can use them.
function passkeysSupported() {
  return passkeysOffered && !!window.PublicKeyCredential && !!navigator.credentials;
}

function bytesFromBase64Url(text) {
  const padded = text.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(text.length / 4) * 4, "=");
  return Uint8Array.from(atob(padded), (ch) => ch.charCodeAt(0));
}

function base64UrlFromBytes(buffer) {
  let binary = "";
  for (const byte of new Uint8Array(buffer)) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

const withBinaryId = (entry) => ({ ...entry, id: bytesFromBase64Url(entry.id) });

// The person closed or dismissed the browser's prompt, or we replaced it.
function passkeyPromptClosed(err) {
  return err?.name === "NotAllowedError" || err?.name === "AbortError";
}

let passkeyPrompt = null;
let passkeyRefresh = null;

function stopPasskeyPrompt() {
  clearTimeout(passkeyRefresh);
  passkeyPrompt?.abort();
  passkeyPrompt = null;
}

// Have the browser answer a sign-in challenge, ready for passkey/finish.
async function askForPasskey(started, options = {}) {
  const credential = await navigator.credentials.get({
    publicKey: {
      ...started.publicKey,
      challenge: bytesFromBase64Url(started.publicKey.challenge),
      allowCredentials: (started.publicKey.allowCredentials || []).map(withBinaryId),
    },
    ...options,
  });
  const response = credential.response;
  return {
    ceremony: started.ceremony,
    credential: {
      id: credential.id,
      rawId: base64UrlFromBytes(credential.rawId),
      type: credential.type,
      response: {
        authenticatorData: base64UrlFromBytes(response.authenticatorData),
        clientDataJSON: base64UrlFromBytes(response.clientDataJSON),
        signature: base64UrlFromBytes(response.signature),
        userHandle: response.userHandle ? base64UrlFromBytes(response.userHandle) : null,
      },
    },
  };
}

// Ask the browser for a passkey and sign in with it. `autofill` waits quietly
// in the email field's suggestions; otherwise the browser's prompt opens.
async function passkeySignIn(autofill) {
  stopPasskeyPrompt();
  const prompt = passkeyPrompt = new AbortController();
  // Whether to go back to offering passkeys in the email field afterwards.
  let offerAgain = !autofill;
  try {
    let started;
    try {
      started = await api("/api/v1/auth/passkey/start", { method: "POST" });
    } catch (err) {
      if (autofill) return;
      throw err;
    }
    if (prompt.signal.aborted) return;
    // A challenge lasts five minutes, so a waiting autofill offer is renewed.
    if (autofill) {
      passkeyRefresh = setTimeout(() => {
        if (passkeyPrompt !== prompt) return;
        stopPasskeyPrompt();
        offerPasskeyAutofill();
      }, 4 * 60 * 1000);
    }
    const answer = await askForPasskey(started, {
      signal: prompt.signal,
      ...(autofill ? { mediation: "conditional" } : {}),
    });
    // A passkey was chosen, so a refusal below is worth another offer.
    offerAgain = true;
    await api("/api/v1/auth/passkey/finish", { method: "POST", body: answer });
    offerAgain = false;
    stopPasskeyPrompt();
    await refreshSession();
    if (!pendingDesktopFlow()) history.replaceState(null, "", "#/dashboard");
    await route();
  } catch (err) {
    if (!passkeyPromptClosed(err)) toast(err.message, "error");
  } finally {
    // Unless something newer replaced this prompt, it is over.
    if (passkeyPrompt === prompt) {
      stopPasskeyPrompt();
      if (offerAgain) offerPasskeyAutofill();
    }
  }
}

async function offerPasskeyAutofill() {
  if (passkeyPrompt || session.authenticated || authMode !== "login" || !passkeysSupported()) return;
  const available = await window.PublicKeyCredential.isConditionalMediationAvailable?.().catch(() => false);
  if (!available || passkeyPrompt || session.authenticated || authMode !== "login" || $("#view-auth").hidden) return;
  passkeySignIn(true);
}

$("#passkey-signin").addEventListener("click", async (event) => {
  const button = event.currentTarget;
  button.disabled = true;
  try { await passkeySignIn(false); } finally { button.disabled = false; }
});

async function createPasskey() {
  const started = await api("/api/v1/me/passkeys/start", { method: "POST" });
  let credential;
  try {
    credential = await navigator.credentials.create({ publicKey: {
      ...started.publicKey,
      challenge: bytesFromBase64Url(started.publicKey.challenge),
      user: withBinaryId(started.publicKey.user),
      excludeCredentials: (started.publicKey.excludeCredentials || []).map(withBinaryId),
    } });
  } catch (err) {
    if (err?.name === "InvalidStateError") {
      toast("This device's passkey is already on your account.");
      return;
    }
    if (passkeyPromptClosed(err)) return;
    throw err;
  }
  const created = await api("/api/v1/me/passkeys/finish", { method: "POST", body: {
    ceremony: started.ceremony,
    credential: {
      id: credential.id,
      rawId: base64UrlFromBytes(credential.rawId),
      type: credential.type,
      response: {
        attestationObject: base64UrlFromBytes(credential.response.attestationObject),
        clientDataJSON: base64UrlFromBytes(credential.response.clientDataJSON),
      },
    },
  } });
  toast(`Passkey created: ${created.name}.`, "success");
}

$("#passkey-create").addEventListener("click", async (event) => {
  const button = event.currentTarget;
  button.disabled = true;
  try {
    await createPasskey();
    await renderPasskeys();
  } catch (err) { toast(err.message, "error"); } finally { button.disabled = false; }
});

async function renderPasskeys() {
  $("#passkeys-panel").hidden = !passkeysOffered;
  if (!passkeysOffered) return;
  const confirmed = session.email_verified === true;
  $("#passkey-create").hidden = !confirmed || !passkeysSupported();
  $("#passkey-verify").hidden = confirmed;
  const { passkeys } = await api("/api/v1/me/passkeys");
  $("#account-passkeys").innerHTML = passkeys.length ? passkeys.map((p) => `
    <div class="item"><span class="item-icon" aria-hidden="true">${KEY_MARK}</span>
      <div><div class="item-title">${esc(p.name)}</div>
        <div class="item-meta">Created ${esc(new Date(p.created_at).toLocaleDateString())} · last used ${esc(ago(p.last_used_at))}</div></div>
      <button type="button" class="button small danger" data-passkey-remove="${esc(p.id)}" data-name="${esc(p.name)}">Remove</button>
    </div>`).join("")
    : `<div class="empty">No passkeys yet. Create one to sign in with your face, fingerprint, or screen lock.</div>`;
}

for (const button of $$("[data-auth-mode]")) {
  button.addEventListener("click", () => {
    authMode = button.dataset.authMode;
    for (const b of $$("[data-auth-mode]")) b.setAttribute("aria-pressed", String(b === button));
    $("#auth-submit").textContent = authMode === "login" ? "Sign in" : "Create account";
    $("#auth-hint").hidden = authMode === "login";
    $("#auth-password").autocomplete = authMode === "login" ? "current-password" : "new-password";
    $("#forgot").hidden = authMode !== "login";
    renderSso();
  });
}

$("#auth-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const email = $("#auth-email").value.trim();
  const password = $("#auth-password").value;
  if (!email || !password) { toast("Enter your email and password.", "error"); return; }
  const submit = $("#auth-submit");
  submit.disabled = true;
  try {
    if (authMode === "register") {
      await api("/api/v1/auth/register", { method: "POST", body: { email, password } });
    }
    await api("/api/v1/auth/login", { method: "POST", body: { email, password } });
    $("#auth-password").value = "";
    stopPasskeyPrompt();
    await refreshSession();
    if (authMode === "register") toast("Welcome to SWARM! Check your inbox to confirm your email.", "success");
    if (!pendingDesktopFlow()) history.replaceState(null, "", "#/dashboard");
    await route();
  } catch (err) {
    toast(err.message, "error");
  } finally {
    submit.disabled = false;
  }
});

$("#forgot").addEventListener("click", async () => {
  const email = $("#auth-email").value.trim();
  if (!email) { toast("Enter your email first, then choose Forgot your password.", "error"); return; }
  try {
    await api("/api/v1/auth/request-reset", { method: "POST", body: { email } });
    toast("If that account exists, a reset link is on its way.", "success");
  } catch (err) { toast(err.message, "error"); }
});

$("#reset-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    await api("/api/v1/auth/reset", {
      method: "POST",
      body: { token: event.target.dataset.token, new_password: $("#reset-password").value },
    });
    toast("Password saved. Sign in with your new password.", "success");
    history.replaceState(null, "", "#/");
    await refreshSession();
    await route();
  } catch (err) { toast(err.message, "error"); }
});

$("#logout").addEventListener("click", async () => {
  stopPasskeyPrompt();
  await api("/api/v1/auth/logout", { method: "POST" }).catch(() => {});
  session = { authenticated: false };
  history.replaceState(null, "", "#/");
  await route();
});

// ---------- desktop approval ----------

async function renderDesktopApproval() {
  const flowId = pendingDesktopFlow();
  const body = $("#desktop-body");
  body.innerHTML = `<div class="loading">Loading request…</div>`;
  let flow;
  try {
    flow = await api(`/api/v1/desktop-auth/${flowId}`);
  } catch (err) {
    sessionStorage.removeItem("swarm-desktop-flow");
    body.innerHTML = `
      <p class="eyebrow violet" style="justify-content:center">DESKTOP SIGN-IN</p>
      <h2 id="desktop-title">This request has expired.</h2>
      <p class="muted" style="margin:12px 0 20px">${esc(err.message)}</p>
      <a class="button secondary" href="#/dashboard">Go to dashboard</a>`;
    return;
  }
  if (flow.approved) {
    sessionStorage.removeItem("swarm-desktop-flow");
    desktopDone(flow);
    return;
  }
  body.innerHTML = `
    <p class="eyebrow violet" style="justify-content:center">DESKTOP SIGN-IN</p>
    <h2 id="desktop-title">Sign in to SWARM on <em class="gold-text">${esc(flow.device_name)}</em>?</h2>
    <p class="muted" style="margin-top:10px">Check that this code matches the one in the SWARM app.</p>
    <div class="code-display">${esc(flow.user_code)}</div>
    <p class="subtle" style="margin-bottom:20px">${esc(platform(flow.platform))} · SWARM ${esc(flow.app_version)} · signing in as <b>${esc(session.email)}</b></p>
    <div class="row-actions" style="justify-content:center">
      <button type="button" class="button ghost" id="desktop-deny">Not me</button>
      <button type="button" class="button primary" id="desktop-approve">Approve</button>
    </div>`;
  $("#desktop-approve").addEventListener("click", async () => {
    try {
      await api(`/api/v1/desktop-auth/${flowId}/approve`, { method: "POST" });
      sessionStorage.removeItem("swarm-desktop-flow");
      desktopDone(flow);
    } catch (err) { toast(err.message, "error"); }
  });
  $("#desktop-deny").addEventListener("click", () => {
    sessionStorage.removeItem("swarm-desktop-flow");
    toast("Request ignored. Nothing was signed in.");
    history.replaceState(null, "", "#/dashboard");
    route();
  });
}

function desktopDone(flow) {
  $("#desktop-body").innerHTML = `
    <p class="eyebrow" style="justify-content:center"><span class="tiny-hex"></span> ALL SET</p>
    <h2 id="desktop-title">${esc(flow.device_name)} is signed in.</h2>
    <p class="muted" style="margin:12px 0 22px">Head back to the SWARM app. It continues on its own, and you can close this tab.</p>
    <a class="button secondary" href="#/dashboard">Open my dashboard</a>`;
}

// ---------- dashboard ----------

// Linking a media server always takes a click here, so a link someone else
// sent can't register a server to this account.
function renderEnrollment() {
  $("#enroll-banner").hidden = !pendingEnrollment();
  $("#enroll-confirm").hidden = !session.email_verified;
  $("#enroll-status").textContent = session.email_verified
    ? `Link this media server to ${session.email}?`
    : "Confirm your email, then return to this tab to finish linking your media server.";
}

$("#enroll-confirm").addEventListener("click", async (event) => {
  const button = event.currentTarget;
  button.disabled = true;
  try {
    await api("/api/platform/v1/enrollments/claim", { method: "POST", body: { token: pendingEnrollment() } });
    sessionStorage.removeItem("swarm-enroll");
    toast("Media server linked to your account.", "success");
    renderEnrollment();
  } catch (err) { toast(err.message, "error"); } finally { button.disabled = false; }
});

$("#enroll-dismiss").addEventListener("click", () => {
  sessionStorage.removeItem("swarm-enroll");
  renderEnrollment();
});

// The email may have been confirmed in another tab.
window.addEventListener("focus", async () => {
  if (!session.authenticated || session.email_verified) return;
  try {
    await refreshSession();
    // Still unconfirmed: leave the page, and anything typed in it, alone.
    if (session.authenticated && !session.email_verified) return;
    await route();
  } catch (err) { toast(err.message, "error"); }
});

async function renderDashboard() {
  renderEnrollment();
  $("#verify-banner").hidden = session.email_verified !== false;
  $("#dash-devices").innerHTML = `<div class="loading">Loading…</div>`;
  const [{ swarms }, { devices }] = await Promise.all([
    api("/api/v1/swarms"),
    api("/api/v1/me/devices"),
  ]);
  const servers = devices.filter((d) => d.device_type !== "client");
  const lanTvs = servers.reduce((n, d) => n + d.lan_clients.length, 0);
  const online = devices.filter((d) => d.online).length;
  $("#dash-stats").innerHTML = `
    <div class="stat gold"><b>${servers.length}</b><span>Media servers</span></div>
    <div class="stat"><b>${online}<span class="subtle"> / ${devices.length}</span></b><span>Devices online</span></div>
    <div class="stat"><b>${lanTvs}</b><span>Devices on home networks</span></div>
    <div class="stat"><b>${swarms.length}</b><span>Swarms</span></div>`;

  // Servers first, each with its home-network devices nested; then clients.
  const ordered = [...servers, ...devices.filter((d) => d.device_type === "client")];
  $("#dash-devices").innerHTML = ordered.length ? ordered.map((d) => `
    <div class="item">
      ${deviceIcon(d.device_type)}
      <div>
        <div class="item-title">${status(d.online)} ${esc(d.name)}
          <span class="pill">${esc(DEVICE_TYPES[d.device_type] || d.device_type)}</span></div>
        <div class="item-meta">${esc(platform(d.platform))} · v${esc(d.app_version)} · seen ${esc(ago(d.last_seen_at))}${d.swarms.length ? ` · ${esc(d.swarms.map((s) => s.name).join(", "))}` : ""}</div>
      </div>
      <button type="button" class="button small danger" data-revoke="${esc(d.device_id)}" data-name="${esc(d.name)}">Sign out</button>
      ${d.lan_clients.length ? `<div class="nested">${d.lan_clients.map((c) => `
        <div class="nested-row"><span class="dot${c.last_seen_at && Date.now() - new Date(c.last_seen_at) < 600000 ? " on" : ""}"></span>
          <b>${esc(c.name)}</b><span>${esc(platform(c.platform))} · home network</span><span class="subtle">last connected ${esc(ago(c.last_seen_at))}</span></div>`).join("")}</div>` : ""}
    </div>`).join("")
    : `<div class="empty">No devices yet. <a class="text-link" href="https://swarm-media.tv/#downloads">Install the media server</a> and sign in from the app.</div>`;

  $("#dash-swarms").innerHTML = swarms.length ? swarms.map((s) => `
    <div class="item">
      <span class="item-icon" aria-hidden="true">⬡</span>
      <div>
        <div class="item-title">${esc(s.name)} ${s.managed ? `<span class="pill gold">Media server</span>` : ""}</div>
        <div class="item-meta">${plural(s.device_count, "device")} · created ${esc(new Date(s.created_at).toLocaleDateString())}</div>
      </div>
      ${s.managed
        ? `<a class="button small secondary" href="#/account">Add a device</a>`
        : `<div class="row-actions">
            <button type="button" class="button small secondary" data-code="${esc(s.id)}" data-name="${esc(s.name)}">Join code</button>
            <button type="button" class="button small danger" data-delete-swarm="${esc(s.id)}" data-name="${esc(s.name)}" aria-label="Delete ${esc(s.name)}">✕</button>
          </div>`}
    </div>`).join("")
    : `<div class="empty">No swarms yet. Your media server creates one when it signs in.</div>`;
}

$("#create-swarm").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    await api("/api/v1/swarms", { method: "POST", body: { name: $("#new-swarm-name").value } });
    $("#new-swarm-name").value = "";
    await renderDashboard();
  } catch (err) { toast(err.message, "error"); }
});

for (const button of $$("#resend-verify, #passkey-resend-verify, #add-device-resend-verify")) {
  button.addEventListener("click", async () => {
    try {
      await api("/api/v1/auth/resend-verification", { method: "POST" });
      toast("Confirmation email sent.", "success");
    } catch (err) { toast(err.message, "error"); }
  });
}

document.addEventListener("click", async (event) => {
  const target = event.target.closest("[data-revoke],[data-code],[data-delete-swarm],[data-desktop-revoke],[data-unlink],[data-passkey-remove]");
  if (!target) return;
  try {
    if (target.dataset.revoke) {
      if (!await confirmAction(`Sign out ${target.dataset.name}?`, "It loses access to your media servers right away and must be set up again to reconnect. Media servers that belong to other people are not affected.", "Sign out device")) return;
      await api(`/api/v1/devices/${encodeURIComponent(target.dataset.revoke)}`, { method: "DELETE" });
      toast(`${target.dataset.name} was signed out.`, "success");
      await renderDashboard();
    } else if (target.dataset.code) {
      const result = await api(`/api/v1/swarms/${encodeURIComponent(target.dataset.code)}/codes`, { method: "POST", body: {} });
      await confirmAction(
        `Join code for ${target.dataset.name}`,
        `${result.code.replace(/(\d{4})(\d{4})/, "$1 $2")}. Enter it on the device you want to add. It works once and expires at ${new Date(result.expires_at).toLocaleTimeString()}.`,
        "Done",
      );
    } else if (target.dataset.deleteSwarm) {
      if (!await confirmAction(`Delete ${target.dataset.name}?`, "Its devices stay registered but can no longer reach each other through this swarm.", "Delete swarm")) return;
      await api(`/api/v1/swarms/${encodeURIComponent(target.dataset.deleteSwarm)}`, { method: "DELETE" });
      await renderDashboard();
    } else if (target.dataset.desktopRevoke) {
      if (!await confirmAction(`Sign out ${target.dataset.name}?`, "The media server on that computer stops until someone signs in again.", "Sign out computer")) return;
      await api(`/api/v1/me/desktop-sessions/${encodeURIComponent(target.dataset.desktopRevoke)}`, { method: "DELETE" });
      await renderAccount();
    } else if (target.dataset.unlink) {
      if (!await confirmAction(`Unlink ${PROVIDER_NAMES[target.dataset.unlink]}?`, "You won't be able to sign in with it until you link it again.", "Unlink")) return;
      await api(`/api/v1/me/providers/${target.dataset.unlink}`, { method: "DELETE" });
      await refreshSession();
      await renderAccount();
    } else if (target.dataset.passkeyRemove) {
      if (!await confirmAction(`Remove ${target.dataset.name}?`, "You won't be able to sign in with this passkey any more. It may still be listed on your device until you delete it there.", "Remove passkey")) return;
      await api(`/api/v1/me/passkeys/${encodeURIComponent(target.dataset.passkeyRemove)}`, { method: "DELETE" });
      toast("Passkey removed.", "success");
      await renderPasskeys();
    }
  } catch (err) { toast(err.message, "error"); }
});

// ---------- account ----------

async function renderAccount() {
  $("#account-profile").innerHTML = `
    <div><span>Email</span><b>${esc(session.email)}</b></div>
    <div><span>Status</span><b>${session.email_verified ? "Confirmed" : "Not confirmed"}</b></div>
    <div><span>Role</span><b>${session.is_admin ? "Administrator" : "Member"}</b></div>`;
  const linked = session.linked_providers || [];
  const available = providers.filter((p) => !linked.includes(p));
  // A provider that confirms the email of an unconfirmed account replaces its
  // other sign-in methods. Microsoft never confirms one.
  const replaces = (p) => !session.email_verified && p !== "microsoft";
  $("#account-providers").innerHTML = [
    `<div class="item"><span class="item-icon" aria-hidden="true">✱</span><div><div class="item-title">Password</div>
      <div class="item-meta">${session.has_password ? "Set" : "Not set. Add one below to sign in with email."}</div></div><span></span></div>`,
    ...linked.map((p) => `<div class="item"><span class="item-icon" aria-hidden="true">${PROVIDER_MARKS[p]}</span>
      <div><div class="item-title">${PROVIDER_NAMES[p]} <span class="pill green">Linked</span></div></div>
      <button type="button" class="button small ghost" data-unlink="${p}">Unlink</button></div>`),
    ...available.map((p) => `<div class="item"><span class="item-icon" aria-hidden="true">${PROVIDER_MARKS[p]}</span>
      <div><div class="item-title">${PROVIDER_NAMES[p]}</div><div class="item-meta">${replaces(p) ? "Not linked. Confirm your email first to keep your password and other sign-ins." : "Not linked"}</div></div>
      <a class="button small secondary" href="/api/v1/oauth/${p}/start?mode=link">Link</a></div>`),
  ].join("");
  $("#password-title").textContent = session.has_password ? "Change password" : "Set a password";
  $("#current-password-field").hidden = !session.has_password;
  await renderPasskeys();

  const { sessions } = await api("/api/v1/me/desktop-sessions");
  $("#account-desktops").innerHTML = sessions.length ? sessions.map((s) => `
    <div class="item">${deviceIcon("server")}
      <div><div class="item-title">${esc(s.device_name)}</div>
        <div class="item-meta">${esc(platform(s.platform))} · v${esc(s.app_version)} · last checked in ${esc(ago(s.last_verified_at))}</div></div>
      <button type="button" class="button small danger" data-desktop-revoke="${esc(s.id)}" data-name="${esc(s.device_name)}">Sign out</button>
    </div>`).join("")
    : `<div class="empty">No computers yet. Open the SWARM media server app to sign in.</div>`;

  $("#delete-account").disabled = !session.has_password;
  $("#delete-password").disabled = !session.has_password;
  $("#delete-hint").textContent = session.has_password
    ? "Enter your password to delete your account, its swarms, and its server registrations."
    : "Set a password above before deleting your account.";
  const [servers, preferences] = await Promise.all([
    api("/api/platform/v1/servers"),
    api("/api/platform/v1/preferences"),
  ]);
  $("#analytics-preference").checked = preferences.analytics;
  renderPlatformServers(servers);
  renderAddDevice(servers);
}

// ---------- add a device ----------

// The device shows a code and its owner types it here. Looking a code up never
// approves anything: that takes the Approve button on what comes back.

const ADD_DEVICE_ERRORS = {
  client_limit: "That server has reached its device limit. Remove a device from it, then try again.",
  rate_limited: "Too many tries. Wait a few minutes, then try again.",
};
const ROKU_NOTE = "A Roku plays from your server only on your home network. If it's somewhere else now, it connects once both are on the same network.";
let addDeviceServers = [];

function renderAddDevice(servers) {
  addDeviceServers = servers;
  const linked = servers.length > 0;
  $("#add-device-no-server").hidden = linked;
  $("#add-device-verify").hidden = !linked || session.email_verified;
  $("#add-device-form").hidden = !linked || !session.email_verified;
  // Back from confirming who they are at a sign-in provider.
  const code = sessionStorage.getItem("swarm-add-device");
  sessionStorage.removeItem("swarm-add-device");
  if (code && linked && session.email_verified) {
    $("#add-device-code").value = code;
    lookUpDevice();
  }
}

function addDeviceMessage(text) {
  $("#add-device-result").innerHTML = text ? `<p class="subtle" style="margin-top:12px">${esc(text)}</p>` : "";
}

// Run `action`, asking who is there first if they signed in too long ago.
async function addDeviceStep(action) {
  try {
    return await action();
  } catch (err) {
    if (err.code === "reauthenticate") {
      if (await confirmIdentity()) return lookUpDevice();
      return addDeviceMessage("The device was not added.");
    }
    return addDeviceMessage(ADD_DEVICE_ERRORS[err.code] || err.message);
  }
}

async function lookUpDevice() {
  const code = $("#add-device-code").value.replace(/\D/g, "");
  if (code.length !== 8) return addDeviceMessage("Enter the 8-digit code shown on your device.");
  addDeviceMessage("Checking…");
  return addDeviceStep(async () => {
    const found = await api("/api/platform/v1/activations/lookup", { method: "POST", body: { code } });
    showFoundDevice(found);
  });
}

function showFoundDevice(found) {
  const fixed = addDeviceServers.find((s) => s.id === found.server_id);
  const choices = addDeviceServers.filter((s) => s.website_approval);
  const box = $("#add-device-result");
  const server = fixed || (choices.length === 1 ? choices[0] : null);
  box.innerHTML = `
    <div class="item" style="margin-top:12px">${deviceIcon("client")}
      <div><div class="item-title">${esc(found.device_name)}</div>
        <div class="item-meta">${esc(platform(found.platform))}${server ? ` · for ${esc(server.name)}` : ""}</div></div><span></span></div>
    ${server ? "" : `<div class="field" style="margin-top:12px"><label for="add-device-server">Server</label>
      <select id="add-device-server">${choices.map((s) => `<option value="${esc(s.id)}">${esc(s.name)}</option>`).join("")}</select></div>`}
    <p style="margin:12px 0">Approve only a device you have in front of you. Someone could send you their code to get into your library.</p>
    ${found.platform === "roku" ? `<p class="subtle" style="margin-bottom:12px">${ROKU_NOTE}</p>` : ""}
    <div class="row-actions">
      <button type="button" class="button small ghost" id="add-device-cancel">Cancel</button>
      <button type="button" class="button small primary" id="add-device-approve">Approve</button>
    </div>`;
  $("#add-device-cancel").addEventListener("click", () => {
    $("#add-device-code").value = "";
    addDeviceMessage("The device was not added.");
  });
  $("#add-device-approve").addEventListener("click", (event) => {
    event.currentTarget.disabled = true;
    const serverId = server ? server.id : $("#add-device-server").value;
    addDeviceStep(async () => {
      await api("/api/platform/v1/activations/approve", { method: "POST", body: { confirmation: found.confirmation, server_id: serverId } });
      $("#add-device-code").value = "";
      addDeviceMessage(`${found.device_name} was approved and will connect shortly. You can remove it under Linked media servers.${found.platform === "roku" ? ` ${ROKU_NOTE}` : ""}`);
      const card = $$("#platformServers details").find((el) => el.dataset.server === serverId);
      if (card) {
        card.open = true;
        await card.loadDevices();
      }
    });
  });
}

$("#add-device-form").addEventListener("submit", (event) => {
  event.preventDefault();
  lookUpDevice();
});

// Resolves true once the person has signed in again, in place. A sign-in
// provider leaves the page instead and comes back to the account page.
function confirmIdentity() {
  const dialog = $("#reauth-dialog");
  const form = $("#reauth-form");
  const again = { "x-swarm-reauthenticate": "1" };
  form.hidden = !session.has_password;
  $("#reauth-password").value = "";
  $("#reauth-options").innerHTML = [
    passkeysSupported() ? `<button type="button" class="button secondary" id="reauth-passkey"><span class="sso-mark" aria-hidden="true">${KEY_MARK}</span> Use a passkey</button>` : "",
    ...(session.linked_providers || []).filter((p) => providers.includes(p)).map((p) => `
      <a class="button ${p === "google" ? "google" : "secondary"}" data-reauth-provider href="/api/v1/oauth/${p}/start?mode=reauth">
        <span class="sso-mark" aria-hidden="true">${p === "google" ? GOOGLE_LOGO : PROVIDER_MARKS[p]}</span> Continue with ${PROVIDER_NAMES[p]}</a>`),
  ].join("");
  for (const link of $$("[data-reauth-provider]")) {
    link.addEventListener("click", () => sessionStorage.setItem("swarm-add-device", $("#add-device-code").value));
  }
  dialog.showModal();
  return new Promise((resolve) => {
    const done = (value) => { dialog.close(); $("#reauth-password").value = ""; resolve(value); };
    const attempt = (signIn) => async (event) => {
      event.preventDefault();
      try {
        await signIn();
        done(true);
      } catch (err) { if (!passkeyPromptClosed(err)) toast(err.message, "error"); }
    };
    form.onsubmit = attempt(() => api("/api/v1/auth/login", {
      method: "POST", headers: again, body: { email: session.email, password: $("#reauth-password").value },
    }));
    const passkey = $("#reauth-passkey");
    if (passkey) {
      passkey.onclick = attempt(async () => {
        const started = await api("/api/v1/auth/passkey/start", { method: "POST" });
        await api("/api/v1/auth/passkey/finish", { method: "POST", headers: again, body: await askForPasskey(started) });
      });
    }
    $("#reauth-cancel").onclick = () => done(false);
    dialog.oncancel = () => done(false);
  });
}

const isoFromSeconds = (secs) => (secs ? new Date(secs * 1000).toISOString() : null);

function renderPlatformServers(servers) {
  const list = $("#platformServers");
  list.innerHTML = servers.length ? "" : `<div class="empty">No linked servers. In the media server app, open Swarm and choose Link this server.</div>`;
  for (const server of servers) {
    const path = `/api/platform/v1/servers/${encodeURIComponent(server.id)}`;
    const online = server.heartbeat_at && Date.now() / 1000 - server.heartbeat_at < 180;
    const card = document.createElement("details");
    card.dataset.server = server.id;
    card.innerHTML = `<summary>${status(online)} ${esc(server.name)} <span class="subtle">· last heartbeat ${esc(ago(isoFromSeconds(server.heartbeat_at)))}</span></summary>
      <p class="subtle" style="margin-top: 10px">Adding devices from this website is ${server.website_approval ? "on" : "off"}. Change it in SWARM Server, under My Devices.</p>
      <div class="list" data-server-devices style="margin: 10px 0"></div>
      <form class="inline-form" style="margin-bottom: 10px">
        <input type="text" value="${esc(server.name)}" maxlength="64" required aria-label="Server name" />
        <button class="button small secondary" type="submit">Rename</button>
        <button class="button small danger" type="button" data-remove>Remove</button>
      </form>`;
    const run = (action) => async (event) => {
      event.preventDefault();
      try { await action(); } catch (err) { toast(err.message, "error"); }
    };
    $("form", card).addEventListener("submit", run(async () => {
      await api(path, { method: "PUT", body: { name: $("input", card).value } });
      await renderAccount();
    }));
    $("[data-remove]", card).addEventListener("click", run(async () => {
      if (!await confirmAction(`Remove ${server.name}?`, "It leaves your account. Its existing device pairings stay in place.", "Remove server")) return;
      await api(path, { method: "DELETE" });
      await renderAccount();
    }));
    let request = 0;
    card.loadDevices = async () => {
      const current = ++request;
      const [devices, stats] = await Promise.all([api(`${path}/devices`), api(`${path}/statistics`)]);
      if (current !== request) return;
      const box = $("[data-server-devices]", card);
      box.innerHTML = `<p class="subtle">Optional metrics, last 7 days · ${plural(stats.connections, "connection")} · ${plural(Math.round(stats.duration_seconds / 60), "minute")}</p>`
        + (devices.length ? "" : `<p class="subtle">No devices added through SWARM yet.</p>`);
      for (const device of devices) {
        const row = document.createElement("div");
        row.className = "item";
        row.innerHTML = `${deviceIcon("client")}
          <div><div class="item-title">${esc(device.name)} · ${device.online ? "Online" : "Offline"}</div>
            <div class="item-meta">${esc(platform(device.platform))} · last seen ${esc(ago(isoFromSeconds(device.last_seen_at)))}</div></div>
          <button type="button" class="button small danger">Revoke</button>`;
        $("button", row).addEventListener("click", run(async () => {
          if (!await confirmAction(`Revoke ${device.name}?`, "It loses access to this server right away.", "Revoke device")) return;
          await api(`${path}/devices/${encodeURIComponent(device.id)}`, { method: "DELETE" });
          row.remove();
        }));
        box.append(row);
      }
    };
    card.addEventListener("toggle", run(async () => { if (card.open) await card.loadDevices(); }));
    list.append(card);
  }
}

$("#analytics-preference").addEventListener("change", async (event) => {
  const box = event.currentTarget;
  box.disabled = true;
  try {
    await api("/api/platform/v1/preferences", { method: "PUT", body: { analytics: box.checked } });
  } catch (err) {
    box.checked = !box.checked;
    toast(err.message, "error");
  } finally { box.disabled = false; }
});

$("#delete-account-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  if (!await confirmAction("Delete your account?", "This permanently removes your account, its swarms, and its server registrations.", "Delete account")) return;
  try {
    await api("/api/v1/auth/account", { method: "DELETE", body: { password: $("#delete-password").value } });
    $("#delete-password").value = "";
    toast("Account deleted.", "success");
    session = { authenticated: false };
    history.replaceState(null, "", "#/");
    await route();
  } catch (err) { toast(err.message, "error"); }
});

$("#password-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    await api("/api/v1/auth/password", { method: "POST", body: {
      current_password: $("#current-password").value,
      new_password: $("#new-password").value,
    } });
    $("#current-password").value = "";
    $("#new-password").value = "";
    toast("Password saved. Other browsers were signed out.", "success");
    await refreshSession();
    await renderAccount();
  } catch (err) { toast(err.message, "error"); }
});

// ---------- admin ----------

for (const tab of $$("[data-admin-tab]")) {
  tab.addEventListener("click", () => {
    adminTab = tab.dataset.adminTab;
    for (const t of $$("[data-admin-tab]")) t.setAttribute("aria-selected", String(t === tab));
    renderAdminTab();
  });
}
$("#admin-refresh").addEventListener("click", () => { adminData = {}; renderAdmin(); });

async function renderAdmin() {
  const body = $("#admin-body");
  if (!adminData.overview) body.innerHTML = `<div class="loading">Loading…</div>`;
  try {
    const [overview, users, devices, swarms] = await Promise.all([
      api("/api/v1/admin/overview"),
      api("/api/v1/admin/users"),
      api("/api/v1/admin/devices"),
      api("/api/v1/admin/swarms"),
    ]);
    adminData = { ...adminData, overview, users: users.users, devices: devices.devices, swarms: swarms.swarms };
  } catch (err) {
    body.innerHTML = `<div class="empty">${esc(err.message)}</div>`;
    return;
  }
  $("#count-users").textContent = adminData.users.length;
  $("#count-devices").textContent = adminData.devices.filter((d) => !d.revoked).length;
  $("#count-swarms").textContent = adminData.swarms.length;
  renderAdminTab();
}

function renderAdminTab() {
  const renderers = { overview: adminOverview, users: adminUsers, devices: adminDevices, swarms: adminSwarms, logins: adminLogins, providers: adminProviders };
  renderers[adminTab]();
}

function barChart(title, total, series, key) {
  const max = Math.max(1, ...series.map((d) => d[key]));
  return `<div class="panel chart" data-chart>
    <div class="chart-title"><span class="subtle">${esc(title)} · last 14 days</span><b>${total}</b></div>
    <div class="bars">${series.map((d) => `
      <div class="bar-slot" tabindex="0" data-tip="${esc(new Date(`${d.day}T00:00:00Z`).toLocaleDateString(undefined, { month: "short", day: "numeric", timeZone: "UTC" }))}: ${d[key]}"
        aria-label="${esc(d.day)}: ${d[key]}"><div class="bar" style="height:${(d[key] / max) * 100}%"></div></div>`).join("")}
    </div>
    <div class="bar-axis"><span>${esc(series[0]?.day.slice(5) || "")}</span><span>${esc(series.at(-1)?.day.slice(5) || "")}</span></div>
  </div>`;
}

function wireChartTips(root) {
  for (const chart of $$("[data-chart]", root)) {
    const bars = $(".bars", chart);
    const tip = document.createElement("div");
    tip.className = "chart-tip";
    tip.hidden = true;
    bars.append(tip);
    const show = (slot) => {
      tip.textContent = slot.dataset.tip;
      tip.style.left = `${slot.offsetLeft + slot.offsetWidth / 2}px`;
      tip.style.top = `${slot.offsetTop + slot.offsetHeight - slot.firstElementChild.offsetHeight}px`;
      tip.hidden = false;
    };
    for (const slot of $$(".bar-slot", bars)) {
      slot.addEventListener("mouseenter", () => show(slot));
      slot.addEventListener("focus", () => show(slot));
      slot.addEventListener("mouseleave", () => { tip.hidden = true; });
      slot.addEventListener("blur", () => { tip.hidden = true; });
    }
  }
}

function adminOverview() {
  const o = adminData.overview;
  const signups = o.daily.reduce((n, d) => n + d.signups, 0);
  const logins = o.daily.reduce((n, d) => n + d.logins, 0);
  $("#admin-body").innerHTML = `
    <div class="stats six">
      <div class="stat gold"><b>${o.users}</b><span>Users</span><small>${o.verified_users} confirmed · ${o.admins} admin</small></div>
      <div class="stat"><b>${o.active_users_7d}</b><span>Active this week</span><small>${o.new_users_7d} new</small></div>
      <div class="stat"><b>${o.media_servers}</b><span>Media servers</span><small>${o.signed_in_desktops} signed-in apps</small></div>
      <div class="stat"><b>${o.devices_online}<span class="subtle"> / ${o.devices}</span></b><span>Devices online</span><small>${o.clients} clients · ${o.demo_devices} demo (${o.demo_devices_online} online)</small></div>
      <div class="stat"><b>${o.lan_clients}</b><span>Home-network devices</span><small>reported by servers</small></div>
      <div class="stat"><b>${o.swarms}</b><span>Swarms</span><small>${o.managed_swarms} from media servers</small></div>
    </div>
    <div class="charts">
      ${barChart("Sign-ups", signups, o.daily, "signups")}
      ${barChart("Sign-ins", logins, o.daily, "logins")}
    </div>
    <div class="panel">
      <div class="panel-head"><h3>Last 24 hours</h3></div>
      <div class="kv" style="margin-top:0">
        <div><span>Successful sign-ins</span><b>${o.logins_24h}</b></div>
        <div><span>Failed sign-ins</span><b>${o.failed_logins_24h}</b></div>
        <div><span>Disabled accounts</span><b>${o.disabled_users}</b></div>
      </div>
    </div>`;
  wireChartTips($("#admin-body"));
}

// Sortable, searchable table shared by the admin lists.
function dataTable({ id, columns, rows, search, rowHtml, empty }) {
  const state = (dataTable.state[id] ||= { q: "", sort: columns.find((c) => c.default)?.key, dir: -1 });
  let list = rows.filter((r) => !state.q || search(r).toLowerCase().includes(state.q.toLowerCase()));
  const col = columns.find((c) => c.key === state.sort);
  if (col?.value) {
    list = [...list].sort((a, b) => {
      const av = col.value(a) ?? "";
      const bv = col.value(b) ?? "";
      return (av > bv ? 1 : av < bv ? -1 : 0) * state.dir;
    });
  }
  return `<div class="table-wrap"><table data-table="${id}">
    <thead><tr>${columns.map((c) => `<th${c.value ? ` data-sort="${c.key}"` : ""}${c.num ? ` class="num"` : ""}
      ${state.sort === c.key ? ` aria-sort="${state.dir > 0 ? "ascending" : "descending"}"` : ""}>${esc(c.label)}</th>`).join("")}</tr></thead>
    <tbody>${list.length ? list.map(rowHtml).join("") : `<tr><td colspan="${columns.length}" class="empty">${esc(empty)}</td></tr>`}</tbody>
  </table></div>`;
}
dataTable.state = {};

function wireTable(id, rerender) {
  const table = $(`[data-table="${id}"]`);
  if (!table) return;
  for (const th of $$("th[data-sort]", table)) {
    th.addEventListener("click", () => {
      const state = dataTable.state[id];
      if (state.sort === th.dataset.sort) state.dir *= -1;
      else { state.sort = th.dataset.sort; state.dir = -1; }
      rerender();
    });
  }
}

function searchBox(id, placeholder, rerender, extra = "") {
  const value = dataTable.state[id]?.q || "";
  setTimeout(() => {
    const input = $(`#search-${id}`);
    if (!input) return;
    input.addEventListener("input", () => {
      (dataTable.state[id] ||= {}).q = input.value;
      rerender();
      const again = $(`#search-${id}`);
      again.focus();
      again.setSelectionRange(again.value.length, again.value.length);
    });
  });
  return `<div class="toolbar"><input type="search" id="search-${id}" placeholder="${esc(placeholder)}" value="${esc(value)}" aria-label="${esc(placeholder)}" />${extra}</div>`;
}

function userBadges(u) {
  return [
    u.is_admin ? `<span class="pill violet">Admin</span>` : "",
    u.disabled ? `<span class="pill red">Disabled</span>` : "",
    !u.email_verified ? `<span class="pill amber">Unconfirmed</span>` : "",
  ].join(" ");
}

function adminUsers() {
  const rerender = () => adminUsers();
  const table = dataTable({
    id: "users",
    rows: adminData.users,
    search: (u) => `${u.email} ${u.providers.join(" ")}${u.passkeys ? " passkey" : ""} ${u.last_login_ip || ""}`,
    empty: "No users match.",
    columns: [
      { key: "email", label: "User", value: (u) => u.email },
      { key: "created", label: "Registered", value: (u) => u.created_at, default: true },
      { key: "last", label: "Last sign-in", value: (u) => u.last_login_at || "" },
      { key: "count", label: "Sign-ins", num: true, value: (u) => u.login_count },
      { key: "devices", label: "Devices", num: true, value: (u) => u.device_count },
      { key: "swarms", label: "Swarms", num: true, value: (u) => u.swarm_count },
      { key: "methods", label: "Sign-in with" },
      { key: "actions", label: "" },
    ],
    rowHtml: (u) => `<tr class="clickable" data-user="${esc(u.id)}">
      <td><div class="cell-main">${esc(u.email)} ${userBadges(u)}</div>
        <div class="cell-sub">${u.last_login_ip ? `last IP ${esc(u.last_login_ip)}` : "never signed in"}${u.failed_logins_30d ? ` · ${u.failed_logins_30d} failed (30d)` : ""}</div></td>
      <td>${date(u.created_at)}</td>
      <td>${when(u.last_login_at)}</td>
      <td class="num">${u.login_count}</td>
      <td class="num">${u.device_count}</td>
      <td class="num">${u.swarm_count}</td>
      <td class="cell-sub">${esc(signInMethods(u))}</td>
      <td><div class="row-actions">${userActions(u)}</div></td>
    </tr>`,
  });
  $("#admin-body").innerHTML = `<div class="panel">${searchBox("users", "Search by email, provider, or IP", rerender)}${table}</div>`;
  wireTable("users", rerender);
}

function userActions(u) {
  if (u.protected || u.email === session.email) return `<span class="subtle">${u.protected ? "Protected" : "You"}</span>`;
  return `
    <button type="button" class="button small ghost" data-user-action="admin" data-id="${esc(u.id)}" data-on="${!u.is_admin}" data-email="${esc(u.email)}">${u.is_admin ? "Remove admin" : "Make admin"}</button>
    <button type="button" class="button small ghost" data-user-action="disable" data-id="${esc(u.id)}" data-on="${!u.disabled}" data-email="${esc(u.email)}">${u.disabled ? "Enable" : "Disable"}</button>
    <button type="button" class="button small danger" data-user-action="delete" data-id="${esc(u.id)}" data-email="${esc(u.email)}" aria-label="Delete ${esc(u.email)}">✕</button>`;
}

$("#admin-body").addEventListener("click", async (event) => {
  const action = event.target.closest("[data-user-action],[data-device-revoke],[data-expand]");
  if (action) {
    event.stopPropagation();
    await handleAdminAction(action);
    return;
  }
  const row = event.target.closest("tr[data-user]");
  if (row) openUserDrawer(row.dataset.user);
});

async function handleAdminAction(el) {
  try {
    if (el.dataset.expand) {
      const sub = $$(`[data-parent="${CSS.escape(el.dataset.expand)}"]`);
      const open = el.getAttribute("aria-expanded") === "true";
      for (const r of sub) r.hidden = open;
      el.setAttribute("aria-expanded", String(!open));
      return;
    }
    if (el.dataset.deviceRevoke) {
      if (!await confirmAction(`Revoke ${el.dataset.name}?`, "Its access to every media server stops immediately.", "Revoke device")) return;
      await api(`/api/v1/admin/devices/${encodeURIComponent(el.dataset.deviceRevoke)}`, { method: "DELETE" });
      toast(`${el.dataset.name} was revoked.`, "success");
    } else {
      const { userAction: kind, id, email } = el.dataset;
      const on = el.dataset.on === "true";
      if (kind === "admin") {
        if (!await confirmAction(on ? `Make ${email} an admin?` : `Remove admin from ${email}?`,
          on ? "They will see every user, device, and swarm, and can change accounts." : "They lose access to this Admin page.", on ? "Make admin" : "Remove admin")) return;
        await api(`/api/v1/admin/users/${id}/admin`, { method: "POST", body: { admin: on } });
      } else if (kind === "disable") {
        if (on && !await confirmAction(`Disable ${email}?`, "They are signed out everywhere, and their media servers stop at next launch.", "Disable account")) return;
        await api(`/api/v1/admin/users/${id}/disabled`, { method: "POST", body: { disabled: on } });
      } else if (kind === "delete") {
        if (!await confirmAction(`Delete ${email}?`, "This permanently removes the account, its swarms, and its devices. This cannot be undone.", "Delete account")) return;
        await api(`/api/v1/admin/users/${id}`, { method: "DELETE" });
        closeDrawer();
      }
      toast("Saved.", "success");
    }
    await renderAdmin();
    if ($(".drawer")) openUserDrawer($(".drawer").dataset.user);
  } catch (err) { toast(err.message, "error"); }
}

function deviceTypeCell(d) {
  return `<span class="pill${d.device_type === "client" ? "" : " gold"}">${esc(DEVICE_TYPES[d.device_type] || d.device_type)}</span>${d.demo ? ` <span class="pill">Demo</span>` : ""}`;
}

let deviceFilter = "all";
function adminDevices() {
  const rerender = () => adminDevices();
  const filters = { all: "All", servers: "Media servers", clients: "Clients", demo: "Demo", online: "Online", revoked: "Revoked" };
  const rows = adminData.devices.filter((d) => ({
    all: !d.revoked && !d.demo,
    servers: !d.revoked && d.device_type !== "client",
    clients: !d.revoked && !d.demo && d.device_type === "client",
    demo: !d.revoked && d.demo,
    online: d.online,
    revoked: d.revoked,
  })[deviceFilter]);
  const table = dataTable({
    id: "devices",
    rows,
    search: (d) => `${d.name} ${d.owner_email || ""} ${d.platform} ${d.swarms || ""} ${d.media_servers || ""} ${d.lan_clients.map((c) => c.name).join(" ")}`,
    empty: "No devices match.",
    columns: [
      { key: "name", label: "Device", value: (d) => d.name.toLowerCase() },
      { key: "type", label: "Type", value: (d) => d.device_type },
      { key: "owner", label: "Owner", value: (d) => d.owner_email || "" },
      { key: "where", label: "Swarm / server" },
      { key: "created", label: "Registered", value: (d) => d.created_at },
      { key: "seen", label: "Last connected", value: (d) => d.last_seen_at || "", default: true },
      { key: "actions", label: "" },
    ],
    rowHtml: (d) => `<tr>
      <td><div class="cell-main">${status(d.online)} ${esc(d.name)}</div><div class="cell-sub">${esc(platform(d.platform))} · v${esc(d.app_version)}</div></td>
      <td>${deviceTypeCell(d)}</td>
      <td>${d.owner_email ? esc(d.owner_email) : `<span class="subtle">${d.managed ? "Media server (no account yet)" : "—"}</span>`}</td>
      <td class="cell-sub">${d.device_type === "client" && d.media_servers ? `via ${esc(d.media_servers)}` : esc(d.swarms || "—")}</td>
      <td>${date(d.created_at)}</td>
      <td>${when(d.last_seen_at)}</td>
      <td><div class="row-actions">
        ${d.lan_clients.length ? `<button type="button" class="button small ghost" data-expand="lan-${esc(d.id)}" aria-expanded="false">${plural(d.lan_clients.length, "home device")}</button>` : ""}
        ${d.revoked ? `<span class="pill red">Revoked</span>` : `<button type="button" class="button small danger" data-device-revoke="${esc(d.id)}" data-name="${esc(d.name)}">Revoke</button>`}
      </div></td>
    </tr>${d.lan_clients.map((c) => `<tr class="sub" data-parent="lan-${esc(d.id)}" hidden>
      <td>↳ ${esc(c.name)}</td><td><span class="pill">${esc(c.transport === "http" ? "HTTP client" : "SWARM app")}</span></td>
      <td class="cell-sub">${esc(platform(c.platform))}</td><td class="cell-sub">home network of ${esc(d.name)}</td>
      <td>${date(c.paired_at)}</td><td>${when(c.last_seen_at)}</td><td class="cell-sub">reported ${esc(ago(c.reported_at))}</td></tr>`).join("")}`,
  });
  const pills = `<div class="switch" role="group" aria-label="Filter devices">${Object.entries(filters).map(([k, v]) =>
    `<button type="button" data-device-filter="${k}" aria-pressed="${k === deviceFilter}">${v}</button>`).join("")}</div>`;
  $("#admin-body").innerHTML = `<div class="panel">${searchBox("devices", "Search devices and owners", rerender, pills)}${table}</div>`;
  for (const b of $$("[data-device-filter]")) b.addEventListener("click", () => { deviceFilter = b.dataset.deviceFilter; rerender(); });
  wireTable("devices", rerender);
}

function adminSwarms() {
  const rerender = () => adminSwarms();
  const table = dataTable({
    id: "swarms",
    rows: adminData.swarms,
    search: (s) => `${s.name} ${s.owner_email || ""} ${s.server_name || ""} ${s.members.map((m) => m.name).join(" ")}`,
    empty: "No swarms match.",
    columns: [
      { key: "name", label: "Swarm", value: (s) => s.name.toLowerCase() },
      { key: "owner", label: "Owner", value: (s) => s.owner_email || "" },
      { key: "members", label: "Members", num: true, value: (s) => s.members.length },
      { key: "online", label: "Online", num: true, value: (s) => s.online },
      { key: "created", label: "Created", value: (s) => s.created_at, default: true },
      { key: "activity", label: "Last activity", value: (s) => s.last_activity_at || "" },
      { key: "actions", label: "" },
    ],
    rowHtml: (s) => `<tr>
      <td><div class="cell-main">${esc(s.name)} ${s.managed ? `<span class="pill gold">Media server</span>` : `<span class="pill">Join codes</span>`}</div>
        <div class="cell-sub">${s.server_name ? `run by ${esc(s.server_name)}` : ""}</div></td>
      <td>${s.owner_email ? esc(s.owner_email) : `<span class="subtle">No account yet</span>`}</td>
      <td class="num">${s.members.length}</td>
      <td class="num">${s.online}</td>
      <td>${date(s.created_at)}</td>
      <td>${when(s.last_activity_at)}</td>
      <td><div class="row-actions">${s.members.length ? `<button type="button" class="button small ghost" data-expand="sw-${esc(s.id)}" aria-expanded="false">Members</button>` : ""}</div></td>
    </tr>${s.members.map((m) => `<tr class="sub" data-parent="sw-${esc(s.id)}" hidden>
      <td>↳ ${status(m.online)} ${esc(m.name)}</td><td>${deviceTypeCell(m)}</td><td class="num"></td><td class="num"></td>
      <td>joined ${date(m.joined_at)}</td><td>${when(m.last_seen_at)}</td><td class="cell-sub">${esc(platform(m.platform))}</td></tr>`).join("")}`,
  });
  $("#admin-body").innerHTML = `<div class="panel">${searchBox("swarms", "Search swarms, owners, members", rerender)}${table}</div>`;
  wireTable("swarms", rerender);
}

async function adminLogins() {
  $("#admin-body").innerHTML = `<div class="loading">Loading…</div>`;
  const { logins } = await api("/api/v1/admin/logins?limit=300");
  const rerender = () => {
    const table = dataTable({
      id: "logins",
      rows: logins,
      search: (e) => `${e.email} ${e.method} ${e.ip} ${e.user_agent}`,
      empty: "No sign-ins yet.",
      columns: [
        { key: "at", label: "When", value: (e) => e.at, default: true },
        { key: "email", label: "User", value: (e) => e.email },
        { key: "method", label: "Method", value: (e) => e.method },
        { key: "result", label: "Result", value: (e) => String(e.success) },
        { key: "ip", label: "IP", value: (e) => e.ip },
        { key: "ua", label: "Browser" },
      ],
      rowHtml: (e) => `<tr>
        <td>${when(e.at)}</td><td>${esc(e.email)}</td><td>${esc(PROVIDER_NAMES[e.method] || e.method)}</td>
        <td>${e.success ? `<span class="pill green">Success</span>` : `<span class="pill red">Failed</span>`}</td>
        <td class="mono">${esc(e.ip)}</td><td class="cell-sub" title="${esc(e.user_agent)}">${esc(e.user_agent.slice(0, 60))}</td></tr>`,
    });
    $("#admin-body").innerHTML = `<div class="panel">${searchBox("logins", "Search sign-ins", rerender)}${table}</div>`;
    wireTable("logins", rerender);
  };
  rerender();
}

async function adminProviders() {
  $("#admin-body").innerHTML = `<div class="loading">Loading…</div>`;
  const settings = await api("/api/v1/admin/sso");
  const help = {
    google: "Google Cloud Console → Google Auth Platform → Clients → Create client → Web application. Copy the secret then, as Google shows it only once. Under Audience, choose Publish app so everyone can sign in.",
    microsoft: "Microsoft Entra admin center → App registrations → New registration (Web platform). Use tenant <code>common</code> for any Microsoft account.",
    github: "GitHub → Settings → Developer settings → OAuth Apps → New OAuth App.",
  };
  $("#admin-body").innerHTML = `
    ${settings.encryption_available ? "" : `<div class="banner">The service has no encryption key (SWARM_SECRET_KEY), so provider secrets can't be saved yet.</div>`}
    <div class="provider-grid">${settings.providers.map((p) => `
      <form class="panel" data-provider="${p.provider}">
        <div class="panel-head">
          <h3><span class="sso-mark" aria-hidden="true">${PROVIDER_MARKS[p.provider]}</span> ${PROVIDER_NAMES[p.provider]}</h3>
          <label class="toggle"><input type="checkbox" name="enabled" ${p.enabled ? "checked" : ""} /> Enabled</label>
        </div>
        <p class="subtle" style="margin-bottom:12px">${help[p.provider]}</p>
        <div class="field"><label>Redirect URL to register</label>
          <div class="copy-row"><code>${esc(p.redirect_uri)}</code><button type="button" class="button small ghost" data-copy="${esc(p.redirect_uri)}">Copy</button></div></div>
        <div class="field"><label for="cid-${p.provider}">Client ID</label>
          <input type="text" id="cid-${p.provider}" name="client_id" value="${esc(p.client_id)}" autocomplete="off" /></div>
        <div class="field"><label for="sec-${p.provider}">Client secret</label>
          <input type="password" id="sec-${p.provider}" name="client_secret" placeholder="${p.secret_set ? "Saved. Leave blank to keep it." : "Paste the secret"}" autocomplete="new-password" /></div>
        ${p.provider === "microsoft" ? `<div class="field"><label for="ten-${p.provider}">Tenant</label>
          <input type="text" id="ten-${p.provider}" name="tenant" value="${esc(p.tenant)}" /></div>` : ""}
        <button class="button small primary" type="submit">Save ${PROVIDER_NAMES[p.provider]}</button>
      </form>`).join("")}
    </div>`;
  for (const form of $$("[data-provider]")) {
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const data = new FormData(form);
      try {
        await api(`/api/v1/admin/sso/${form.dataset.provider}`, { method: "PUT", body: {
          enabled: form.elements.enabled.checked,
          client_id: data.get("client_id") || "",
          client_secret: data.get("client_secret") || null,
          tenant: data.get("tenant") || null,
        } });
        toast(`${PROVIDER_NAMES[form.dataset.provider]} saved.`, "success");
        providers = (await api("/api/v1/auth/providers")).providers;
        adminProviders();
      } catch (err) { toast(err.message, "error"); }
    });
  }
  for (const b of $$("[data-copy]")) {
    b.addEventListener("click", async () => {
      await navigator.clipboard.writeText(b.dataset.copy);
      toast("Copied.");
    });
  }
}

// ---------- user drawer ----------

function closeDrawer() {
  $("#drawer-root").innerHTML = "";
}

async function openUserDrawer(userId) {
  let detail;
  try {
    detail = await api(`/api/v1/admin/users/${encodeURIComponent(userId)}`);
  } catch (err) { toast(err.message, "error"); return; }
  const u = detail.user;
  $("#drawer-root").innerHTML = `
    <div class="drawer-backdrop" data-close></div>
    <aside class="drawer" role="dialog" aria-modal="true" aria-labelledby="drawer-title" data-user="${esc(u.id)}">
      <button type="button" class="button small ghost close" data-close aria-label="Close">✕</button>
      <p class="eyebrow violet">USER</p>
      <h2 id="drawer-title" style="font-size:1.5rem">${esc(u.email)}</h2>
      <div style="margin-top:8px">${userBadges(u)}</div>
      <div class="kv">
        <div><span>Registered</span><b>${esc(new Date(u.created_at).toLocaleString())}</b></div>
        <div><span>Last sign-in</span><b>${u.last_login_at ? esc(new Date(u.last_login_at).toLocaleString()) : "Never"}</b></div>
        <div><span>Sign-ins</span><b>${u.login_count}</b></div>
        <div><span>Last IP</span><b>${esc(u.last_login_ip || "—")}</b></div>
        <div><span>Failed (30 days)</span><b>${u.failed_logins_30d}</b></div>
        <div><span>Sign-in with</span><b>${esc(signInMethods(u) || "—")}</b></div>
      </div>
      <div class="row-actions" style="justify-content:flex-start;margin-top:14px">${userActions(u)}</div>
      <section><h3>Swarms (${detail.swarms.length})</h3><div class="list">${detail.swarms.map((s) => `
        <div class="item"><span class="item-icon">⬡</span><div><div class="item-title">${esc(s.name)} ${s.managed ? `<span class="pill gold">Media server</span>` : ""}</div>
        <div class="item-meta">${plural(s.members.length, "member")} · ${s.online} online · created ${esc(new Date(s.created_at).toLocaleDateString())}</div></div><span></span></div>`).join("") || `<div class="empty">None</div>`}</div></section>
      <section><h3>Devices (${detail.devices.length})</h3><div class="list">${detail.devices.map((d) => `
        <div class="item">${deviceIcon(d.device_type)}<div><div class="item-title">${status(d.online)} ${esc(d.name)} ${deviceTypeCell(d)}</div>
        <div class="item-meta">${esc(platform(d.platform))} · last connected ${esc(ago(d.last_seen_at))}${d.lan_clients.length ? ` · ${plural(d.lan_clients.length, "home device")}` : ""}</div></div>
        <button type="button" class="button small danger" data-device-revoke="${esc(d.id)}" data-name="${esc(d.name)}">Revoke</button></div>`).join("") || `<div class="empty">None</div>`}</div></section>
      <section><h3>Signed-in media server apps (${detail.desktops.length})</h3><div class="list">${detail.desktops.map((s) => `
        <div class="item">${deviceIcon("server")}<div><div class="item-title">${esc(s.device_name)}</div>
        <div class="item-meta">${esc(platform(s.platform))} · v${esc(s.app_version)} · last checked in ${esc(ago(s.last_verified_at))}</div></div><span></span></div>`).join("") || `<div class="empty">None</div>`}</div></section>
      <section><h3>Recent sign-ins</h3><div class="table-wrap"><table><thead><tr><th>When</th><th>Method</th><th>Result</th><th>IP</th></tr></thead><tbody>
        ${detail.logins.map((e) => `<tr><td>${when(e.at)}</td><td>${esc(PROVIDER_NAMES[e.method] || e.method)}</td>
          <td>${e.success ? `<span class="pill green">Success</span>` : `<span class="pill red">Failed</span>`}</td><td class="mono">${esc(e.ip)}</td></tr>`).join("") || `<tr><td colspan="4" class="empty">None yet</td></tr>`}
      </tbody></table></div></section>
    </aside>`;
  const drawer = $(".drawer");
  drawer.addEventListener("click", async (event) => {
    const action = event.target.closest("[data-user-action],[data-device-revoke]");
    if (action) await handleAdminAction(action);
  });
  for (const el of $$("[data-close]")) el.addEventListener("click", closeDrawer);
  $(".close", drawer).focus();
}

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && $(".drawer")) closeDrawer();
});

// ---------- boot ----------

window.addEventListener("hashchange", () => route().catch((err) => toast(err.message, "error")));

(async () => {
  try {
    const [, list] = await Promise.all([refreshSession(), api("/api/v1/auth/providers")]);
    providers = list.providers;
    passkeysOffered = list.passkeys === true;
    await route();
  } catch (err) {
    showView("auth");
    toast(err.message, "error");
  }
})();
