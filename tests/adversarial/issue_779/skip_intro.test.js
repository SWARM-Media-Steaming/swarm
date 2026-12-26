'use strict';
// #779: "release that session, then retry once from the same position with
// today's H.264 profile."
//
// Skip intro moves the viewer, so a decoding error at the new place must not
// send them back to before the intro.
const test = require('node:test');
const assert = require('node:assert/strict');
const { PlayerHarness } = require('../../../clients/tv-roku/tests/player_harness');
const { fromJson } = require('../../../clients/tv-roku/tests/brs_eval');

const entry = {
  entry_key: 'e1', fingerprint: 'e1', kind: 'episode', title: 'One', show_title: 'Show', season: 1, episode: 1,
  relative_path: 'e1.mp4', duration_secs: 3600, skip_segments: [{ kind: 'intro', start_ms: 10000, end_ms: 90000 }],
};

test('a decoding error after Skip intro retries after the intro', () => {
  for (const [label, reported] of [
    ['control: new position already reported', true],
    ['fails while buffering at the new position', false],
  ]) {
    const player = new PlayerHarness({ entry, catalog: [entry], resumePositionSecs: 0 }).start();
    player.completeNegotiation({ sessionId: 'wide', path: '/e1', mode: 'direct', widened: true });
    player.state('playing');
    player.position(12);
    assert.equal(player.field('skipButton', 'visible'), true, label);
    player.key('OK');
    assert.equal(player.video.getField('seek'), 90, label);
    player.state('buffering');
    if (reported) player.position(90);
    player.video.platformSet('errorCode', -5);
    player.state('error');
    const [stop] = player.stopTasks();
    assert.equal(stop.getField('sessionIdToStop'), 'wide', label);
    stop.platformSet('negotiateResult', fromJson({ ok: true }));
    const retry = player.negotiateTasks().at(-1);
    assert.equal(retry.getField('h264Only'), true, label);
    assert.equal(retry.getField('startPositionSecs'), 90, label);
  }
});
