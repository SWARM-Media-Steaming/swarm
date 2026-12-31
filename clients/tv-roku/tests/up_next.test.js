'use strict';
// Issue #536, Roku: executes the real PlayerScreen.bs / SkipSegments.bs /
// CatalogGrouping.bs through brs_eval.js (no Roku device or BrightScript
// runtime exists here). Every test quotes the issue sentence it verifies.

const test = require('node:test');
const assert = require('node:assert/strict');
const { PlayerHarness, runNextEpisode } = require('./player_harness');
const { fromJson } = require('./brs_eval');

function episode(show, season, number, extra = {}) {
  const slug = show.toLowerCase().replace(/[^a-z0-9]+/g, '-');
  const tag = `s${season === null ? 'x' : season}e${number === null ? 'x' : number}`;
  return {
    entry_key: `${slug}-${tag}-key`,
    fingerprint: `${slug}-${tag}`,
    kind: 'episode',
    title: `${show} ${tag}`,
    show_title: show,
    season,
    episode: number,
    episode_title: `${show} episode ${tag}`,
    duration_secs: 1800.0,
    relative_path: `shows/${show}/${tag}.mkv`,
    skip_segments: [],
    ...extra,
  };
}

// Loki S1E1: open-ended credits at 48:22 (2,902,042 ms) of a 52:00 file,
// exactly the TheIntroDB shape quoted in the issue.
const LOKI_DURATION_SECS = 3120.0;
const LOKI_CREDITS_MS = 2_902_042;
function lokiCatalog() {
  const e1 = episode('Loki', 1, 1, {
    episode_title: 'Glorious Purpose',
    duration_secs: LOKI_DURATION_SECS,
    skip_segments: [{ kind: 'credits', start_ms: LOKI_CREDITS_MS }],
  });
  const e2 = episode('Loki', 1, 2, { episode_title: 'The Variant', duration_secs: 3240.0 });
  return { e1, e2, catalog: [e2, e1] };
}

function playing(harness, sessionId = 'session-1', mode = 'direct') {
  harness.start();
  harness.completeNegotiation({ mode, path: `/media/${sessionId}`, sessionId });
  harness.state('playing');
  return harness;
}

function assertNoPlatformWarnings(harness) {
  assert.deepEqual(harness.warnings(), [], 'PlayerScreen wrote undeclared or mistyped node fields');
}

test('Loki S1E1 offers Up next at 48:22 on Roku, not at end of file', () => {
  // "On Fire TV and Roku, Loki S1E1 offers Up next at ~48:22, not at end of file."
  const { e1, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog }));
  for (const secs of [5, 600, 1800, 2520, 2900, 2902.0]) {
    h.position(secs);
    assert.equal(h.upNextVisible(), false, `Up next must not show at ${secs}s`);
  }
  h.position(2902.1);
  assert.equal(h.upNextVisible(), true, 'Up next must show once playback enters the credits at 48:22');
  assert.equal(h.mValue('upNextMode'), 'credits');
  assert.equal(h.field('upNextTitle', 'text'), 'The Variant');
  assert.equal(h.popScreenCalls(), 0);
  assertNoPlatformWarnings(h);
});

test('Roku credits prompt: Back dismisses and credits keep playing; at end of media it reappears and Back exits', () => {
  // "Build the Up next / continue prompt on the Roku player: pops when playback
  // enters the (guarded) credits marker, Cancel/Back dismisses and credits keep
  // playing; otherwise appears at end of media and Cancel/Back exits."
  const { e1, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog }));
  h.position(2903);
  assert.equal(h.upNextVisible(), true);

  assert.equal(h.key('back'), true);
  assert.equal(h.upNextVisible(), false, 'Back on the credits prompt must dismiss it');
  assert.equal(h.popScreenCalls(), 0, 'Back on the credits prompt must not leave the player');
  assert.deepEqual(h.video.written('control'), ['play'], 'credits must keep playing (no stop/pause)');
  assert.equal(h.stopTasks().length, 0, 'the playback session must stay open');

  h.position(2960);
  h.position(3050);
  assert.equal(h.upNextVisible(), false, 'a dismissed credits prompt must not pop again on the same marker');

  h.state('finished');
  assert.equal(h.upNextVisible(), true, 'Up next must appear at the end of media');
  assert.equal(h.mValue('upNextMode'), 'ended');
  assert.equal(h.key('back'), true);
  assert.equal(h.popScreenCalls(), 1, 'Back at end of media must exit the player');
  assert.ok(h.video.written('control').includes('stop'));
  assert.deepEqual(h.stopTasks().map((t) => t.getField('sessionIdToStop')), ['session-1']);
  assertNoPlatformWarnings(h);
});

