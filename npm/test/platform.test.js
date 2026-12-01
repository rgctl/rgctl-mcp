'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const { platformInfo, TARGETS, isMusl } = require('../lib/platform');
const pkg = require('../package.json');

test('maps the current platform to an npm package and target triple', () => {
  const info = platformInfo();
  assert.match(info.packageName, /^@rgctl\/mcp-/);
  assert.ok(info.target.length > 0);
  assert.ok(info.key.length > 0);
  assert.ok(info.archive === 'tar.gz' || info.archive === 'zip');
  assert.equal(typeof isMusl(), 'boolean');
});

test('every target has a package, archive format, triple, and matching optionalDependency', () => {
  assert.equal(Object.keys(TARGETS).length, 8);
  for (const [key, info] of Object.entries(TARGETS)) {
    assert.match(info.packageName, /^@rgctl\/mcp-/);
    assert.ok(info.target.includes('-'), key);
    assert.ok(info.archive === 'tar.gz' || info.archive === 'zip', key);
    assert.equal(
      pkg.optionalDependencies[info.packageName],
      pkg.version,
      `missing or mismatched optionalDependency for ${info.packageName}`
    );
  }
});
