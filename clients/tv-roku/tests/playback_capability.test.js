'use strict';
// #779: what the Roku tells the server it can play (PlaybackTask.bs and
// Capability.bs), and the H.264 fallback in PlayerScreen.bs. Only the platform
// is simulated, through brs_eval.js.

const test = require('node:test');
const assert = require('node:assert/strict');
const { Interpreter, AA, Node, fromJson } = require('./brs_eval');
const { PlayerHarness } = require('./player_harness');

const BASELINE = {
  containers: ['mp4', 'hls'],
  video_codecs: ['h264:high@4.2'],
  audio_codecs: ['aac', 'ac3', 'mp3'],
  max_width: 1920,
  max_height: 1080,
  max_bitrate: 20000000,
  hdr: false,
};
const UHD = { max_width: 3840, max_height: 2160, max_bitrate: 60000000 };

function toJson(value) {
  if (Array.isArray(value)) return value.map(toJson);
  if (value instanceof AA) return Object.fromEntries(value.keys().map((k) => [k, toJson(value.get(k))]));
  return value;
}

// decodes: "profile level" pairs CanDecodeVideo() accepts; null answers invalid.
function deviceInfo({ decodes = [], videoMode = '1080p', hdr10 = false }) {
  return {
    brsMethods: {
      candecodevideo: (format) => {
        if (decodes === null) return null;
        if (!Array.isArray(decodes)) return fromJson({ result: decodes });
        return fromJson({ result: decodes.includes(`${format.get('profile')} ${format.get('level')}`) });
      },
      getvideomode: () => (decodes === null ? null : videoMode),
      getdisplayproperties: () => (decodes === null ? null : fromJson({ Hdr10: hdr10 })),
    },
  };
}

function loadPlaybackTask(interp) {
  for (const file of ['source/Http.bs', 'source/Capability.bs', 'components/tasks/PlaybackTask.bs']) {
    interp.loadFile(file);
  }
}

// Runs PlaybackTask and returns the capabilities it POSTs, with the number of
// times it asked the device.
function sentProfiles(answers, requests) {
  const interp = new Interpreter();
  const posted = [];
  const globals = new AA();
  let probes = 0;
  interp.objectFactory = () => {
    probes += 1;
    return deviceInfo(answers);
  };
  interp.defineNative('Swarm.Http.PostJson', (url, payload) => {
    posted.push(toJson(payload.get('capabilities')));
    return fromJson({ ok: false, status: 429 });
  });
  loadPlaybackTask(interp);
  const m = new AA();
  m.set('global', {
    brsMethods: {
      hasfield: (name) => globals.has(name),
      addfields: (fields) => fields.keys().forEach((k) => globals.set(k, fields.get(k))),
    },
    brsField: (name) => globals.get(name),
  });
  for (const fields of requests) {
    const top = new Node(interp, 'PlaybackTask');
    for (const [k, v] of Object.entries({ baseUrl: 'http://s', authToken: 't', entryKey: 'e', mediaKind: '', preview: false, h264Only: false, reconnecting: false, ...fields })) {
      top.fields.set(k, v);
    }
    m.set('top', top);
    interp.callByName('doNegotiate', [], m);
  }
  return { posted, probes };
}

test('the profile sent holds only what the Roku and its screen support', () => {
  const hevc1080 = ['main 4.1'];
  const hevc4k = ['main 5.1', 'main 4.1', 'main 10 5.1'];
  const cases = [
    ['H.264 only', { decodes: [], videoMode: '2160p60', hdr10: true }, {}],
    ['HEVC 1080p', { decodes: hevc1080 }, { video_codecs: ['h264:high@4.2', 'hevc:main@4.1'] }],
    ['HEVC 4K 10-bit on an HDR screen', { decodes: hevc4k, videoMode: '2160p60b10', hdr10: true },
      { video_codecs: ['h264:high@4.2', 'hevc:main10@5.1'], ...UHD, hdr: true }],
    ['HDR device on an SDR screen', { decodes: hevc4k, videoMode: '2160p60' },
      { video_codecs: ['h264:high@4.2', 'hevc:main10@5.1'], ...UHD }],
    ['4K decoder on a 1080p screen', { decodes: hevc4k }, { video_codecs: ['h264:high@4.2', 'hevc:main10@5.1'] }],
    ['unclear HDR flag', { decodes: hevc4k, videoMode: '2160p60', hdr10: 'unknown' },
      { video_codecs: ['h264:high@4.2', 'hevc:main10@5.1'], ...UHD }],
    ['incomplete display mode', { decodes: hevc4k, videoMode: '2160p-unknown' },
      { video_codecs: ['h264:high@4.2', 'hevc:main10@5.1'] }],
    ['unclear decoder flag', { decodes: 'unknown', videoMode: '2160p60', hdr10: true }, {}],
    ['failed check', { decodes: null }, {}],
    ...['2160p24', '2160p25b10', '2160p50', '2160p60Dv'].map((videoMode) => [`4K screen at ${videoMode}`,
      { decodes: hevc4k, videoMode }, { video_codecs: ['h264:high@4.2', 'hevc:main10@5.1'], ...UHD }]),
  ];
  for (const [label, answers, extra] of cases) {
    const { posted } = sentProfiles(answers, [{}]);
    assert.deepEqual(posted[0], { ...BASELINE, ...extra }, label);
  }
});

