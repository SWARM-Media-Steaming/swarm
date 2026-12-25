#!/usr/bin/env node
'use strict';

const assert = require('node:assert/strict');
const { execFileSync, spawn } = require('node:child_process');
const { createHash, createHmac } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
// jsdom belongs to apps/server/ui/test, which a fresh checkout has not installed
// yet. Suites can start at the same moment, and `npm ci` run twice in one folder
// corrupts it, so install into a private folder and rename the finished set into
// place. The suites with this block must keep it the same.
function loadJsdom() {
  const fs = require('node:fs');
  const path = require('node:path');
  const uiTests = path.resolve(__dirname, '../../apps/server/ui/test');
  const modules = path.join(uiTests, 'node_modules');
  const installed = () => fs.existsSync(path.join(modules, 'jsdom/package.json'));
  if (!installed()) {
    // Ignored by git through the `node_modules/` rule, even if a run is killed.
    const parent = path.join(uiTests, 'node_modules.install/node_modules');
    fs.mkdirSync(parent, { recursive: true });
    const staging = fs.mkdtempSync(parent + path.sep);
    try {
      for (const file of ['package.json', 'package-lock.json']) {
        fs.copyFileSync(path.join(uiTests, file), path.join(staging, file));
      }
      require('node:child_process').execFileSync('npm', ['ci', '--no-audit', '--no-fund'],
        { cwd: staging, stdio: 'inherit' });
      try {
        fs.renameSync(path.join(staging, 'node_modules'), modules);
      } catch (error) {
        // Another suite finished first; its set is the same locked one.
        if (!['EEXIST', 'ENOTEMPTY'].includes(error.code) || !installed()) throw error;
      }
    } finally {
      fs.rmSync(staging, { recursive: true, force: true });
    }
  }
  return require(path.join(modules, 'jsdom'));
}
const { CookieJar, JSDOM } = loadJsdom();

const root = path.resolve(__dirname, '../..');
const staticDir = path.join(root, 'apps/stun-server/static');
const account = '/api/v1';
const platform = '/api/platform/v1';
const fixturePassword = 'fixture operator password';
const fixtureHash = '$argon2id$v=19$m=19456,t=2,p=1$c3dhcm0tdGVzdC1vbmx5IQ$MBJ+EnbO/4LW7zcSnFVe0sPrr//SQe9oN6DzBpY9DSA';
const fixtureKey = Buffer.alloc(32, 11);
const ownerCredentials = { email: 'owner@example.test', password: 'fixture account password' };
const serverCredential = '03'.repeat(32);
const serverName = 'Home fixture';
const hash = value => createHash('sha256').update(value).digest('hex');
const now = () => Math.floor(Date.now() / 1000);

// The hosted service stores its data in Postgres. Each test gets its own
// throwaway local container, removed when the test ends.
const docker = (...args) => execFileSync('docker', args, {
  encoding: 'utf8', timeout: 300000, stdio: ['ignore', 'pipe', 'pipe'],
}).trim();

async function startPostgres(t) {
  const id = docker('run', '-d', '--rm', '-e', 'POSTGRES_PASSWORD=postgres',
    '-p', '127.0.0.1::5432', 'postgres:16-alpine');
  t.after(() => docker('rm', '-f', id));
  const deadline = Date.now() + 60000;
  for (;;) {
    try {
      // Over TCP: the image's temporary bootstrap server only has a socket.
      docker('exec', id, 'pg_isready', '-h', '127.0.0.1', '-U', 'postgres');
      break;
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await delay(100);
    }
  }
  const port = docker('port', id, '5432/tcp').split('\n')[0].split(':').at(-1);
  return {
    url: `postgres://postgres:postgres@127.0.0.1:${port}/postgres`,
    // psql prints the command tag, for example "INSERT 0 1".
    sql: statement => docker('exec', id, 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1',
      '-c', statement),
  };
}

async function waitFor(check, message) {
  const deadline = Date.now() + 8000;
  while (Date.now() < deadline) {
    const value = check();
    if (value) return value;
    await delay(20);
  }
  assert.fail(message);
}

