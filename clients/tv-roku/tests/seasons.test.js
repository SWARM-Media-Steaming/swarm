'use strict';
// Issue #777: executes the real SeasonsScreen.bs and Registry.bs through
// brs_eval.js. Only the SceneGraph nodes and the registry store are stubbed.

const test = require('node:test');
const assert = require('node:assert/strict');
const { Interpreter, AA, Node, fromJson } = require('./brs_eval');
const { buildChildren } = require('./player_harness');

const DEFAULTS = {
  Group: { visible: true },
  Rectangle: { visible: true },
  Label: { visible: true, text: '' },
  LandscapeTile: { entryUrl: '' },
  PosterTile: { entryUrl: '' },
  SwarmButton: { text: '', isFocused: false },
};

function load(history, files) {
  const interp = new Interpreter();
  const reads = { count: 0 };
  const registry = { swarm_watch: { entries: JSON.stringify(history) } };
  interp.registrySection = (name) => ({
    brsMethods: {
      exists: (key) => Boolean(registry[name] && key in registry[name]),
      read: (key) => {
        if (name === 'swarm_watch') reads.count += 1;
        return registry[name][key];
      },
    },
  });
  interp.defineNative('Swarm.Theme.RoundedBox', () => interp.nodeFactory('Poster'));
  for (const file of files) interp.loadFile(file);
  return { interp, reads };
}

function openShow(episodes, { history = {}, focusEpisodeFingerprint } = {}) {
  const { interp, reads } = load(history, [
    'source/Theme.bs',
    'source/Http.bs',
    'source/Artwork.bs',
    'source/CatalogGrouping.bs',
    'source/Registry.bs',
    'components/screens/SeasonsScreen.bs',
  ]);
  const m = new AA();
  const pushed = [];
  interp.nodeFactory = (type) => {
    const node = new Node(interp, type);
    for (const [k, v] of Object.entries(DEFAULTS[type] || {})) node.fields.set(k, v);
    return node;
  };
  interp.onCallFunc = (node, name, args) => {
    if (name === 'pushScreen') pushed.push(args[0].get('data'));
    return null;
  };
  const appState = interp.nodeFactory('AppState');
  appState.fields.set('serverBaseUrl', 'http://127.0.0.1:9');
  appState.fields.set('authToken', 'test-token');
  const top = new Node(interp, 'SeasonsScreen');
  buildChildren(interp, top, 'SeasonsScreen');
  m.set('top', top);
  interp.callByName('init', [], m);
  top.fields.set('appState', appState);
  const data = { show: { title: 'Long Show', episodes } };
  if (focusEpisodeFingerprint) data.focusEpisodeFingerprint = focusEpisodeFingerprint;
  top.fields.set('screenData', fromJson(data));
  interp.callByName('onScreenDataSet', [], m);

  const list = top.findNode('episodeList');
  const key = (name) => interp.callByName('onKeyEvent', [name, true], m);
  const rows = () => list.children.filter((row) => row.children.some((c) => c.type === 'LandscapeTile'));
  // Rows whose focus ring (their first child) is showing.
  const focused = () => rows().filter((row) => row.children[0].getField('visible') === true);
  const titles = (row) => row.children.filter((c) => c.type === 'Label').map((c) => c.getField('text'));
  // OK on the focused row, returning what was sent to the player.
  const play = () => {
    key('OK');
    const sent = pushed[pushed.length - 1];
    return { fingerprint: sent.get('entry').get('fingerprint'), resume: sent.get('resumePositionSecs') };
  };
  return { interp, reads, list, key, rows, focused, titles, play };
}

function longShow(seasons, perSeason) {
  const episodes = [];
  for (let season = 1; season <= seasons; season++) {
    for (let number = 1; number <= perSeason; number++) {
      episodes.push({
        fingerprint: `s${season}e${number}`,
        kind: 'episode',
        title: `S${season}E${number}`,
        show_title: 'Long Show',
        season,
        episode: number,
        duration_secs: 1000,
        entry_key: `k${season}-${number}`,
        artwork_etag: 'a',
      });
    }
  }
  return episodes;
}