test('previews, music and a failed title get the baseline; the Roku is asked once', () => {
  const { posted, probes } = sentProfiles({ decodes: ['main 4.1'] }, [
    { preview: true },
    { mediaKind: 'track' },
    { h264Only: true },
    {},
    {},
  ]);
  assert.deepEqual(posted[0], BASELINE, 'preview');
  assert.deepEqual(posted[1].video_codecs, BASELINE.video_codecs, 'music');
  assert.ok(posted[1].audio_codecs.includes('flac'), 'music keeps FLAC');
  assert.deepEqual(posted[2], BASELINE, 'failed title');
  assert.equal(posted[4].video_codecs.length, 2);
  assert.equal(probes, 1);
});

const movie = {
  entry_key: 'film-key',
  fingerprint: 'film',
  kind: 'movie',
  title: 'Film',
  duration_secs: 7200.0,
  relative_path: 'movies/film.mp4',
  skip_segments: [],
};

const episode = {
  ...movie,
  kind: 'episode',
  show_title: 'Show',
  season: 1,
  episode: 1,
  skip_segments: [{ kind: 'intro', start_ms: 10000, end_ms: 90000 }],
};

function player(extra = {}) {
  return new PlayerHarness({ entry: movie, catalog: [movie], ...extra }).start();
}

function answer(h, sessionId, { mode = 'hls', widened = true } = {}) {
  h.completeNegotiation({ mode, path: `/media/${sessionId}`, sessionId, widened });
}

function fail(h, errorCode) {
  h.video.platformSet('errorCode', errorCode);
  h.state('error');
}

// Runs the real stop Task for the player's latest release. The server answers
// each request with the next status; 0 is a request that never arrived.
function runStop(h, statuses) {
  const interp = new Interpreter();
  const urls = [];
  interp.defineNative('sleep', () => {});
  interp.defineNative('Swarm.Http.PostJson', (url) => {
    const status = statuses[urls.length];
    urls.push(url);
    return fromJson({ ok: status === 200, status });
  });
  loadPlaybackTask(interp);
  const task = h.stopTasks().at(-1);
  const m = new AA();
  m.set('top', task);
  interp.callByName('doRun', [], m);
  task.platformSet('negotiateResult', task.getField('negotiateResult'));
  return urls;
}

const stopped = (h) => h.stopTasks().map((t) => t.getField('sessionIdToStop'));
const errorNotices = (h) => h.appStateCalls.filter((c) => c.name === 'notify').length;
const lastRequest = (h) => h.negotiateTasks().at(-1);
const releaseDone = (h) => h.stopTasks().at(-1).platformSet('negotiateResult', fromJson({ ok: true }));

test('a decoding failure releases the session and retries once with H.264 at the same position', () => {
  const cases = [
    ['fails to start', { resume: 600, played: null, code: -3, at: 600 }],
    ['direct play fails to start', { resume: 600, played: null, code: -1, at: 600, mode: 'direct' }],
    ['decoding error while playing', { resume: 600, played: 90, code: -5, at: 690 }],
    ['rewound to the start', { resume: 0, played: 15, rewind: true, code: -5, at: 0, mode: 'direct' }],
    ['rewound to the HLS offset', { resume: 600, played: 15, rewind: true, code: -5, at: 600 }],
    ['skipped the intro', { resume: 0, played: 12, skipIntro: true, code: -5, at: 90, mode: 'direct' }],
    ['skipped the intro after an HLS resume', { resume: 30, played: 12, skipIntro: true, code: -5, at: 90 }],
  ];
  for (const [label, { resume, played, rewind, skipIntro, code, at, mode }] of cases) {
    const h = player({ resumePositionSecs: resume, ...(skipIntro && { entry: episode, catalog: [episode] }) });
    const loading = h.field('statusLabel', 'text');
    assert.equal(lastRequest(h).getField('h264Only'), false, label);
    answer(h, 'wide', { mode });
    if (played !== null) {
      h.state('playing');
      h.position(played);
    }
    if (rewind) {
      h.video.platformSet('duration', movie.duration_secs - resume);
      h.state('paused');
      h.interp.callByName('seekBy', [-15], h.m);
      h.fireTimer('pauseSeekTimer');
      assert.equal(h.video.getField('seek'), 0, label);
      h.position(0);
      h.state('playing');
    }
    if (skipIntro) {
      h.key('OK');
      assert.equal(h.video.getField('seek'), at - resume, label);
      // Still buffering: the old place is reported once more, the new one never.
      h.state('buffering');
      h.position(played + 1);
    }
    fail(h, code);

    assert.deepEqual(stopped(h), ['wide'], label);
    assert.equal(h.negotiateTasks().length, 1, `${label}: waits for the release`);
    assert.equal(h.field('statusLabel', 'text'), loading, label);
    h.state('error');
    h.stopTasks()[0].platformSet('negotiateResult', null);
    assert.equal(h.negotiateTasks().length, 1, label);
    assert.equal(errorNotices(h), 0, label);
    releaseDone(h);
    assert.equal(lastRequest(h).getField('h264Only'), true, label);
    assert.equal(lastRequest(h).getField('startPositionSecs'), at, label);

    answer(h, 'h264', { widened: false });
    fail(h, code);
    assert.equal(h.negotiateTasks().length, 2, `${label}: no second retry`);
    assert.notEqual(h.field('statusLabel', 'text'), loading, label);
    assert.equal(errorNotices(h), 1, label);
    assert.deepEqual(stopped(h), ['wide', 'h264'], label);
    assert.deepEqual(h.warnings(), [], label);
  }
});

