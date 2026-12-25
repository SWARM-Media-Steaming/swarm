'use strict';

// jsdom belongs to apps/server/ui/test, which a fresh checkout has not installed
// yet. Suites can start at the same moment, and `npm ci` run twice in one folder
// corrupts it. So each installs into a private folder and renames the finished
// node_modules into place, which either happens completely or not at all.
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const uiTests = path.resolve(__dirname, '../../apps/server/ui/test');
const modules = path.join(uiTests, 'node_modules');
const jsdomDir = path.join(modules, 'jsdom');
const installed = () => fs.existsSync(path.join(jsdomDir, 'package.json'));

if (!installed()) {
  // Ignored by git through the `node_modules/` rule, even if a run is killed.
  fs.mkdirSync(modules + '.install/node_modules', { recursive: true });
  const staging = fs.mkdtempSync(modules + '.install/node_modules/');
  try {
    for (const file of ['package.json', 'package-lock.json']) {
      fs.copyFileSync(path.join(uiTests, file), path.join(staging, file));
    }
    execFileSync('npm', ['ci', '--no-audit', '--no-fund'], { cwd: staging, stdio: 'inherit' });
    try {
      fs.renameSync(path.join(staging, 'node_modules'), modules);
    } catch (error) {
      if (!['EEXIST', 'ENOTEMPTY'].includes(error.code)) throw error;
      if (!installed()) {
        // A leftover without jsdom in it: replace it.
        fs.rmSync(modules, { recursive: true, force: true });
        fs.renameSync(path.join(staging, 'node_modules'), modules);
      }
    }
  } finally {
    fs.rmSync(staging, { recursive: true, force: true });
  }
}

module.exports = require(jsdomDir);
