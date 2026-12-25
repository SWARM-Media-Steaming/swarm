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
const operatorPassword = 'fixture operator password';
// Public test-only hash and TOTP key. They are never used outside this process.
const operatorHash = '$argon2id$v=19$m=19456,t=2,p=1$c3dhcm0tdGVzdC1vbmx5IQ$MBJ+EnbO/4LW7zcSnFVe0sPrr//SQe9oN6DzBpY9DSA';
const operatorKey = Buffer.alloc(32, 11);
const credential = 'ab'.repeat(32);
const hash = value => createHash('sha256').update(value).digest('hex');
const unixNow = () => Math.floor(Date.now() / 1000);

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
    const result = check();
    if (result) return result;
    await delay(20);
  }
  assert.fail(message);
}

let binary;
async function start(t) {
  if (!binary) {
    const output = execFileSync('cargo', [
      'build', '--locked', '-p', 'stun-server', '--bin', 'swarm-stun-server', '--message-format=json',
    ], { cwd: root, encoding: 'utf8', timeout: 1500000, maxBuffer: 16 * 1024 * 1024 });
    binary = output.trim().split('\n').map(line => JSON.parse(line))
      .find(event => event.reason === 'compiler-artifact' && event.target.name === 'swarm-stun-server')
      ?.executable;
    assert.ok(binary, 'Cargo built the hosted application executable');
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
    const response = await fetch(url, { ...options, headers, signal: AbortSignal.timeout(8000) });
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

async function enrolledServer(t) {
  const { base, database } = await start(t);
  const owner = browser(base);
  const anonymous = browser(base);
  const credentials = { email: 'owner@example.test', password: 'fixture customer password' };
  await owner.json(account + '/auth/register', { method: 'POST', body: credentials });
  const verification = 'fixture verification link';
  assert.equal(database.sql(
    "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) " +
    `SELECT '${hash(verification)}', id, 'verify', ${unixNow() + 60} FROM users WHERE email = '${credentials.email}'`,
  ), 'INSERT 0 1');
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
    method: 'POST', body: { swarm_id: swarm, claim_token: claim, credential_hash: hash(credential) },
  });
  const server = await owner.json(platform + '/enrollments/claim', { method: 'POST', body: link });
  async function pair(name, fingerprint) {
    const activation = await anonymous.json(account + '/activations', {
      method: 'POST',
      body: { device: {
        name, device_type: 'client', machine_id: name, cert_fingerprint: fingerprint.repeat(32),
        platform: 'android-tv', app_version: '4.5.6',
      } },
    });
    const authorization = await anonymous.json(
      account + '/activations/' + activation.activation_id + '/approve',
      { method: 'POST', token: desktop.access_token, body: {} },
    );
    assert.equal(authorization.status, 'approved');
    return { name, device_id: authorization.device_id, access_token: activation.access_token };
  }
  return { base, owner, anonymous, server, swarm, desktop, pair };
}

async function openPresence(t, base, device) {
  const socket = new WebSocket(base.replace('http:', 'ws:') + account + '/ws');
  t.after(() => socket.close());
  const hello = await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error('No signaling acknowledgement')), 8000);
    socket.addEventListener('open', () => {
      socket.send(JSON.stringify({
        type: 'hello', protocol_version: 1, device_id: device.device_id, access_token: device.access_token,
      }));
    }, { once: true });
    socket.addEventListener('message', event => {
      clearTimeout(timeout);
      resolve(JSON.parse(event.data).type);
    }, { once: true });
  });
  assert.equal(hello, 'hello_ack');
}

async function operatorDashboard(t, base) {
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
  const window = await operator.page(t, '/admin.html', 'admin.js');
  const dashboard = window.document.getElementById('dashboard');
  await waitFor(() => dashboard.querySelector('dl').children.length, 'Operator dashboard did not render metrics');
  return dashboard;
}

// "View currently connected devices where supported."
test('customer portal identifies a currently connected paired TV', async t => {
  const { base, owner, anonymous, desktop, swarm, pair } = await enrolledServer(t);
  const livingRoom = await pair('Living Room Fixture TV', '04');
  const den = await pair('Den Fixture TV', '05');
  await openPresence(t, base, livingRoom);
  const { devices } = await anonymous.json(account + '/swarms/' + swarm + '/devices', {
    token: desktop.access_token,
  });
  assert.equal(devices.find(row => row.device_id === livingRoom.device_id).online, true);
  assert.equal(devices.find(row => row.device_id === den.device_id).online, false);

  // Linked servers are listed on the account page since fa5071b.
  const window = await owner.page(t, '/#/account', 'app.js');
  const card = await waitFor(
    () => window.document.querySelector('#platformServers details'),
    'Registered media server did not appear in the customer portal',
  );
  card.open = true;
  await waitFor(() => card.textContent.includes(den.name), 'Paired TV list did not load');
  assert.match(card.textContent, new RegExp(livingRoom.name + '\\s*[·:–-]?\\s*(online|connected)\\b', 'i'),
    'The registered-server device list must identify the TV that signaling confirms is online');
});

// "Current and peak concurrent connections."
test('operator dashboard reports peak connections for overlapping sessions', async t => {
  const { base, owner, anonymous, server } = await enrolledServer(t);
  await owner.json(platform + '/preferences', { method: 'PUT', body: { analytics: true } });
  const now = unixNow();
  const midnight = now - (now % 86400);
  const end = (now - midnight < 180 ? midnight : now) - 20;
  await anonymous.json(platform + '/telemetry', {
    method: 'POST', token: credential,
    body: { events: [
      { id: 'a1'.repeat(16), ended_at: end, duration_seconds: 60, transport: 'quic' },
      { id: 'b2'.repeat(16), ended_at: end - 5, duration_seconds: 55, transport: 'quic' },
    ] },
  });
  const stats = await owner.json(platform + '/servers/' + server.id + '/statistics');
  assert.equal(stats.connections, 2);
  const dashboard = await operatorDashboard(t, base);
  assert.match(dashboard.textContent, /peak\s+(?:concurrent\s+)?connections?\s*[:·]?\s*2\b/i,
    'Two accepted QUIC sessions overlapped, so peak concurrency is two');
});