test('Roku credits prompt: Cancel button dismisses during credits and exits at end of media', () => {
  // "Cancel/Back dismisses and credits keep playing; otherwise appears at end
  // of media and Cancel/Back exits."
  const { e1, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog }));
  h.position(2910);
  assert.equal(h.upNextVisible(), true);
  assert.equal(h.field('playNowButton', 'isFocused'), true, 'Play now starts focused');
  assert.equal(h.key('right'), true);
  assert.equal(h.field('cancelButton', 'isFocused'), true, 'Right moves focus to Cancel');
  assert.equal(h.key('OK'), true);
  assert.equal(h.upNextVisible(), false, 'Cancel during credits must dismiss the prompt');
  assert.equal(h.popScreenCalls(), 0);
  assert.equal(h.negotiateTasks().length, 1, 'Cancel must not start the next episode');

  h.state('finished');
  assert.equal(h.upNextVisible(), true);
  h.key('right');
  assert.equal(h.field('cancelButton', 'isFocused'), true);
  h.key('OK');
  assert.equal(h.popScreenCalls(), 1, 'Cancel at end of media must exit the player');
  assert.equal(h.negotiateTasks().length, 1);
  assertNoPlatformWarnings(h);
});

test('Roku without a credits marker: Up next waits for the end of media, then Back exits', () => {
  // "otherwise appears at end of media and Cancel/Back exits."
  const e1 = episode('Archer', 2, 3, { duration_secs: 1320.0 });
  const e2 = episode('Archer', 2, 4);
  const h = playing(new PlayerHarness({ entry: e1, catalog: [e1, e2] }));
  for (const secs of [30, 700, 1200, 1310, 1319.9]) {
    h.position(secs);
    assert.equal(h.upNextVisible(), false, `no marker: no prompt at ${secs}s`);
  }
  h.state('finished');
  assert.equal(h.upNextVisible(), true);
  assert.equal(h.mValue('upNextMode'), 'ended');
  h.key('back');
  assert.equal(h.popScreenCalls(), 1);
  assertNoPlatformWarnings(h);
});

test('Roku ignores bogus credits markers and falls back to the end of media', () => {
  // "An episode with a bogus credits marker (start after end / far before end)
  // does not pop Up next early." / "accept the marker only if startMs <
  // duration and it starts within the last ~10 minutes (and past ~50% of
  // runtime)."
  const cases = [
    { label: '40 minutes before the end of an hour', duration: 3600.0, segment: { kind: 'credits', start_ms: 1_200_000 }, probes: [1200.5, 1800, 2900, 3500, 3599] },
    { label: 'starts after the file ends', duration: 2640.0, segment: { kind: 'credits', start_ms: 2_700_000 }, probes: [2000, 2600, 2639.5] },
    { label: 'bounded but mid-episode', duration: 2640.0, segment: { kind: 'credits', start_ms: 900_000, end_ms: 1_000_000 }, probes: [900.5, 950] },
    { label: 'inside the last 10 minutes but before halfway of a 15-minute episode', duration: 900.0, segment: { kind: 'credits', start_ms: 360_000 }, probes: [360.5, 420, 449] },
  ];
  for (const c of cases) {
    const e1 = episode('House', 3, 7, { duration_secs: c.duration, skip_segments: [c.segment] });
    const e2 = episode('House', 3, 8);
    const h = playing(new PlayerHarness({ entry: e1, catalog: [e1, e2] }));
    for (const secs of c.probes) {
      h.position(secs);
      assert.equal(h.upNextVisible(), false, `${c.label}: no Up next at ${secs}s`);
    }
    h.state('finished');
    assert.equal(h.upNextVisible(), true, `${c.label}: Up next falls back to the end of media`);
    assert.equal(h.mValue('upNextMode'), 'ended');
    assertNoPlatformWarnings(h);
  }

  // Control: the same short episode with credits past halfway is trusted.
  const ok = episode('Doug', 1, 1, { duration_secs: 900.0, skip_segments: [{ kind: 'credits', start_ms: 480_000 }] });
  const h = playing(new PlayerHarness({ entry: ok, catalog: [ok, episode('Doug', 1, 2)] }));
  h.position(479.9);
  assert.equal(h.upNextVisible(), false);
  h.position(480.1);
  assert.equal(h.upNextVisible(), true, 'credits past halfway and inside the last 10 minutes pop Up next');
});

