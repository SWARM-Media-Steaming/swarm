'use strict';
// Plays the real Roku player (PlayerScreen.bs) and its real server calls
// (PlaybackTask.bs, Http.bs) against the server fallback_release.rs started.
// Simulated: the Video node, the device's decoder answers and the platform's
// HTTP transfer object, which sends a real request here.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { Interpreter, AA, fromJson } = require('../../../../clients/tv-roku/tests/brs_eval');
const { PlayerHarness } = require('../../../../clients/tv-roku/tests/player_harness');

const { baseUrl, token, entry, mode, resumeSecs, playerSecs, absoluteSecs } = JSON.parse(process.argv[2]);

const REQUEST = `
const { url, method, headers, body } = JSON.parse(process.argv[1]);
fetch(url, { method, headers, body, signal: AbortSignal.timeout(15000) }).then(async (r) => {
  process.stdout.write(JSON.stringify({ status: r.status, body: await r.text() }));
});`;

function http(method, url, headers, body) {
  return JSON.parse(execFileSync(process.execPath, ['-e', REQUEST, JSON.stringify({ url, method, headers, body })]));
}

function toJson(value) {
  if (Array.isArray(value)) return value.map(toJson);
  if (value instanceof AA) return Object.fromEntries(value.keys().map((k) => [k, toJson(value.get(k))]));
  return value;
}

const posts = [];
const appGlobal = new AA();

function platformObject(kind) {
  if (kind === 'roMessagePort') return { answer: null };
  if (kind === 'roDeviceInfo') {
    // A 4K HDR Roku on a 4K HDR screen.
    return {
      brsMethods: {
        candecodevideo: () => fromJson({ result: true }),
        getvideomode: () => '2160p60b10',
        getdisplayproperties: () => fromJson({ Hdr10: true }),
      },
    };
  }
  assert.equal(kind, 'roUrlTransfer');
  const transfer = { headers: {} };
  transfer.brsMethods = {
    seturl: (url) => { transfer.url = url; return null; },
    addheader: (name, value) => { transfer.headers[name] = value; return true; },
    setmessageport: (port) => { transfer.port = port; return null; },
    asyncpostfromstring: (body) => {
      transfer.port.answer = http('POST', transfer.url, transfer.headers, body);
      posts.push(`${new URL(transfer.url).pathname.split('/')[1]} ${transfer.port.answer.status}`);
      return true;
    },
  };
  return transfer;
}

// A Task runs on its own thread with its own copy of the scripts.
function runTask(task) {
  const interp = new Interpreter();
  interp.objectFactory = platformObject;
  interp.defineNative('FormatJson', (value) => JSON.stringify(toJson(value)));
  interp.defineNative('ParseJson', (text) => fromJson(JSON.parse(text)));
  interp.defineNative('Swarm.Http.awaitEvent', (port) => fromJson(port.answer));
  for (const file of ['source/Http.bs', 'source/Capability.bs', 'components/tasks/PlaybackTask.bs']) {
    interp.loadFile(file);
  }
  const defaults = { mediaKind: '', preview: false, cancelRequested: false, startPositionSecs: 0 };
  for (const [name, value] of Object.entries(defaults)) {
    if (!task.fields.has(name)) task.fields.set(name, value);
  }
  const m = new AA();
  m.set('top', task);
  m.set('global', {
    brsMethods: {
      hasfield: (name) => appGlobal.has(name),
      addfields: (fields) => fields.keys().forEach((k) => appGlobal.set(k, fields.get(k))),
    },
    brsField: (name) => appGlobal.get(name),
  });
  interp.callByName('doRun', [], m);
  return task.getField('negotiateResult');
}

const player = new PlayerHarness({ entry, catalog: [entry], resumePositionSecs: resumeSecs }).start();
player.appState.fields.set('serverBaseUrl', baseUrl);
player.appState.fields.set('authToken', token);
player.negotiateTasks()[0].fields.set('baseUrl', baseUrl);
player.negotiateTasks()[0].fields.set('authToken', token);

const errors = () => player.appStateCalls.filter((c) => c.name === 'notify').length;
// What the Video node does with the content it was given.
function fetchStream() {
  const content = player.video.getField('content');
  const [name, value] = content.getField('HttpHeaders')[0].split(': ');
  const get = () => http('GET', content.getField('url'), { [name]: value }).status;
  assert.equal(get(), 200, 'the player can read its stream');
  return get;
}
function negotiate() {
  const task = player.negotiateTasks().at(-1);
  const result = runTask(task);
  assert.equal(result.get('ok'), true, `the server accepts the request: ${JSON.stringify(toJson(result))}`);
  task.platformSet('negotiateResult', result);
  return result;
}
function decodingError() {
  player.video.platformSet('errorCode', -5);
  player.state('error');
}
function release(readOldStream) {
  const task = player.stopTasks().at(-1);
  const result = runTask(task);
  assert.equal(readOldStream(), 404, 'the server has dropped the failed session');
  task.platformSet('negotiateResult', result);
}

const loading = player.field('statusLabel', 'text');
const wide = negotiate();
assert.equal(wide.get('widened'), true);
assert.equal(wide.get('mode'), mode);
const readWide = fetchStream();
player.state('playing');
player.position(playerSecs);

decodingError();
assert.equal(readWide(), 200, 'control: only the release can end the failed session');
assert.equal(player.negotiateTasks().length, 1, 'no second request before the release');
release(readWide);
assert.equal(player.negotiateTasks().length, 2);
assert.equal(player.negotiateTasks()[1].getField('startPositionSecs'), absoluteSecs);
const narrow = negotiate();
assert.equal(narrow.get('widened'), false);
assert.equal(narrow.get('mode'), 'hls');
assert.equal(errors(), 0, 'the viewer sees no error for the first failure');
const readNarrow = fetchStream();

decodingError();
assert.equal(errors(), 1, 'the second failure shows the normal error');
assert.notEqual(player.field('statusLabel', 'text'), loading);
release(readNarrow);
assert.equal(player.negotiateTasks().length, 2, 'no third attempt');
assert.deepEqual(posts, ['play 200', 'stop 200', 'play 200', 'stop 200']);
assert.deepEqual(player.warnings(), []);
