'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

const { resolveBinary } = require('../lib/resolve');
const { downloadUrl, sha256 } = require('../lib/install');

test('RGCTL_MCP_BINARY wins when it exists', async () => {
  const previous = process.env.RGCTL_MCP_BINARY;
  process.env.RGCTL_MCP_BINARY = process.execPath;
  try {
    const binary = await resolveBinary();
    assert.equal(binary, process.execPath);
  } finally {
    if (previous === undefined) delete process.env.RGCTL_MCP_BINARY;
    else process.env.RGCTL_MCP_BINARY = previous;
  }
});

test('RGCTL_MCP_BINARY must exist', async () => {
  const previous = process.env.RGCTL_MCP_BINARY;
  process.env.RGCTL_MCP_BINARY = path.join(process.cwd(), 'definitely-not-here');
  await assert.rejects(() => resolveBinary(), /does not exist/);
  if (previous === undefined) delete process.env.RGCTL_MCP_BINARY;
  else process.env.RGCTL_MCP_BINARY = previous;
});

test('download URLs are versioned by target', () => {
  const url = downloadUrl('1.2.3', 'x86_64-unknown-linux-gnu');
  assert.match(url, /v1\.2\.3/);
  assert.match(url, /rgctl-mcp-1\.2\.3-x86_64-unknown-linux-gnu$/);
});

test('sha256 is stable', () => {
  assert.equal(
    sha256(Buffer.from('rgctl')),
    '41dd30abd1c93a9dbd3ce667bc6041a45e55e44b735d921f78feba752070dc90'
  );
});
