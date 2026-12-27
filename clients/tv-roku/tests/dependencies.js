'use strict';
// A fresh checkout has not installed the Roku project's locked dependencies.
// Suites can start at the same moment, and `npm ci` run in the project folder
// empties node_modules under the others, so install into a private folder and
// rename the finished set into place. Every suite that needs them calls this.

const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const roku = path.resolve(__dirname, '..');

function installRokuDependencies() {
  const modules = path.join(roku, 'node_modules');
  // npm writes this last, so a half-finished install does not count.
  const installed = () => fs.existsSync(path.join(modules, '.package-lock.json'));
  if (installed()) return;
  // Ignored by git through the `node_modules/` rule, even if a run is killed.
  const parent = path.join(roku, 'node_modules.install/node_modules');
  fs.mkdirSync(parent, { recursive: true });
  const staging = fs.mkdtempSync(parent + path.sep);
  try {
    for (const file of ['package.json', 'package-lock.json']) {
      fs.copyFileSync(path.join(roku, file), path.join(staging, file));
    }
    execFileSync('npm', ['ci', '--no-audit', '--no-fund'], { cwd: staging, stdio: 'inherit' });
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

module.exports = { installRokuDependencies };