function saved(positionSecs, updatedAt, extra = {}) {
  return { positionSecs, durationSecs: 1000, watched: false, updatedAt, showTitle: null, season: null, episode: null, ...extra };
}

const identity = { showTitle: 'long show', season: 1, episode: 2 };

test('the history lookup matches the fingerprint first, then the newest entry for the episode', () => {
  const cases = [
    { label: 'fingerprint wins over a newer identity match', history: { fp: saved(10, 1), old: saved(20, 9, identity) }, expect: 10 },
    { label: 'show, season and episode', history: { old: saved(20, 1, identity) }, expect: 20 },
    { label: 'newer of two, listed first', history: { a: saved(30, 9, identity), b: saved(40, 2, identity) }, expect: 30 },
    { label: 'newer of two, listed last', history: { a: saved(30, 2, identity), b: saved(40, 9, identity) }, expect: 40 },
    { label: 'finished is still returned', history: { fp: saved(990, 1, { watched: true }) }, expect: 990 },
    { label: 'no match', history: { other: saved(50, 1, { ...identity, episode: 3 }) }, expect: null },
  ];
  for (const { label, history, expect } of cases) {
    const { interp } = load(history, ['source/Registry.bs']);
    const args = ['fp', ' Long Show ', 1, 2];
    const lookup = interp.callByName('Swarm.Registry.WatchLookup', [], new AA());
    for (const found of [
      interp.callByName('Swarm.Registry.FindWatchState', [lookup, ...args], new AA()),
      // Single lookups elsewhere in the app must agree with the indexed one.
      interp.callByName('Swarm.Registry.GetWatchState', args, new AA()),
    ]) {
      assert.equal(found === null ? null : found.get('positionSecs'), expect, label);
    }
  }
});

test('a long show reads the history once and only builds rows near the screen', () => {
  const short = openShow(longShow(1, 3));
  const long = openShow(longShow(10, 40));
  assert.equal(short.reads.count, 1);
  assert.equal(long.reads.count, 1);

  long.key('right');
  const reached = [];
  let mostRows = 0;
  for (let i = 0; i < 400; i++) {
    assert.equal(long.focused().length, 1, `one highlighted row at episode ${i}`);
    mostRows = Math.max(mostRows, long.list.children.length);
    if (i === 0 || i === 199 || i === 399) reached.push(long.play().fingerprint);
    long.key('down');
  }
  assert.deepEqual(reached, ['s1e1', 's5e40', 's10e40']);
  assert.ok(mostRows <= 10, `built ${mostRows} rows at once`);
  // Scrolling back recreates the rows that were dropped, with one highlight.
  for (let i = 0; i < 399; i++) long.key('up');
  assert.equal(long.focused().length, 1);
  assert.equal(long.play().fingerprint, 's1e1');
  long.key('left');
  assert.equal(long.focused().length, 0);
  assert.equal(long.reads.count, 1);
  assert.deepEqual(long.interp.warnings, []);
});

test('saved progress drives the starting episode, its progress bar, Resume and the return from the player', () => {
  const episodes = longShow(5, 40);
  const history = { s3e7: saved(250, 5), recoded: saved(500, 4, { ...identity, season: 2, episode: 1 }) };
  const barWidths = (row) => row.children.filter((c) => c.type === 'Rectangle' && c.getField('height') === 4).map((c) => c.getField('width'));

  const opened = openShow(episodes, { history });
  opened.key('right');
  // Opens on the season holding the newest unfinished episode.
  assert.equal(opened.play().fingerprint, 's3e1');
  for (let i = 0; i < 6; i++) opened.key('down');
  assert.deepEqual(opened.play(), { fingerprint: 's3e7', resume: 250 });
  assert.deepEqual(barWidths(opened.focused()[0]), [277, 0.25 * 277]);

  const returned = openShow(episodes, { history, focusEpisodeFingerprint: 's2e1' });
  assert.equal(returned.focused().length, 1);
  assert.ok(returned.titles(returned.focused()[0]).includes('S2E1'));
  assert.deepEqual(returned.play(), { fingerprint: 's2e1', resume: 500 });
});