test('Roku HLS resume: the credits marker is matched against absolute media time', () => {
  // "pops when playback enters the (guarded) credits marker" -- an HLS session
  // resumed at 46:40 has a player timeline that starts at 0.
  const { e1, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog, resumePositionSecs: 2800.0 }), 'session-hls', 'hls');
  h.position(102.0);
  assert.equal(h.upNextVisible(), false, '2800 + 102.0 s is before 48:22');
  h.position(102.1);
  assert.equal(h.upNextVisible(), true, '2800 + 102.1 s is inside the credits');
  assertNoPlatformWarnings(h);
});

test('Roku Play now advances to the next episode in the season', () => {
  // "\"Play now\" advances to the next episode (same next-episode rules as
  // Android's `CatalogGrouping.nextEpisode`, including season boundaries)."
  const { e1, e2, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog }));
  h.position(2905);
  assert.equal(h.upNextVisible(), true);
  assert.equal(h.key('OK'), true, 'OK on the focused Play now button');
  assert.equal(h.upNextVisible(), false);
  const negotiations = h.negotiateTasks();
  assert.equal(negotiations.length, 2, 'Play now must negotiate the next episode');
  assert.equal(negotiations[1].getField('entryKey'), e2.entry_key);
  assert.deepEqual(h.stopTasks().map((t) => t.getField('sessionIdToStop')), ['session-1']);
  assert.equal(h.currentEntry().get('fingerprint'), e2.fingerprint);
  assert.equal(h.popScreenCalls(), 0);

  h.completeNegotiation({ mode: 'direct', path: '/media/session-2', sessionId: 'session-2' });
  assert.equal(h.video.getField('content').getField('url'), 'http://127.0.0.1:9/media/session-2');
  assertNoPlatformWarnings(h);
});

test('Roku Play now crosses a season boundary from the end-of-media prompt', () => {
  // "\"Play now\" advances to the next episode (same next-episode rules as
  // Android's `CatalogGrouping.nextEpisode`, including season boundaries)."
  const s1e9 = episode('Seinfeld', 1, 9, { duration_secs: 1380.0 });
  const s1e10 = episode('Seinfeld', 1, 10, { duration_secs: 1380.0 });
  const s2e1 = episode('Seinfeld', 2, 1);
  const s2e2 = episode('Seinfeld', 2, 2);
  const other = episode('Seinfeld Specials', 1, 11);
  const catalog = [s2e2, other, s1e10, s2e1, s1e9];
  const h = playing(new PlayerHarness({ entry: s1e10, catalog }));
  h.position(1379);
  h.state('finished');
  assert.equal(h.upNextVisible(), true);
  h.key('OK');
  const negotiations = h.negotiateTasks();
  assert.equal(negotiations.length, 2);
  assert.equal(negotiations[1].getField('entryKey'), s2e1.entry_key, 'last episode of season 1 continues with S2E1');
  assertNoPlatformWarnings(h);
});

