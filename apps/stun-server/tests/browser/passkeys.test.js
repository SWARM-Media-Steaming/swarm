// Signing in to the account site in a real browser: passkeys, with a virtual
// authenticator, and Google, with a fake one on another site. Also adding a
// device from the account page. Chromium runs against the real service and pages.
// SWARM_TEST_DATABASE_URL names the Postgres server to use, as for the Rust
// tests. Run with `npm ci && npx playwright install chromium && npm test`.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { after, afterEach, before, beforeEach, test } from "node:test";
import { chromium } from "playwright";

const WAIT = 15_000;
const EMPTY = "No passkeys yet. Create one to sign in with your face, fingerprint, or screen lock.";

let site;
let server;
let browser;
let context;

before(async () => {
  server = spawn("cargo", ["run", "--quiet", "--locked", "-p", "stun-server", "--example", "passkey_site"], {
    stdio: ["pipe", "pipe", "inherit"],
  });
  site = await new Promise((resolve, reject) => {
    createInterface({ input: server.stdout }).once("line", (line) => resolve(JSON.parse(line)));
    server.once("error", reject);
    server.once("exit", (code) => reject(new Error(`the account site stopped early (${code})`)));
  });
  browser = await chromium.launch();
});

after(async () => {
  await browser?.close();
  if (server && server.exitCode === null) {
    // Closing its input tells the site to drop its database and stop.
    const stopped = new Promise((resolve) => server.once("exit", resolve));
    server.stdin.end();
    await stopped;
  }
});

beforeEach(async () => { context = await browser.newContext(); });
afterEach(() => context.close());

// A page with a device that can hold passkeys. `autofill` leaves the email
// field's passkey suggestions on; a virtual device answers those by itself,
// so the other tests turn them off to prove the button does the work.
async function openPage({ autofill = false } = {}) {
  const page = await context.newPage();
  page.setDefaultTimeout(WAIT);
  if (!autofill) {
    await page.addInitScript(() => {
      window.PublicKeyCredential.isConditionalMediationAvailable = async () => false;
    });
  }
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable", { enableUI: false });
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2",
    transport: "internal",
    hasResidentKey: true,
    hasUserVerification: true,
    isUserVerified: true,
    automaticPresenceSimulation: true,
  } });
  const device = {
    // Whether the person passes the face, fingerprint or PIN check. Failing
    // it ends the prompt the way dismissing it does.
    accept: (isUserVerified) => cdp.send("WebAuthn.setUserVerified", { authenticatorId, isUserVerified }),
    passkeys: async () => (await cdp.send("WebAuthn.getCredentials", { authenticatorId })).credentials,
  };
  return { page, device };
}

async function signInWithPassword(page, email = site.email) {
  await page.goto(site.base);
  await page.fill("#auth-email", email);
  await page.fill("#auth-password", site.password);
  await page.click("#auth-submit");
  await page.waitForSelector("#view-dashboard:not([hidden])");
}

async function openAccount(page) {
  await page.goto(`${site.base}/#/account`);
  await page.waitForSelector("#account-passkeys > *");
}

async function createPasskey(page) {
  await page.click("text=Create a passkey");
  await page.waitForSelector("#account-passkeys .item");
}

async function signOut(page) {
  await page.click("#logout");
  await page.waitForSelector("#passkey-signin");
}

async function removePasskeys(page) {
  await openAccount(page);
  while (await page.locator("[data-passkey-remove]").count()) {
    const left = await page.locator("[data-passkey-remove]").count() - 1;
    await page.locator("[data-passkey-remove]").first().click();
    await page.click("#confirm-ok");
    await page.waitForFunction((n) => document.querySelectorAll("[data-passkey-remove]").length === n, left);
  }
}

const toast = (page, text) => page.locator(".toast").getByText(text).first().waitFor();

