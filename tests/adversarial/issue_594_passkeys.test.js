#!/usr/bin/env node
'use strict';

// Issue #594 passkeys, against the real service binary, its real pages and a
// throwaway Postgres, in Chromium with a virtual authenticator.
// Each test starts its own service and database.

const assert = require('node:assert/strict');
const { execFileSync, spawn } = require('node:child_process');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const test = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');

const root = path.resolve(__dirname, '../..');
const browserTests = path.join(root, 'apps/stun-server/tests/browser');
const EMAIL = 'owner@example.com';
const PASSWORD = 'correct horse battery';
const HOME = '198.51.100.7:4000';
const ELSEWHERE = '203.0.113.9:4000';

// Reuse the account site's locked Playwright. Its own Chromium goes inside
// node_modules. The lock covers two suites installing at the same time.
process.env.PLAYWRIGHT_BROWSERS_PATH ??= '0';
async function loadChromium() {
  const lock = path.join(browserTests, 'node_modules.lock');
  const deadline = Date.now() + 600000;
  for (;;) {
    try { fs.mkdirSync(lock); break; } catch (error) {
      if (error.code !== 'EEXIST' || Date.now() > deadline) throw error;
      await delay(500);
    }
  }
  try {
    const run = (command, ...args) => execFileSync(command, args, { cwd: browserTests, stdio: 'inherit' });
    if (!fs.existsSync(path.join(browserTests, 'node_modules/playwright/package.json'))) {
      run('npm', 'ci', '--no-audit', '--no-fund');
    }
    run('node', 'node_modules/playwright/cli.js', 'install', 'chromium-headless-shell');
  } finally { fs.rmdirSync(lock); }
  return require(path.join(browserTests, 'node_modules/playwright')).chromium;
}

const docker = (...args) => execFileSync('docker', args, {
  encoding: 'utf8', timeout: 300000, stdio: ['ignore', 'pipe', 'pipe'],
}).trim();

async function until(what, check, ms) {
  const deadline = Date.now() + ms;
  for (;;) {
    try { if (await check()) return; } catch { /* not yet */ }
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await delay(150);
  }
}

// Built before a port is chosen: a build can take minutes, and another process
// can take the port meanwhile.
function buildService() {
  const built = execFileSync('cargo', ['build', '--quiet', '--locked', '-p', 'stun-server', '--bin', 'swarm-stun-server',
    '--message-format=json-render-diagnostics'],
  { cwd: root, encoding: 'utf8', maxBuffer: 1 << 26, stdio: ['ignore', 'pipe', 'inherit'] });
  return built.split('\n').filter(Boolean).map((line) => JSON.parse(line))
    .find((message) => message.executable && message.target.name === 'swarm-stun-server').executable;
}

