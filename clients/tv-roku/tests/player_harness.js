'use strict';
// Drives the real clients/tv-roku PlayerScreen.bs (plus SkipSegments.bs and
// CatalogGrouping.bs) through brs_eval.js. The node tree comes from the real
// PlayerScreen.xml, so a missing id or an undeclared field fails the run.
// Only the platform is simulated: Video position/state events, Timer fires,
// PlaybackTask results, AppState.callFunc, and the registry.

const fs = require('fs');
const path = require('path');
const { Interpreter, AA, Node, fromJson, ROKU } = require('./brs_eval');

const PLAYER_FILES = [
  'source/Http.bs',
  'source/SkipSegments.bs',
  'source/CatalogGrouping.bs',
  'source/Artwork.bs',
  'source/CatalogCards.bs',
  'components/app/MediaLibrary.bs',
  'components/screens/PlayerScreen.bs',
];

function parseAttributes(text) {
  const attrs = {};
  const re = /([A-Za-z_][\w]*)\s*=\s*"([^"]*)"/g;
  let match;
  while ((match = re.exec(text))) attrs[match[1]] = match[2];
  return attrs;
}

function attributeValue(type, raw) {
  switch (type) {
    case 'boolean':
      return raw === 'true';
    case 'float':
    case 'integer':
      return Number(raw);
    case 'array':
      return JSON.parse(raw);
    default:
      return raw;
  }
}

const DEFAULTS = {
  PlaybackTask: { cancelRequested: false, reconnecting: false },
  Group: { visible: true },
  Rectangle: { visible: true },
  Label: { visible: true, text: '' },
  Video: { visible: true, state: 'none', position: 0, control: 'none', availableAudioTracks: [], availableSubtitleTracks: [] },
  Timer: { control: 'none', repeat: false, duration: 1 },
  SwarmButton: { visible: true, text: '', buttonWidth: 220, buttonHeight: 50, isFocused: false, isPressed: false, isEnabled: true },
};

// The node tree of a screen or widget, from its real XML.
function buildChildren(interp, top, screen, folder = 'screens') {
  const xml = fs.readFileSync(path.join(ROKU, `src/components/${folder}/${screen}.xml`), 'utf8');

  const body = xml.slice(xml.indexOf('<children>') + '<children>'.length, xml.indexOf('</children>'));
  const stack = [top];
  const re = /<(\/?)([A-Za-z]+)([^>]*?)(\/?)>/g;
  let match;
  while ((match = re.exec(body))) {
    const [, closing, type, attrText, selfClosing] = match;
    if (closing) {
      stack.pop();
      continue;
    }
    const node = interp.nodeFactory(type);
    for (const [name, raw] of Object.entries(parseAttributes(attrText))) {
      const fieldType = node.fieldType(name);
      if (fieldType === undefined) throw new Error(`${screen}.xml sets undeclared ${type}.${name}`);
      node.fields.set(name, attributeValue(fieldType, raw));
    }
    stack[stack.length - 1].children.push(node);
    if (!selfClosing) stack.push(node);
  }
}

class PlayerHarness {
  constructor({ entry, catalog, resumePositionSecs, watchState }) {
    this.entryJson = entry;
    this.catalogJson = catalog;
    this.resumePositionSecs = resumePositionSecs;
    this.watchState = watchState || {};
    this.now = 1_000_000;
    this.appStateCalls = [];
    this.tasks = [];
    this.savedPositions = [];
    this.libraryCalls = [];
  }