test("a passkey is created with one button, signs in without an email, and is removed", async () => {
  const { page, device } = await openPage();
  await signInWithPassword(page);
  await openAccount(page);
  assert.equal(await page.innerText("#account-passkeys"), EMPTY);

  await createPasskey(page);
  assert.match(await page.innerText("#account-passkeys .item-title"), /^\S.*$/);
  assert.match(await page.innerText("#account-passkeys .item-meta"), /last used never/i);
  assert.equal((await device.passkeys()).length, 1);

  // The same device is told it already has one instead of adding another.
  await page.click("text=Create a passkey");
  await toast(page, "This device's passkey is already on your account.");
  assert.equal(await page.locator("#account-passkeys .item").count(), 1);

  // The desktop app's approval link survives a passkey sign-in.
  await signOut(page);
  const flow = await (await context.request.post(`${site.base}/api/v1/desktop-auth/start`, { data: {
    device_name: "Living room Mac", machine_id: "mac", platform: "macos", app_version: "1.0.0",
    code_challenge: "c".repeat(43),
  } })).json();
  await page.goto(flow.verification_url);
  await page.reload();
  await page.click("#passkey-signin");
  await page.click("#desktop-approve");
  await page.getByText("Living room Mac is signed in.").waitFor();

  await removePasskeys(page);
  assert.equal(await page.innerText("#account-passkeys"), EMPTY);
  await signOut(page);
  await page.click("#passkey-signin");
  await toast(page, "That passkey isn't linked to a SWARM account.");
  assert.equal(await page.locator("#view-auth").isVisible(), true);
});

test("the email field offers saved passkeys", async () => {
  const { page } = await openPage({ autofill: true });
  await signInWithPassword(page);
  await openAccount(page);
  await createPasskey(page);
  // The virtual device picks the suggestion as soon as it is offered.
  await page.click("#logout");
  await page.waitForSelector("#view-dashboard:not([hidden])");
  await removePasskeys(page);
});

test("cancelling the prompt shows no error and leaves the page working", async () => {
  const { page, device } = await openPage();
  await signInWithPassword(page);
  await openAccount(page);
  const quiet = async () => {
    await page.waitForFunction(() => ![...document.querySelectorAll("#passkey-create, #passkey-signin")].some((b) => b.disabled));
    assert.equal(await page.locator(".toast").count(), 0);
  };

  await device.accept(false);
  await page.click("#passkey-create");
  await quiet();
  assert.equal(await page.innerText("#account-passkeys"), EMPTY);
  await device.accept(true);
  await createPasskey(page);

  await signOut(page);
  await page.reload();
  await device.accept(false);
  await page.click("#passkey-signin");
  await quiet();
  await device.accept(true);
  await page.click("#passkey-signin");
  await page.waitForSelector("#view-dashboard:not([hidden])");
  await removePasskeys(page);
});

test("confirming the email lets the account page create a passkey", async () => {
  const { page } = await openPage();
  await signInWithPassword(page, site.unconfirmed_email);
  await openAccount(page);
  assert.equal(await page.locator("#passkey-create").isVisible(), false);
  assert.equal(await page.locator("#passkey-resend-verify").isVisible(), true);

  // The emailed link opens in its own tab and leads on to the account page.
  const linkTab = (await openPage()).page;
  await linkTab.goto(`${site.base}/#verify=${site.verify_token}`);
  await linkTab.waitForSelector("#view-dashboard:not([hidden])");
  await linkTab.evaluate(() => { location.hash = "#/account"; });
  await createPasskey(linkTab);
  assert.equal(await linkTab.locator("#passkey-verify").isVisible(), false);

  // The tab that was left waiting catches up when the person returns to it.
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page.waitForSelector("#passkey-create");
  assert.equal(await page.locator("#passkey-verify").isVisible(), false);
});

test("the passkey button shows only on Sign in, in browsers that support passkeys", async () => {
  const supported = (await openPage()).page;
  await supported.goto(site.base);
  await supported.waitForSelector("#passkey-signin");
  // No provider is set up here, so the divider is there for the passkey button.
  assert.equal(await supported.locator("#sso-divider").isVisible(), true);
  await supported.click("[data-auth-mode=register]");
  assert.equal(await supported.locator("#passkey-signin").isVisible(), false);
  assert.equal(await supported.locator("#sso-divider").isVisible(), false);

  const unsupported = await context.newPage();
  await unsupported.addInitScript(() => { delete window.PublicKeyCredential; });
  await unsupported.goto(site.base);
  await unsupported.waitForSelector("#auth-form");
  await unsupported.waitForLoadState("networkidle");
  assert.equal(await unsupported.locator("#passkey-signin").isVisible(), false);
  assert.equal(await unsupported.locator("#sso-divider").isVisible(), false);
  await signInWithPassword(unsupported);
  await openAccount(unsupported);
  assert.equal(await unsupported.locator("#passkey-create").isVisible(), false);
});