async function startService(t, env = {}) {
  const binary = buildService();
  const id = docker('run', '-d', '--rm', '-e', 'POSTGRES_PASSWORD=postgres',
    '-p', '127.0.0.1::5432', 'postgres:16-alpine');
  t.after(() => docker('rm', '-f', id));
  await until('Postgres', () => docker('exec', id, 'pg_isready', '-h', '127.0.0.1', '-U', 'postgres'), 60000);
  const pgPort = docker('port', id, '5432/tcp').split('\n')[0].split(':').at(-1);
  // Passkeys are bound to the exact public URL, so the port is chosen first.
  const port = await new Promise((resolve) => {
    const probe = net.createServer().listen(0, '127.0.0.1', () => {
      const { port: free } = probe.address();
      probe.close(() => resolve(free));
    });
  });
  const base = `http://localhost:${port}`;
  const service = spawn(binary, [], {
    cwd: root,
    stdio: ['ignore', 'pipe', 'inherit'],
    env: {
      ...process.env,
      SWARM_DATABASE_URL: `postgres://postgres:postgres@127.0.0.1:${pgPort}/postgres`,
      SWARM_HTTP_BIND: `127.0.0.1:${port}`,
      SWARM_PUBLIC_URL: base,
      SWARM_REFLECTOR_PORTS: '',
      SWARM_STATIC_DIR: path.join(root, 'apps/stun-server/static'),
      // As in production: the proxy in front names the caller's address.
      SWARM_TRUST_LOOPBACK_PROXY: 'true',
      ...env,
    },
  });
  let log = '';
  service.stdout.on('data', (chunk) => { log += chunk; });
  t.after(() => service.kill('SIGKILL'));
  await until('the service', async () => service.exitCode !== null || (await fetch(`${base}/health`)).ok, 60000);
  assert.equal(service.exitCode, null, `the service stopped while starting:\n${log}`);
  return {
    base,
    log: () => log,
    sql: (statement) => docker('exec', id, 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1', '-Atc', statement),
  };
}

async function openPage(t, address = HOME) {
  const chromium = await loadChromium();
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const context = await browser.newContext({ extraHTTPHeaders: { 'x-swarm-client-address': address } });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  // The virtual device answers autofill by itself; leave the button to do it.
  await context.addInitScript(() => {
    window.PublicKeyCredential.isConditionalMediationAvailable = async () => false;
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send('WebAuthn.enable', { enableUI: false });
  await cdp.send('WebAuthn.addVirtualAuthenticator', { options: {
    protocol: 'ctap2', transport: 'internal', hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  return { context, page };
}

async function register(service, page) {
  await page.goto(service.base);
  await page.click('[data-auth-mode=register]');
  await page.fill('#auth-email', EMAIL);
  await page.fill('#auth-password', PASSWORD);
  await page.click('#auth-submit');
  await page.waitForSelector('#view-dashboard:not([hidden])');
}

async function createPasskey(service, page) {
  await page.goto(`${service.base}/#/account`);
  await page.click('#passkey-create');
  await page.waitForSelector('#account-passkeys .item');
}

test('confirming the email makes the passkey panel offer creation', async (t) => {
  const service = await startService(t);
  const { page } = await openPage(t);
  await register(service, page);
  await page.goto(`${service.base}/#/account`);
  await page.waitForSelector('#passkey-verify:not([hidden])');
  assert.equal(await page.locator('#passkey-create').isVisible(), false);

  const token = 'ab'.repeat(32);
  service.sql(`INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at)
    SELECT '${createHash('sha256').update(token).digest('hex')}', id, 'verify', ${Math.floor(Date.now() / 1000) + 600}
    FROM users WHERE email = '${EMAIL}'`);
  // The emailed link, then the Account page the way a person gets there.
  await page.goto('about:blank');
  await page.goto(`${service.base}/#verify=${token}`);
  await page.locator('.toast').getByText('Email confirmed').waitFor();
  assert.notEqual(service.sql('SELECT email_verified_at FROM users'), '');
  await page.waitForSelector('#view-dashboard:not([hidden])');
  await page.evaluate(() => { location.hash = '#/account'; });
  await page.waitForSelector('#account-passkeys > *');

  assert.deepEqual({
    createOffered: await page.locator('#passkey-create').isVisible(),
    askedToConfirm: await page.locator('#passkey-verify').isVisible(),
  }, { createOffered: true, askedToConfirm: false },
  'the email is confirmed, so the panel must offer "Create a passkey"');
});

test('passkey sign-in honours the address block and refuses managed accounts', async (t) => {
  const service = await startService(t);
  const { context, page } = await openPage(t);
  await register(service, page);
  service.sql('UPDATE users SET email_verified_at = 1');
  await page.goto('about:blank');
  await createPasskey(service, page);
  const signOut = async () => {
    await page.click('#logout');
    await page.waitForSelector('#passkey-signin');
  };
  const refusedWith = async (text) => {
    await page.click('#passkey-signin');
    await page.locator('.toast').getByText(text).first().waitFor();
    assert.equal((await context.cookies()).some((c) => c.name === 'swarm_session'), false);
  };
  await signOut();

  // Five bad passkey answers from one address block that address only.
  const finish = () => fetch(`${service.base}/api/v1/auth/passkey/finish`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-swarm-client-address': ELSEWHERE },
    body: JSON.stringify({ ceremony: 'cd'.repeat(32), credential: {
      id: 'AAAA', rawId: 'AAAA', type: 'public-key',
      response: { authenticatorData: 'AAAA', clientDataJSON: 'AAAA', signature: 'AAAA', userHandle: null },
    } }),
  }).then((response) => response.status);
  const statuses = [];
  for (let i = 0; i < 6; i += 1) statuses.push(await finish());
  assert.deepEqual(statuses, [401, 401, 401, 401, 401, 429]);
  const password = await fetch(`${service.base}/api/v1/auth/login`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-swarm-client-address': ELSEWHERE },
    body: JSON.stringify({ email: EMAIL, password: PASSWORD }),
  });
  assert.equal(password.status, 429, 'the block is the one password sign-in uses');
  await context.setExtraHTTPHeaders({ 'x-swarm-client-address': ELSEWHERE });
  await page.click('#passkey-signin');
  await page.locator('.toast.error').first().waitFor();
  assert.equal(await page.locator('#view-auth').isVisible(), true);

  // The same passkey still works from an address that is not blocked.
  await context.setExtraHTTPHeaders({ 'x-swarm-client-address': HOME });
  await page.click('#passkey-signin');
  await page.waitForSelector('#view-dashboard:not([hidden])');
  await signOut();

  service.sql('UPDATE users SET is_managed = TRUE');
  await refusedWith("That passkey isn't linked to a SWARM account.");
});

test('challenges and credential data stay out of the log at any log level', async (t) => {
  // An operator turning up the passkey library to diagnose a refusal.
  const service = await startService(t, { RUST_LOG: 'info,webauthn_rs=debug,webauthn_rs_core=debug' });
  const { page } = await openPage(t);
  const secrets = [];
  page.on('request', (request) => {
    if (!/passkeys?\/finish$/.test(request.url())) return;
    const { credential } = request.postDataJSON();
    const { challenge } = JSON.parse(Buffer.from(credential.response.clientDataJSON, 'base64url'));
    secrets.push(['credential id', credential.id], ['client data', credential.response.clientDataJSON], ['challenge', challenge]);
  });
  await register(service, page);
  service.sql('UPDATE users SET email_verified_at = 1');
  await page.goto('about:blank');
  await createPasskey(service, page);
  await page.click('#logout');
  await page.click('#passkey-signin');
  await page.waitForSelector('#view-dashboard:not([hidden])');
  await delay(500);
  assert.equal(secrets.length, 6, 'one creation and one sign-in were seen');
  assert.match(service.log(), /swarm-stun-server listening/);
  // The library prints binary values as text or as a list of byte values.
  const logged = secrets.filter(([, value]) => service.log().includes(value)
    || service.log().includes([...Buffer.from(value, 'base64url').subarray(0, 8)].join(', ')));
  assert.deepEqual([...new Set(logged.map(([kind]) => kind))], []);
});