test('Roku NextEpisode follows CatalogGrouping.nextEpisode ordering', () => {
  // "\"Play now\" advances to the next episode (same next-episode rules as
  // Android's `CatalogGrouping.nextEpisode`, including season boundaries)."
  // Expected values follow CatalogGrouping.kt: seasons then episodes by
  // number; folders sharing a scraped-title majority are one show; else
  // null. Since #541 specials (season 0) and unnumbered seasons or episodes
  // are never part of the sequence.
  const e = (show, season, number, extra) => episode(show, season, number, extra);

  // Numeric, not lexicographic, episode order.
  const s1 = [e('Rugrats', 1, 10), e('Rugrats', 1, 9), e('Rugrats', 1, 2), e('Rugrats', 1, 1)];
  assert.equal(runNextEpisode(s1[1], s1), s1[0].fingerprint, 'S1E9 -> S1E10');
  assert.equal(runNextEpisode(s1[3], s1), s1[2].fingerprint, 'S1E1 -> S1E2');

  // Season boundary, end of show, and nothing outside the numbered sequence.
  const show = [
    e('Archer', null, 1),
    e('Archer', 2, 1),
    e('Archer', 1, 2),
    e('Archer', 0, 1),
    e('Archer', 1, 1),
  ];
  const [unnumberedSeason, s2e1, s1e2, s0e1, s1e1] = show;
  assert.equal(runNextEpisode(s1e1, show), s1e2.fingerprint, 'specials never interrupt season 1');
  assert.equal(runNextEpisode(s1e2, show), s2e1.fingerprint, 'last of season 1 -> first of season 2');
  assert.equal(runNextEpisode(s2e1, show), null, 'an unnumbered season is never autoplayed');
  assert.equal(runNextEpisode(s0e1, show), null, 'a special has no next episode');
  assert.equal(runNextEpisode(unnumberedSeason, show), null, 'an unnumbered file has no next episode');

  // Unnumbered episodes are not autoplayed either.
  const mixed = [
    e('Parks', 1, null, { title: 'b bonus', fingerprint: 'parks-b' }),
    e('Parks', 1, null, { title: 'A bonus', fingerprint: 'parks-a' }),
    e('Parks', 1, 2),
    e('Parks', 1, 1),
  ];
  assert.equal(runNextEpisode(mixed[3], mixed), mixed[2].fingerprint, 'S1E1 -> S1E2');
  assert.equal(runNextEpisode(mixed[2], mixed), null, 'S1E2 does not run on into unnumbered files');
  assert.equal(runNextEpisode(mixed[1], mixed), null);

  // Two folders, one scraped-title majority: one show across the season boundary.
  const scraped = 'Law & Order: Special Victims Unit';
  const svu = [
    e('Law & Order Special Victims Unit', 2, 1, { scraped_title: scraped }),
    e('Law & Order SVU', 1, 2, { scraped_title: scraped }),
    e('Law & Order SVU', 1, 1, { scraped_title: scraped }),
    e('Law & Order', 1, 3, { scraped_title: 'Law & Order' }),
  ];
  assert.equal(runNextEpisode(svu[1], svu), svu[0].fingerprint, 'merged folders continue into season 2');
  assert.equal(runNextEpisode(svu[3], svu), null, 'a different show is never picked');

  // Not in the catalog any more.
  assert.equal(runNextEpisode(e('Gone', 1, 1), svu), null);
});

test('Roku Skip intro button from INTRO markers', () => {
  // "Skip intro button from INTRO markers."
  const intro = { kind: 'intro', start_ms: 30_000, end_ms: 95_000 };
  const e1 = episode('South Park', 5, 1, { duration_secs: 1320.0, skip_segments: [intro] });
  const h = playing(new PlayerHarness({ entry: e1, catalog: [e1] }));
  h.position(10);
  assert.equal(h.field('skipButton', 'visible'), false, 'no button before the intro');
  h.position(31);
  assert.equal(h.field('skipButton', 'visible'), true, 'button shows inside the intro');
  assert.equal(h.field('skipButton', 'text'), 'Skip intro');
  assert.equal(h.key('OK'), true);
  assert.deepEqual(h.node('video').written('seek'), [95], 'Skip intro seeks to the intro end');
  assert.equal(h.field('skipButton', 'visible'), false);
  assert.ok(!h.video.written('control').includes('pause'), 'OK on Skip intro must not toggle pause');
  assertNoPlatformWarnings(h);

  // An intro that begins with the episode (no start_ms).
  const opening = episode('South Park', 5, 2, { skip_segments: [{ kind: 'intro', end_ms: 45_000 }] });
  const h2 = playing(new PlayerHarness({ entry: opening, catalog: [opening] }));
  h2.position(0.5);
  assert.equal(h2.field('skipButton', 'visible'), true);

  // HLS resumed inside the intro: the seek target is on the player's timeline.
  const h3 = playing(new PlayerHarness({ entry: e1, catalog: [e1], resumePositionSecs: 20.0 }), 'session-hls', 'hls');
  h3.position(15);
  assert.equal(h3.field('skipButton', 'visible'), true);
  h3.key('OK');
  assert.deepEqual(h3.node('video').written('seek'), [75], '95 s absolute = 75 s on an HLS session that began at 20 s');

  // No end to jump to: no button (Skip intro keeps requiring a real end).
  const openEnded = episode('South Park', 5, 3, { skip_segments: [{ kind: 'intro', start_ms: 30_000 }] });
  const h4 = playing(new PlayerHarness({ entry: openEnded, catalog: [openEnded] }));
  h4.position(31);
  assert.equal(h4.field('skipButton', 'visible'), false);
});