test('the H.264 retry starts only once the server confirms the release', () => {
  for (const [label, statuses, retried] of [
    ['first request accepted', [200], true],
    ['first request lost', [0, 200], true],
    ['both requests lost', [0, 0], false],
    ['server error', [500, 500], false],
  ]) {
    const h = player({ resumePositionSecs: 600 });
    answer(h, 'wide');
    h.state('playing');
    h.position(90);
    fail(h, -5);

    assert.deepEqual(runStop(h, statuses), statuses.map(() => 'http://127.0.0.1:9/stop/wide'), label);
    assert.equal(h.negotiateTasks().length, retried ? 2 : 1, label);
    assert.equal(errorNotices(h), retried ? 0 : 1, label);

    h.key('back');
    assert.equal(h.popScreenCalls(), 1, label);
    assert.equal(h.savedPositions.at(-1).positionSecs, 690, label);
    assert.deepEqual(stopped(h), retried ? ['wide'] : ['wide', 'wide'], `${label}: leaving releases what is still held`);
    assert.deepEqual(h.warnings(), [], label);
  }
});

test('the same title keeps its fallback across plays in this app session', () => {
  const h = player();
  answer(h, 'wide');
  fail(h, -5);
  releaseDone(h);
  answer(h, 'h264', { widened: false });
  h.state('playing');
  for (const [entry, expected] of [
    [{ ...movie, entry_key: 'other', fingerprint: 'other' }, false],
    [movie, true],
  ]) {
    h.interp.callByName('startAnotherVideo', [fromJson(entry)], h.m);
    assert.equal(lastRequest(h).getField('h264Only'), expected, entry.entry_key);
    answer(h, entry.entry_key, { widened: !expected });
    h.state('playing');
  }
  assert.equal(lastRequest(player()).getField('h264Only'), false);
});

test('a network interruption reopens the title once at the last position with the same profile', () => {
  for (const mode of ['direct', 'hls']) {
    const h = player({ resumePositionSecs: 600 });
    answer(h, 'wide', { mode });
    h.state('playing');
    h.position(mode === 'hls' ? 30 : 630);
    fail(h, -1);
    assert.deepEqual(stopped(h), ['wide']);
    assert.equal(h.negotiateTasks().length, 1, 'wait for the server to return');
    assert.equal(runStop(h, [0, 503, 200]).length, 3);
    assert.equal(h.negotiateTasks().length, 2);
    assert.equal(lastRequest(h).getField('startPositionSecs'), 630);
    assert.equal(lastRequest(h).getField('h264Only'), false);
    assert.equal(errorNotices(h), 0);
    answer(h, 'fresh', { mode });
    h.state('playing');
    fail(h, -1);
    assert.equal(h.negotiateTasks().length, 2, 'a second immediate failure ends recovery');
    assert.equal(errorNotices(h), 1);
  }
});

test('a server failure preparing the wider stream retries; a busy server does not', () => {
  for (const [status, attempts] of [[503, 2], [429, 1]]) {
    const h = player();
    h.completeNegotiation({ ok: false, status, widened: true, errorMessage: 'no' });
    assert.equal(h.negotiateTasks().length, attempts, `status ${status}`);
    assert.equal(errorNotices(h), 2 - attempts, `status ${status}`);
  }
});

test('leaving during the retry keeps the resume position', () => {
  const h = player({ resumePositionSecs: 600 });
  answer(h, 'wide', { mode: 'direct' });
  fail(h, -5);
  h.key('back');
  releaseDone(h);
  assert.equal(h.savedPositions.at(-1).positionSecs, 600);
  assert.equal(h.negotiateTasks().length, 1);
});
