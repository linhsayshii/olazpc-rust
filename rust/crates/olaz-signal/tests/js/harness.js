// Loads the REAL Zalo libsignal build + the former Olaz glue into node (`tests/js/vendor/`).
// Test-only oracle (ADR-015, ADR-034): the app no longer ships these files.
// Test keys only: everything here is generated fresh in memory.
'use strict';
const fs = require('fs');
const path = require('path');

const MODULES = path.resolve(__dirname, 'vendor');

function load() {
  globalThis.window = globalThis;
  (0, eval)(fs.readFileSync(path.join(MODULES, 'libsignal-protocol.js'), 'utf8'));
  (0, eval)(fs.readFileSync(path.join(MODULES, 'zalo-e2ee.js'), 'utf8'));
  return globalThis.ZaloE2EE;
}

module.exports = { load, MODULES };
