'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { Interpreter, AA, Node, fromJson } = require('../../../clients/tv-roku/tests/brs_eval');

test('an unclear display HDR answer leaves HDR out of the playback request', () => {
  const interp = new Interpreter();
  for (const file of ['source/Http.bs', 'source/Capability.bs', 'components/tasks/PlaybackTask.bs']) {
    interp.loadFile(file);
  }
  let hdr;
  interp.defineNative('Swarm.Http.PostJson', (url, payload) => {
    hdr = payload.get('capabilities').get('hdr');
    return fromJson({ ok: false, status: 429 });
  });
  for (const [label, answer] of [['missing', {}], ['unclear', { Hdr10: 'unknown' }]]) {
    const global = new AA();
    const m = new AA();
    m.set('global', {
      brsMethods: {
        hasfield: name => global.has(name),
        addfields: fields => fields.keys().forEach(key => global.set(key, fields.get(key))),
      },
      brsField: key => global.get(key),
    });
    interp.objectFactory = () => ({
      brsMethods: {
        candecodevideo: () => fromJson({ result: true }),
        getvideomode: () => '2160p60',
        getdisplayproperties: () => fromJson(answer),
      },
    });
    const task = new Node(interp, 'PlaybackTask');
    task.fields.set('baseUrl', 'http://s');
    task.fields.set('entryKey', 'film');
    task.fields.set('mediaKind', '');
    task.fields.set('preview', false);
    task.fields.set('h264Only', false);
    m.set('top', task);
    hdr = undefined;
    interp.callByName('doRun', [], m);
    assert.equal(hdr, false, label);
  }
});