let binary;
async function start(t) {
  if (!binary) {
    const build = execFileSync('cargo', [
      'build', '--locked', '-p', 'stun-server', '--bin', 'swarm-stun-server', '--message-format=json',
    ], { cwd: root, encoding: 'utf8', timeout: 1500000, maxBuffer: 16 * 1024 * 1024 });
    binary = build.trim().split('\n').map(line => JSON.parse(line))
      .find(event => event.reason === 'compiler-artifact' && event.target.name === 'swarm-stun-server')
      ?.executable;
    assert.ok(binary, 'Cargo built the hosted application');
  }
  const database = await startPostgres(t);
  const server = spawn(binary, [], {
    cwd: root,
    env: {
      PATH: process.env.PATH,
      RUST_LOG: 'info,sqlx=warn',
      SWARM_DATABASE_URL: database.url,
      SWARM_HTTP_BIND: '127.0.0.1:0',
      SWARM_REFLECTOR_PORTS: '',
      SWARM_STATIC_DIR: staticDir,
      SWARM_ADMIN_PASSWORD_HASH: fixtureHash,
      SWARM_ADMIN_TOTP_HEX: fixtureKey.toString('hex'),
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let log = '';
  server.stdout.on('data', data => { log += data; });
  server.stderr.on('data', data => { log += data; });
  const stopped = new Promise(resolve => server.once('close', resolve));
  t.after(async () => {
    server.kill();
    await stopped;
  });
  const address = await waitFor(
    () => log.match(/bind=(127\.0\.0\.1:\d+)\b/)?.[1],
    'The hosted application did not open a loopback listener',
  );
  return { base: 'http://' + address, database };
}

function browser(base) {
  const jar = new CookieJar();
  async function request(route, options = {}) {
    const url = new URL(route, base).href;
    const headers = new Headers(options.headers);
    const cookies = jar.getCookieStringSync(url);
    if (cookies) headers.set('cookie', cookies);
    const csrf = jar.getCookiesSync(url).find(cookie => cookie.key === 'swarm_csrf');
    if (csrf && options.method !== 'GET') headers.set('x-swarm-csrf', csrf.value);
    const response = await fetch(url, { ...options, headers, signal: AbortSignal.timeout(8000) });
    for (const cookie of response.headers.getSetCookie()) jar.setCookieSync(cookie, url);
    return response;
  }
  return {
    async json(route, method = 'GET', body, headers = {}) {
      const response = await request(route, {
        method,
        headers: body === undefined ? headers : { ...headers, 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      assert.ok(response.ok, method + ' ' + route + ' returned HTTP ' + response.status);
      return response.status === 204 ? null : response.json();
    },
    async page(t, route, script) {
      const response = await request(route);
      assert.equal(response.status, 200);
      const dom = new JSDOM(await response.text(), {
        url: base + route, cookieJar: jar, runScripts: 'outside-only',
      });
      t.after(() => dom.window.close());
      dom.window.fetch = request;
      dom.window.eval(fs.readFileSync(path.join(staticDir, script), 'utf8'));
      return dom.window;
    },
  };
}

async function enrollableServer(t) {
  const { base, database } = await start(t);
  const owner = browser(base);
  const desktop = browser(base);
  await owner.json(account + '/auth/register', 'POST', ownerCredentials);
  const verification = 'fixture verification link';
  assert.equal(database.sql(
    "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) " +
    `SELECT '${hash(verification)}', id, 'verify', ${now() + 60} FROM users WHERE email = '${ownerCredentials.email}'`,
  ), 'INSERT 0 1');
  await owner.json(account + '/auth/verify', 'POST', { token: verification });
  const swarm = '01'.repeat(32);
  const claim = '02'.repeat(32);
  const provisioned = await desktop.json(account + '/managed-swarms/provision', 'POST', {
    swarm_id: swarm, claim_token: claim, swarm_name: serverName,
    device: {
      name: 'Fixture desktop', device_type: 'server', machine_id: 'fixture-desktop',
      cert_fingerprint: '04'.repeat(32), platform: 'linux', app_version: '1.2.3',
    },
  });
  const link = await desktop.json(platform + '/enrollments', 'POST', {
    swarm_id: swarm, claim_token: claim, credential_hash: hash(serverCredential),
  });
  return { base, owner, desktop, link, provisioned };
}

async function enrolledServer(t) {
  const fixture = await enrollableServer(t);
  await fixture.owner.json(account + '/auth/login', 'POST', ownerCredentials);
  await fixture.owner.json(platform + '/enrollments/claim', 'POST', fixture.link);
  return fixture;
}

async function dashboard(t, base) {
  const operator = browser(base);
  const step = Buffer.alloc(8);
  step.writeBigUInt64BE(BigInt(Math.floor(now() / 30)));
  const digest = createHmac('sha256', fixtureKey).update(step).digest();
  const offset = digest.at(-1) & 0x0f;
  const code = String((digest.readUInt32BE(offset) & 0x7fffffff) % 1000000).padStart(6, '0');
  await operator.json(platform + '/admin/login', 'POST', { password: fixturePassword, code }, {
    'x-swarm-admin-request': '1',
  });
  const window = await operator.page(t, '/admin.html', 'admin.js');
  const panel = window.document.getElementById('dashboard');
  await waitFor(() => !panel.hidden && panel.querySelector('dl dd'), 'Operator dashboard did not render');
  return panel;
}

// "Automatically register the media server following successful authentication."
// Superseded by fa5071b: linking always takes a click, so a link someone else
// sent cannot register a server to this account.
test('initial enrollment completes following successful account authentication', async t => {
  const { owner, link } = await enrollableServer(t);
  const window = await owner.page(t, '/#enroll=' + link.token, 'app.js');
  const document = window.document;
  const element = id => document.getElementById(id);
  await waitFor(() => !element('view-auth').hidden, 'The enrollment link did not show account sign-in');
  element('auth-email').value = ownerCredentials.email;
  element('auth-password').value = ownerCredentials.password;
  element('auth-form').dispatchEvent(new window.Event('submit', { cancelable: true }));
  await waitFor(() => element('nav-email').textContent === ownerCredentials.email,
    'Account authentication did not finish');
  await waitFor(() => !element('enroll-banner').hidden && !element('enroll-confirm').hidden,
    'Signing in through the server link did not offer to link the server');
  assert.deepEqual(await owner.json(platform + '/servers'), [],
    'Signing in alone must not register the server');
  element('enroll-confirm').click();
  await waitFor(() => element('enroll-banner').hidden, 'Confirming did not finish linking');
  window.location.hash = '#/account';
  await waitFor(() => element('platformServers').textContent.includes(serverName),
    'The verified account signed in through the server link, but the server did not register');
});

// "Current and peak concurrent connections."
test('peak concurrency includes the current active connections', async t => {
  const { base, owner, desktop } = await enrolledServer(t);
  await owner.json(platform + '/preferences', 'PUT', { analytics: true });
  await desktop.json(platform + '/heartbeat', 'POST', { app_version: '1.2.3' }, {
    authorization: 'Bearer ' + serverCredential,
    'x-swarm-quic-connections': '3',
  });
  const panel = await dashboard(t, base);
  const count = label => Array.from(panel.querySelectorAll('dt'))
    .find(term => label.test(term.textContent))?.nextElementSibling?.textContent.trim();
  assert.equal(count(/^current(?:\s+quic)?\s+connections$/i), '3');
  assert.equal(count(/^peak(?:\s+concurrent)?\s+connections$/i), '3',
    'The selected range includes three simultaneous live connections, so its peak is three');
});

// "Application version distribution."
test('the version distribution includes a registered TV application version', async t => {
  const { base, desktop, provisioned } = await enrolledServer(t);
  const activation = await desktop.json(account + '/activations', 'POST', { device: {
    name: 'Fixture TV', device_type: 'client', machine_id: 'fixture-tv',
    cert_fingerprint: '05'.repeat(32), platform: 'android-tv', app_version: '4.5.6',
  } });
  const approval = await desktop.json(account + '/activations/' + activation.activation_id + '/approve',
    'POST', {}, { authorization: 'Bearer ' + provisioned.access_token });
  assert.equal(approval.status, 'approved');
  const panel = await dashboard(t, base);
  const versions = Array.from(panel.querySelectorAll('td'), cell => cell.textContent.trim());
  assert.ok(versions.includes('4.5.6'),
    'The dashboard must include the paired TV application version in its version distribution');
});

const missingDashboardMetrics = [
  ['connection outcome rates', 'Connection success and failure rates.', [/connection success|success rate/i, /connection failure|failure rate/i]],
  ['direct and relayed percentages', 'Direct versus relayed connection percentages.', [/\bdirect\b/i, /\brelay(?:ed)?\b/i]],
  ['aggregate bandwidth utilization', 'Aggregate bandwidth utilization.', [/bandwidth/i]],
  ['application error trends', 'Application error trends.', [/error (?:trends?|rates?|counts?)|application errors/i]],
  ['registration growth trends', 'Account, server and device growth trends.', [/growth|registration trends?/i]],
];

for (const [description, criterion, labels] of missingDashboardMetrics) {
  test('operator dashboard exposes ' + description, async t => {
    const { base } = await enrolledServer(t);
    const panel = await dashboard(t, base);
    for (const label of labels) {
      assert.match(panel.textContent, label, `Operator dashboard is missing the metric required by "${criterion}"`);
    }
  });
}