test("a code typed on the account page adds the device once it is approved", async () => {
  const anyone = async (path, data) => {
    const response = await context.request.post(`${site.base}${path}`, { data });
    assert.equal(response.ok(), true, `${path}: ${response.status()}`);
    return response.json();
  };
  const device = (name, device_type, byte, platform) => ({
    name, device_type, machine_id: name, cert_fingerprint: byte.repeat(32), platform, app_version: "1.0.0",
  });
  const swarm_id = "a1".repeat(32);
  const claim_token = "b2".repeat(32);
  await anyone("/api/v1/managed-swarms/provision", {
    swarm_id, claim_token, swarm_name: "Den library", device: device("Den library", "server", "c3", "macos"),
  });
  const { token } = await anyone("/api/platform/v1/enrollments", {
    swarm_id, claim_token, credential_hash: "d4".repeat(32),
  });
  const shown = await anyone("/api/v1/activations", { device: device("Cabin <b>TV</b>", "client", "e5", "android-tv") });

  const { page } = await openPage();
  await signInWithPassword(page);
  await openAccount(page);
  await page.waitForSelector("#add-device-no-server:not([hidden])");
  await page.goto(`${site.base}/#enroll=${token}`);
  await page.reload();
  await page.click("#enroll-confirm");
  await page.waitForFunction(() => !sessionStorage.getItem("swarm-enroll"));
  await openAccount(page);

  // The sign-in counts as too old once, so the page asks who is there first.
  await page.route("**/activations/lookup", (route) => route.fulfill({
    status: 403, json: { code: "reauthenticate", message: "Sign in again." },
  }), { times: 1 });
  await page.fill("#add-device-code", shown.code);
  await page.click("#add-device-form [type=submit]");
  await page.fill("#reauth-password", site.password);
  await page.click("#reauth-form [type=submit]");

  const result = page.locator("#add-device-result");
  await result.getByText("Cabin <b>TV</b>").waitFor();
  assert.match(await result.innerText(), /Fire TV · for Den library[^]*Approve only a device you have in front of you/);
  await page.click("#add-device-cancel");
  await result.getByText("was not added").waitFor();
  assert.equal(await page.locator("[data-server-devices] .item").count(), 0);

  await page.fill("#add-device-code", shown.code);
  await page.click("#add-device-form [type=submit]");
  await page.click("#add-device-approve");
  await result.getByText("will connect shortly").waitFor();
  await page.locator("[data-server-devices] .item").getByText("Cabin <b>TV</b>").waitFor();
  await page.locator("[data-server-devices] .item button").click();
  await page.click("#confirm-ok");
  await page.locator("[data-server-devices] .item").waitFor({ state: "detached" });
});

// Last, because it leaves Google on and the test above needs every provider off.
test("Google is set up on the admin page, linked, and then signs in from both tabs", async () => {
  const { page } = await openPage();
  await signInWithPassword(page);
  await page.goto(`${site.base}/#/admin`);
  // The page draws the open tab again once its totals have loaded.
  await page.locator("#count-users").filter({ hasText: /\d/ }).waitFor();
  await page.click("[data-admin-tab=providers]");
  const google = page.locator("[data-provider=google]");
  await google.locator("[name=client_id]").fill(site.client_id);
  await google.locator("[name=client_secret]").fill(site.client_secret);
  await google.locator("[name=enabled]").check();
  await google.locator("[type=submit]").click();
  await toast(page, "Google saved.");

  // The way back from Google is a redirect from another site, which must
  // still end up signed in.
  await openAccount(page);
  await page.click("#account-providers a[href*='/google/start']");
  await toast(page, "Google is now linked.");
  assert.equal(await page.locator("[data-unlink=google]").isVisible(), true);

  for (const tab of ["login", "register"]) {
    await signOut(page);
    await page.click(`[data-auth-mode=${tab}]`);
    const button = page.getByRole("link", { name: "Continue with Google" });
    const logo = await button.locator("img").evaluate((img) => img.decode().then(() => new URL(img.src).origin));
    assert.equal(logo, site.base, `${tab}: Google's logo loads from the site itself`);
    await button.click();
    await page.waitForSelector("#view-dashboard:not([hidden])");
    assert.equal(await page.innerText("#nav-email"), site.email, tab);
  }
});
