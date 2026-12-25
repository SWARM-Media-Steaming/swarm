#!/usr/bin/env node
'use strict';

// Issue #712: the real account site and operator dashboard, served by the real
// service (throwaway local Postgres), with a phone, an iPhone and a Fire TV.

const assert = require('node:assert/strict');
const { execFileSync, spawn } = require('node:child_process');
const { createHash, createHmac } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');

const root = path.resolve(__dirname, '../..');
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

const staticDir = path.join(root, 'apps/stun-server/static');
const account = '/api/v1';
const platform = '/api/platform/v1';
const operatorPassword = 'fixture operator password';
// Public test-only hash and TOTP key. They are never used outside this process.
const operatorHash = '$argon2id$v=19$m=19456,t=2,p=1$c3dhcm0tdGVzdC1vbmx5IQ$MBJ+EnbO/4LW7zcSnFVe0sPrr//SQe9oN6DzBpY9DSA';
const operatorKey = Buffer.alloc(32, 11);
const hash = value => createHash('sha256').update(value).digest('hex');
const unixNow = () => Math.floor(Date.now() / 1000);
const docker = (...args) => execFileSync('docker', args, {
  encoding: 'utf8', timeout: 300000, stdio: ['ignore', 'pipe', 'pipe'],
}).trim();

async function waitFor(check, message) {
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const result = check();
    if (result) return result;
    await delay(20);
  }
  assert.fail(message);
}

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
    sql: statement => docker('exec', id, 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1', '-c', statement),
  };
}

