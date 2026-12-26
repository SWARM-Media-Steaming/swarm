'use strict';
// #779: "release that session, then retry once from the same position with today's H.264 profile."
const test = require('node:test');
const assert = require('node:assert/strict');
const { PlayerHarness } = require('../../../../clients/tv-roku/tests/player_harness');
const { AA, Interpreter, fromJson } = require('../../../../clients/tv-roku/tests/brs_eval');

test('the H.264 retry waits for release when the first stop never reaches the server', () => {
  const entry = {
    entry_key: 'film', fingerprint: 'film', kind: 'movie', title: 'Film',
    relative_path: 'film.mkv', duration_secs: 3600, skip_segments: [],
  };
  const player = new PlayerHarness({ entry, catalog: [entry], resumePositionSecs: 600 }).start();
  player.completeNegotiation({ mode: 'hls', path: '/hls/wide/master.m3u8', sessionId: 'wide', widened: true });
  player.state('playing');
  player.position(90);
  player.video.platformSet('errorCode', -5);
  player.state('error');

  // Only the transport is simulated. The first POST times out before delivery.
  // A subsequent stop can free the sole active HLS slot.
  const task = new Interpreter();
  task.loadFile('source/Http.bs');
  task.loadFile('source/Capability.bs');
  task.loadFile('components/tasks/PlaybackTask.bs');
  let attempts = 0;
  let held = true;
  task.defineNative('Swarm.Http.PostJson', (url) => {
    assert.equal(new URL(url).pathname, '/stop/wide');
    if (++attempts === 1) return fromJson({ ok: false, status: 0 });
    held = false;
    return fromJson({ ok: true, status: 200 });
  });
  const context = new AA();
  const stop = player.stopTasks()[0];
  context.set('top', stop);
  task.callByName('doRun', [], context);
  stop.platformSet('negotiateResult', stop.getField('negotiateResult'));

  assert.equal(held && player.negotiateTasks().length > 1, false,
    'the player started another negotiation with the failed HLS session still held');
});
