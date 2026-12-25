'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const { setImmediate } = require('node:timers/promises');
const { runInContext } = require('node:vm');
// jsdom belongs to apps/server/ui/test, which a fresh checkout has not installed
// yet. Suites can start at the same moment, and `npm ci` run twice in one folder
// corrupts it, so install into a private folder and rename the finished set into
// place. The suites with this block must keep it the same.
function loadJsdom() {
  const fs = require('node:fs');
  const path = require('node:path');
  const uiTests = path.resolve(__dirname, '../../apps/server/ui/test');
  const modules = path.join(uiTests, 'node_modules');
  const installed = () => fs.existsSync(path.join(modules, 'jsdom/package.json'));
  if (!installed()) {
    // Ignored by git through the `node_modules/` rule, even if a run is killed.
    const parent = path.join(uiTests, 'node_modules.install/node_modules');
    fs.mkdirSync(parent, { recursive: true });
    const staging = fs.mkdtempSync(parent + path.sep);
    try {
      for (const file of ['package.json', 'package-lock.json']) {
        fs.copyFileSync(path.join(uiTests, file), path.join(staging, file));
      }
      require('node:child_process').execFileSync('npm', ['ci', '--no-audit', '--no-fund'],
        { cwd: staging, stdio: 'inherit' });
      try {
        fs.renameSync(path.join(staging, 'node_modules'), modules);
      } catch (error) {
        // Another suite finished first; its set is the same locked one.
        if (!['EEXIST', 'ENOTEMPTY'].includes(error.code) || !installed()) throw error;
      }
    } finally {
      fs.rmSync(staging, { recursive: true, force: true });
    }
  }
  return require(path.join(modules, 'jsdom'));
}
const { JSDOM } = loadJsdom();

const ui = path.resolve(__dirname, '../../apps/server/ui');
const enabledStatus = { phase: 'analyzing', message: 'Finding end credits in Fixture Episode', analyzing: 1 };
const disabledStatus = { phase: 'disabled', message: 'Disabled — progress preserved', queued: 1 };

function settingsHarness(t, initiallyEnabled) {
  const dom = new JSDOM(fs.readFileSync(path.join(ui, 'index.html'), 'utf8'), {
    runScripts: 'outside-only',
    pretendToBeVisual: true,
  });
  const { window } = dom;
  t.after(() => window.close());

  let enabled = initiallyEnabled;
  const heldReplies = new Map();
  const intervals = [];
  window.listen = async () => {};
  window.showToast = () => {};
  window.IntersectionObserver = class { observe() {} };
  window.invoke = async (command, args) => {
    let snapshot;
    switch (command) {
      case 'get_settings':
        snapshot = { local_credits_detection_enabled: enabled };
        break;
      case 'get_credits_detection_status':
        snapshot = enabled ? enabledStatus : disabledStatus;
        break;
      case 'set_local_credits_detection_enabled':
        enabled = args.enabled;
        return;
      default:
        throw new Error(`Unexpected command: ${command}`);
    }
    const held = heldReplies.get(command);
    if (held) {
      heldReplies.delete(command);
      await held;
    }
    return snapshot;
  };

  const context = dom.getInternalVMContext();
  runInContext(fs.readFileSync(path.join(ui, 'details.js'), 'utf8'), context, { filename: 'details.js' });
  window.setInterval = (callback) => intervals.push(callback);
  runInContext(fs.readFileSync(path.join(ui, 'media.js'), 'utf8'), context, { filename: 'media.js' });

  window.document.getElementById('dashView').classList.remove('d-none');
  window.document.getElementById('tabPanel-media').classList.replace('active', 'd-none');
  window.document.getElementById('tabPanel-settings').classList.replace('d-none', 'active');

  return {
    checkbox: window.document.getElementById('localCreditsDetectionEnabledCheck'),
    status: window.document.getElementById('localCreditsDetectionSettingStatus'),
    isEnabled: () => enabled,
    refresh: () => window.refreshCreditsDetectionSetting(),
    poll: () => Promise.all(intervals.map((callback) => callback())),
    holdNextReply(command) {
      let release;
      heldReplies.set(command, new Promise((resolve) => { release = resolve; }));
      return { release, wasRequested: () => !heldReplies.has(command) };
    },
  };
}

// Issue #562: "Status line mirrors Whisper: `Disabled — progress preserved` vs live phase/message (`Analyzing…`, `Paused while streaming/scanning`, `Credits markers are up to date.`)."
for (const initiallyEnabled of [true, false]) {
  test(`an older credits poll cannot undo the displayed status after ${initiallyEnabled ? 'pausing' : 'resuming'}`, async (t) => {
    const ui = settingsHarness(t, initiallyEnabled);
    await ui.refresh();
    assert.equal(ui.checkbox.checked, initiallyEnabled);
    assert.equal(ui.checkbox.disabled, false);
    assert.equal(ui.status.textContent, (initiallyEnabled ? enabledStatus : disabledStatus).message);

    const olderStatus = ui.holdNextReply('get_credits_detection_status');
    const poll = ui.poll();
    await setImmediate();
    assert.ok(olderStatus.wasRequested(), 'the Settings poll should request credits status before the click');
    ui.checkbox.click();
    await setImmediate();
    assert.equal(ui.isEnabled(), !initiallyEnabled, 'the backend accepted the new preference');
    olderStatus.release();
    await poll;
    await setImmediate();

    assert.equal(ui.checkbox.checked, ui.isEnabled());
    assert.equal(ui.status.textContent, (ui.isEnabled() ? enabledStatus : disabledStatus).message);
  });
}

// Issue #562: "Settings page has an end-credits enable toggle with status text."
test('an older Settings load cannot turn the checkbox back on after disabling detection', async (t) => {
  const ui = settingsHarness(t, true);
  await ui.refresh();
  assert.equal(ui.checkbox.checked, true);
  const olderSettings = ui.holdNextReply('get_settings');
  const revisit = ui.refresh();
  await setImmediate();
  assert.ok(olderSettings.wasRequested());
  if (ui.checkbox.disabled) {
    olderSettings.release();
    await revisit;
  }

  ui.checkbox.click();
  await setImmediate();
  assert.equal(ui.isEnabled(), false, 'the backend accepted the new preference');
  assert.equal(ui.checkbox.checked, false);

  olderSettings.release();
  await revisit;
  assert.equal(ui.status.textContent, disabledStatus.message);
  assert.equal(ui.checkbox.checked, false, 'the checkbox should still reflect the saved disabled preference');
});
