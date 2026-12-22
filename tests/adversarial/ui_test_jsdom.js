'use strict';

// jsdom belongs to apps/server/ui/test, which a fresh checkout has not installed
// yet. Install that locked dependency set on first use.
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const uiTests = path.resolve(__dirname, '../../apps/server/ui/test');
const jsdom = path.join(uiTests, 'node_modules/jsdom');

if (!fs.existsSync(path.join(jsdom, 'package.json'))) {
  execFileSync('npm', ['ci', '--no-audit', '--no-fund'], { cwd: uiTests, stdio: 'inherit' });
}

module.exports = require(jsdom);
