'use strict';
// #779: "Add HEVC, its profile and level, a higher resolution, a higher bitrate
// limit and HDR only when the device and the connected display support them."
//
// The modes are the 3840x2160 values Roku documents for
// ifDeviceInfo.GetVideoMode(). Only the platform answers are simulated; the
// profile is read from the /play request PlaybackTask.bs sends.
const test = require('node:test');
const assert = require('node:assert/strict');
const { Interpreter, AA, Node, fromJson } = require('../../../clients/tv-roku/tests/brs_eval');

function maxSizeSent(videoMode) {
  const interp = new Interpreter();
  for (const file of ['source/Http.bs', 'source/Capability.bs', 'components/tasks/PlaybackTask.bs']) {
    interp.loadFile(file);
  }
  let size;
  interp.defineNative('Swarm.Http.PostJson', (url, payload) => {
    const sent = payload.get('capabilities');
    size = `${sent.get('max_width')}x${sent.get('max_height')}`;
    return fromJson({ ok: false, status: 429 });
  });
  interp.objectFactory = () => ({
    brsMethods: {
      candecodevideo: () => fromJson({ result: true }),
      getvideomode: () => videoMode,
      getdisplayproperties: () => fromJson({ Hdr10: true }),
    },
  });
  const global = new AA();
  const m = new AA();
  m.set('global', {
    brsMethods: {
      hasfield: (name) => global.has(name),
      addfields: (fields) => fields.keys().forEach((key) => global.set(key, fields.get(key))),
    },
    brsField: (key) => global.get(key),
  });
  const task = new Node(interp, 'PlaybackTask');
  for (const [key, value] of Object.entries({
    baseUrl: 'http://s', authToken: 't', entryKey: 'film', mediaKind: '', preview: false, h264Only: false,
  })) {
    task.fields.set(key, value);
  }
  m.set('top', task);
  interp.callByName('doRun', [], m);
  return size;
}

test('a 4K HEVC Roku on a 4K screen asks for 4K in every documented 4K video mode', () => {
  assert.equal(maxSizeSent('1080p'), '1920x1080', 'control: 1080p screen');
  const modes = [
    '2160p24', '2160p25', '2160p30', '2160p30Dv', '2160p50', '2160p60', '2160p60Dv',
    '2160p24b10', '2160p25b10', '2160p30b10', '2160p50b10', '2160p60b10',
  ];
  const limited = modes.filter((mode) => maxSizeSent(mode) !== '3840x2160');
  assert.deepEqual(limited, [], 'these 4K modes were limited to 1080p');
});
