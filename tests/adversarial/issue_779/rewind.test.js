'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { PlayerHarness } = require('../../../clients/tv-roku/tests/player_harness');
const { fromJson } = require('../../../clients/tv-roku/tests/brs_eval');

test('a decode error after rewinding to the start retries at the start', () => {
  const entry = {
    entry_key: 'film', fingerprint: 'film', kind: 'movie', title: 'Film',
    relative_path: 'film.mp4', duration_secs: 3600, skip_segments: [],
  };
  const player = new PlayerHarness({ entry, catalog: [entry], resumePositionSecs: 0 }).start();
  player.completeNegotiation({ sessionId: 'wide', path: '/film', mode: 'direct', widened: true });
  player.state('playing');
  player.position(15);
  player.state('paused');
  // Drive the paused seek handler directly. The harness lacks pause overlay widgets.
  player.interp.callByName('seekBy', [-15], player.m);
  player.fireTimer('pauseSeekTimer');
  assert.equal(player.video.getField('seek'), 0);
  player.position(0);
  player.state('playing');
  player.video.platformSet('errorCode', -5);
  player.state('error');
  const [stop] = player.stopTasks();
  assert.equal(stop.getField('sessionIdToStop'), 'wide');
  stop.platformSet('negotiateResult', fromJson({ ok: true }));
  const retry = player.negotiateTasks().at(-1);
  assert.equal(retry.getField('h264Only'), true);
  assert.equal(retry.getField('startPositionSecs'), 0);
});