  start() {
    const interp = new Interpreter();
    this.interp = interp;
    interp.invokeHandler = (handler) => interp.callByName(handler, [], this.m);
    interp.nodeFactory = (type) => {
      const node = new Node(interp, type);
      for (const [k, v] of Object.entries(DEFAULTS[type] || {})) node.fields.set(k, v);
      if (type === 'PlaybackTask') this.tasks.push(node);
      return node;
    };
    interp.onCallFunc = (node, name, args) => {
      // MediaLibrary's functions run for real, with its own `m`.
      if (node.type === 'MediaLibrary') {
        const answer = interp.callByName(name, args, this.libraryM);
        this.libraryCalls.push({ name, answer });
        return answer;
      }
      this.appStateCalls.push({ node: node.type, name, args });
      return null;
    };
    interp.defineNative('Swarm.Registry.NowSeconds', () => this.now);
    interp.defineNative('Swarm.Registry.SetWatchState', (fingerprint, positionSecs, durationSecs) => {
      this.savedPositions.push({ fingerprint, positionSecs, durationSecs });
      return null;
    });
    interp.defineNative('Swarm.Registry.GetWatchState', (fingerprint) => {
      const saved = this.watchState[fingerprint];
      return saved ? fromJson(saved) : null;
    });
    // Rounded corners are a cosmetic platform effect.
    interp.defineNative('Swarm.Theme.ShapeEffect', () => null);
    interp.defineNative('Swarm.Theme.RoundCorners', () => null);
    for (const file of PLAYER_FILES) interp.loadFile(file);
    interp.defineNative('Swarm.Http.ShowPicture', (poster, url) => {
      poster.setField('uri', url);
      return null;
    });

    this.appState = interp.nodeFactory('AppState');
    this.appState.fields.set('serverBaseUrl', 'http://127.0.0.1:9');
    this.appState.fields.set('authToken', 'test-token');
    const entries = this.catalogJson.map(fromJson);
    const bundle = new AA();
    bundle.set('entries', entries);
    bundle.set('showGroups', interp.callByName('Swarm.CatalogGrouping.Shows', [entries], new AA()));
    this.libraryM = new AA();
    this.libraryM.set('bundle', bundle);
    this.appState.fields.set('mediaLibrary', interp.nodeFactory('MediaLibrary'));

    this.top = new Node(interp, 'PlayerScreen');
    this.buildChildren(this.top);
    const screenData = new AA();
    screenData.set('entry', fromJson(this.entryJson));
    if (this.resumePositionSecs !== undefined) screenData.set('resumePositionSecs', this.resumePositionSecs);

    // Same order as a real Roku: init() runs first, then the screen's fields
    // are assigned and their XML onChange handlers fire.
    this.m = new AA();
    this.m.set('top', this.top);
    interp.callByName('init', [], this.m);
    this.top.fields.set('appState', this.appState);
    interp.callByName('onAppStateSet', [], this.m);
    this.top.fields.set('screenData', screenData);
    interp.callByName('onScreenDataSet', [], this.m);
    this.video = this.node('video');
    return this;
  }

  buildChildren(top) {
    buildChildren(this.interp, top, 'PlayerScreen');
  }

  node(id) {
    const found = this.top.findNode(id);
    if (!found) throw new Error(`PlayerScreen.xml has no node ${id}`);
    return found;
  }

  field(id, name) {
    return this.node(id).getField(name);
  }

  mValue(name) {
    return this.m.get(name);
  }

  negotiateTasks() {
    return this.tasks.filter((t) => t.getField('operation') === 'negotiate' && t.getField('control') === 'RUN');
  }

  stopTasks() {
    return this.tasks.filter((t) => t.getField('operation') === 'stop' && t.getField('control') === 'RUN');
  }

  completeNegotiation(result) {
    const tasks = this.negotiateTasks();
    if (!tasks.length) throw new Error('no negotiate task is running');
    tasks[tasks.length - 1].platformSet('negotiateResult', fromJson({ ok: true, errorMessage: '', subtitles: [], ...result }));
    return this;
  }

  state(value) {
    this.video.platformSet('state', value);
    return this;
  }

  position(secs) {
    this.now += 1;
    this.video.platformSet('position', secs);
    return this;
  }

  key(name) {
    return this.interp.callByName('onKeyEvent', [name, true], this.m);
  }

  release(name) {
    return this.interp.callByName('onKeyEvent', [name, false], this.m);
  }

  timerRunning(id) {
    const controls = this.node(id).written('control');
    return controls.length > 0 && controls[controls.length - 1] === 'start';
  }

  // A Timer only fires while started.
  fireTimer(id) {
    if (!this.timerRunning(id)) return false;
    this.node(id).platformSet('fire', true);
    return true;
  }

  upNextVisible() {
    return this.field('upNextGroup', 'visible') === true;
  }

  popScreenCalls() {
    return this.appStateCalls.filter((c) => c.name === 'popScreen').length;
  }

  currentEntry() {
    return this.mValue('entry');
  }

  warnings() {
    return this.interp.warnings;
  }
}

function runNextEpisode(currentJson, catalogJson) {
  const interp = new Interpreter();
  interp.loadFile('source/CatalogGrouping.bs');
  const result = interp.callByName(
    'Swarm.CatalogGrouping.NextEpisode',
    [fromJson(currentJson), catalogJson.map(fromJson)],
    new AA()
  );
  return result === null ? null : result.get('fingerprint');
}

module.exports = { PlayerHarness, runNextEpisode, buildChildren };