test('Roku works out pause suggestions once per title, and pausing asks the library nothing', () => {
  const { e1, catalog } = lokiCatalog();
  const films = Array.from({ length: 12 }, (_, i) => ({
    kind: 'movie', entry_key: `m${i}`, fingerprint: `m${i}`, title: `Film ${i}`, community_rating: i % 10,
  }));
  const h = playing(new PlayerHarness({ entry: e1, catalog: [...catalog, ...films] }));
  const asked = () => h.libraryCalls.filter((call) => call.name === 'librarySuggest').length;
  const pause = (label) => {
    const before = h.libraryCalls.length;
    h.key('play');
    assert.equal(h.field('pauseOverlay', 'visible'), true);
    assert.deepEqual(h.libraryCalls.slice(before).map((call) => call.name), [], label);
    assert.ok(h.mValue('pauseBarActions').includes('next'), label);
    assert.ok(h.mValue('pauseOptionActions').includes('seasons'), label);
  };
  const resume = () => {
    h.key('play');
    h.state('playing');
  };
  pause('as soon as the episode plays');
  resume();
  assert.equal(asked(), 0, 'nothing is worked out before the timer');
  while (h.fireTimer('suggestTimer'));
  const once = asked();
  const shelf = () => h.node('pauseRecommendations').children.length;
  for (const label of ['first pause after', 'second pause after']) {
    pause(label);
    assert.equal(shelf(), 10);
    resume();
    while (h.fireTimer('suggestTimer'));
  }
  assert.equal(asked(), once);
  assertNoPlatformWarnings(h);
});

// Roku certification 4.6 and 4.10: one Back leaves playback.
test('Roku: one Back leaves a video and keeps its place, playing or paused', () => {
  const { e1, catalog } = lokiCatalog();
  for (const [label, before] of [
    ['playing', () => {}],
    ['on the pause screen', (h) => h.key('OK')],
  ]) {
    const h = playing(new PlayerHarness({ entry: e1, catalog }));
    h.position(300);
    before(h);
    h.key('back');
    assert.equal(h.popScreenCalls(), 1, label);
    assert.equal(h.savedPositions.at(-1).positionSecs, 300, label);
    assertNoPlatformWarnings(h);
  }
});

// Roku certification 4.9: instant replay goes back 10 to 25 seconds. The same
// presses work while the video plays and on the pause screen.
test('Roku: rewind, fast forward and instant replay move the video without pausing it', () => {
  const { e1, catalog } = lokiCatalog();
  const tap = (h, key) => {
    h.key(key);
    h.release(key);
  };
  for (const paused of [false, true]) {
    for (const [keys, target] of [
      [['replay'], 288],
      [['rewind'], 285],
      [['fastforward'], 315],
      [['fastforward', 'fastforward', 'rewind', 'fastforward'], 330],
      ...(paused ? [] : [[['left'], 285], [['right', 'right'], 330]]),
    ]) {
      const label = `${keys} ${paused ? 'paused' : 'playing'}`;
      const h = playing(new PlayerHarness({ entry: e1, catalog }));
      h.position(300);
      if (paused) {
        h.key('OK');
        h.state('paused');
      }
      const controls = h.video.written('control').length;
      keys.forEach((key) => tap(h, key));
      assert.deepEqual(h.video.written('seek'), [], `${label}: one seek for the burst`);
      assert.equal(h.field('windBar', 'visible'), !paused, label);
      h.fireTimer('pauseSeekTimer');
      assert.deepEqual(h.video.written('seek'), [target], label);
      assert.equal(h.field('pauseOverlay', 'visible'), paused, label);
      assert.ok(!h.video.written('control').slice(controls).includes('pause'), label);
      h.fireTimer('windBarTimer');
      assert.equal(h.field('windBar', 'visible'), false, label);
      assertNoPlatformWarnings(h);
    }
  }
});