async function startService(t) {
  const output = execFileSync('cargo', [
    'build', '--locked', '-p', 'stun-server', '--bin', 'swarm-stun-server', '--message-format=json',
  ], { cwd: root, encoding: 'utf8', timeout: 1500000, maxBuffer: 16 * 1024 * 1024 });
  const binary = output.trim().split('\n').map(line => JSON.parse(line))
    .find(event => event.reason === 'compiler-artifact' && event.target.name === 'swarm-stun-server')
    ?.executable;
  assert.ok(binary, 'Cargo built the hosted application executable');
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
      SWARM_ADMIN_PASSWORD_HASH: operatorHash,
      SWARM_ADMIN_TOTP_HEX: operatorKey.toString('hex'),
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
    'Hosted application did not bind a loopback port',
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
    const response = await fetch(url, { ...options, headers, signal: AbortSignal.timeout(15000) });
    for (const cookie of response.headers.getSetCookie()) jar.setCookieSync(cookie, url);
    return response;
  }
  return {
    async json(route, { method = 'GET', body, token, headers } = {}) {
      const requestHeaders = new Headers(headers);
      if (body !== undefined) requestHeaders.set('content-type', 'application/json');
      if (token) requestHeaders.set('authorization', 'Bearer ' + token);
      const response = await request(route, {
        method, headers: requestHeaders, body: body === undefined ? undefined : JSON.stringify(body),
      });
      assert.ok(response.ok, method + ' ' + route + ' returned ' + response.status);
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

const DEVICES = [
  { name: 'Fixture phone', sent: 'android', shown: 'Android phone or tablet' },
  { name: 'Fixture iPhone', sent: 'ios', shown: 'iPhone or iPad' },
  { name: 'Fixture stick', sent: 'android-tv', shown: 'Fire TV' },
];

// A signed-in owner with an enrolled media server and one device of each kind,
// each activated and approved the way a real one is.
async function household(t) {
  const { base, database } = await startService(t);
  const owner = browser(base);
  const anonymous = browser(base);
  const credentials = { email: 'owner@example.test', password: 'fixture customer password' };
  await owner.json(account + '/auth/register', { method: 'POST', body: credentials });
  const verification = 'fixture verification link';
  database.sql(
    'INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) ' +
    `SELECT '${hash(verification)}', id, 'verify', ${unixNow() + 60} FROM users WHERE email = '${credentials.email}'`,
  );
  await owner.json(account + '/auth/verify', { method: 'POST', body: { token: verification } });
  await owner.json(account + '/auth/login', { method: 'POST', body: credentials });

  const swarm = '01'.repeat(32);
  const claim = '02'.repeat(32);
  const desktop = await anonymous.json(account + '/managed-swarms/provision', {
    method: 'POST',
    body: {
      swarm_id: swarm, claim_token: claim, swarm_name: 'Fixture media server',
      device: {
        name: 'Fixture desktop', device_type: 'server', machine_id: 'fixture-desktop',
        cert_fingerprint: '03'.repeat(32), platform: 'linux', app_version: '1.2.3',
      },
    },
  });
  const link = await anonymous.json(platform + '/enrollments', {
    method: 'POST', body: { swarm_id: swarm, claim_token: claim, credential_hash: hash('ab'.repeat(32)) },
  });
  await owner.json(platform + '/enrollments/claim', { method: 'POST', body: link });
  // What the desktop app's account sign-in records: the swarm is this owner's,
  // so its devices show on their account dashboard.
  database.sql(
    `UPDATE swarms SET account_user_id = (SELECT id FROM users WHERE email = '${credentials.email}') WHERE id = '${desktop.swarm.id}'`,
  );

  for (const [index, device] of DEVICES.entries()) {
    const activation = await anonymous.json(account + '/activations', {
      method: 'POST',
      body: { device: {
        name: device.name, device_type: 'client', machine_id: device.name,
        cert_fingerprint: String(index + 4).padStart(2, '0').repeat(32),
        platform: device.sent, app_version: '4.5.6',
      } },
    });
    const approved = await anonymous.json(
      account + '/activations/' + activation.activation_id + '/approve',
      { method: 'POST', token: desktop.access_token, body: {} },
    );
    assert.equal(approved.status, 'approved');
  }
  return { base, owner };
}

test('phones, tablets and Fire TV are counted and named as themselves', async t => {
  const { base, owner } = await household(t);

  await t.test('account dashboard names each device', async () => {
    const window = await owner.page(t, '/#/dashboard', 'app.js');
    const rows = await waitFor(() => {
      const items = [...window.document.querySelectorAll('#dash-devices .item')];
      return items.length > DEVICES.length && items;
    }, 'Account dashboard did not list the devices');
    for (const device of DEVICES) {
      const row = rows.find(item => item.querySelector('.item-title').textContent.includes(device.name));
      assert.ok(row, device.name + ' is missing from the account dashboard');
      const meta = row.querySelector('.item-meta').textContent.trim();
      assert.ok(meta.startsWith(device.shown + ' · '), `${device.sent}: expected "${device.shown}", got "${meta}"`);
    }
  });

  const operator = browser(base);
  const step = Buffer.alloc(8);
  step.writeBigUInt64BE(BigInt(Math.floor(unixNow() / 30)));
  const digest = createHmac('sha256', operatorKey).update(step).digest();
  const offset = digest.at(-1) & 0x0f;
  const code = String((digest.readUInt32BE(offset) & 0x7fffffff) % 1000000).padStart(6, '0');
  await operator.json(platform + '/admin/login', {
    method: 'POST', headers: { 'x-swarm-admin-request': '1' },
    body: { password: operatorPassword, code },
  });

  await t.test('operator statistics count each platform under its own name', async () => {
    const metrics = await operator.json(platform + '/admin/metrics', {
      headers: { 'x-swarm-admin-request': '1' },
    });
    assert.deepEqual(
      Object.fromEntries(metrics.device_platforms.map(row => [row.platform, row.total])),
      { android: 1, ios: 1, 'android-tv': 1 },
    );
  });

  await t.test('operator dashboard names each platform', async () => {
    const window = await operator.page(t, '/admin.html', 'admin.js');
    const cells = id => [...window.document.querySelectorAll(`#${id} tr`)]
      .map(row => row.cells[0].textContent).sort();
    await waitFor(() => window.document.querySelector('#devicePlatforms tr'),
      'Operator dashboard did not render the platforms');
    const names = DEVICES.map(device => device.shown).sort();
    assert.deepEqual(cells('devicePlatforms'), names);
    assert.deepEqual(cells('deviceVersions'), names);
  });
});
