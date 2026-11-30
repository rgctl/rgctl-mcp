'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const { platformInfo, TARGETS, isMusl } = require('../lib/platform');

test('maps the current platform to an npm package and target triple', () => {
  const info = platformInfo();
  assert.match(info.packageName, /^@rgctl\/mcp-/);
  assert.ok(info.target.length > 0);
  assert.ok(info.key.length > 0);
  assert.equal(typeof isMusl(), 'boolean');
});

test('every target has a package and a triple', () => {
  for (const [key, info] of Object.entries(TARGETS)) {
    assert.match(info.packageName, /^@rgctl\/mcp-/);
    assert.ok(info.target.includes('-'), key);
  }
});