test('Roku: a held button keeps winding until it is let go, and stops at the ends', () => {
  const { e1, catalog } = lokiCatalog();
  for (const [key, ticks, expected] of [
    ['fastforward', 2, 315],
    ['fastforward', 8, 390],
    ['rewind', 200, 0],
    ['fastforward', 2000, e1.duration_secs - 1],
  ]) {
    const h = playing(new PlayerHarness({ entry: e1, catalog }));
    h.position(300);
    h.key(key);
    for (let i = 0; i < ticks; i += 1) h.fireTimer('windTimer');
    h.release(key);
    assert.equal(h.fireTimer('windTimer'), false, 'letting go stops it');
    h.fireTimer('pauseSeekTimer');
    assert.deepEqual(h.video.written('seek'), [expected], `${key} for ${ticks} ticks`);
  }
});

test('Roku: a press while the last seek still loads counts from where that seek went', () => {
  const { e1, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog }));
  h.position(300);
  h.key('fastforward');
  h.fireTimer('pauseSeekTimer');
  h.state('buffering');
  h.key('fastforward');
  h.fireTimer('pauseSeekTimer');
  assert.deepEqual(h.video.written('seek'), [315], 'one seek at a time');
  h.state('playing');
  h.fireTimer('pauseSeekTimer');
  assert.deepEqual(h.video.written('seek'), [315, 330]);

  // A video that never comes back does not hold the next seek forever.
  h.state('buffering');
  h.key('fastforward');
  for (let i = 0; i < 20; i += 1) h.fireTimer('pauseSeekTimer');
  assert.deepEqual(h.video.written('seek').slice(0, 3), [315, 330, 345]);
});

test('Roku: winding shows the newest picture that has loaded, never a half-loaded one', () => {
  const { e1, catalog } = lokiCatalog();
  for (const paused of [false, true]) {
    const h = playing(new PlayerHarness({ entry: e1, catalog }));
    h.position(302);
    if (paused) h.key('OK');
    const wind = (key) => {
      h.key(key);
      h.release(key);
    };
    const loaded = (secs, status = 'ready') => {
      const next = h.mValue('sceneNext');
      assert.match(next.getField('uri'), new RegExp(`/frame/${e1.entry_key}/${secs}$`));
      next.platformSet('loadStatus', status);
    };
    const shown = () => h.field('scene', 'visible') && h.mValue('sceneShown').getField('uri').split('/').pop();

    wind('fastforward');
    assert.equal(shown(), false);
    wind('fastforward');
    wind('fastforward');
    loaded(315);
    assert.equal(shown(), '315', 'a held button shows pictures on the way');
    loaded(345);
    assert.equal(shown(), '345');
    wind('rewind');
    loaded(330, 'failed');
    assert.equal(shown(), '345', 'the last good one stays');

    h.fireTimer('pauseSeekTimer');
    h.state('buffering');
    h.fireTimer('windBarTimer');
    assert.equal(shown(), '345', 'kept until the video is there');
    h.state('playing');
    h.fireTimer('windBarTimer');
    assert.equal(shown(), false);
    assertNoPlatformWarnings(h);
  }
});

test('Roku: a video stuck after a seek starts again at that place, and says so if that soon sticks too', () => {
  const { e1, catalog } = lokiCatalog();
  const h = playing(new PlayerHarness({ entry: e1, catalog }));
  const stick = () => {
    h.position(300);
    h.key('fastforward');
    h.release('fastforward');
    h.fireTimer('pauseSeekTimer');
    h.state('buffering');
    h.fireTimer('stuckTimer');
  };
  stick();
  const stopped = h.stopTasks();
  assert.equal(stopped.length, 1);
  stopped[0].platformSet('negotiateResult', fromJson({ ok: true }));
  const again = h.negotiateTasks();
  assert.equal(again.length, 2);
  assert.equal(again[1].getField('startPositionSecs'), 315);
  h.completeNegotiation({ mode: 'direct', path: '/media/session-2', sessionId: 'session-2' });
  h.state('playing');
  h.now += 600;
  stick();
  h.stopTasks().at(-1).platformSet('negotiateResult', fromJson({ ok: true }));
  assert.equal(h.negotiateTasks().length, 3, 'a stall much later is a new one');
  h.completeNegotiation({ mode: 'direct', path: '/media/session-3', sessionId: 'session-3' });
  h.state('playing');
  stick();
  assert.equal(h.negotiateTasks().length, 3, 'not over and over');
  assert.equal(h.field('statusLabel', 'text'), "This couldn't be played.");
});
