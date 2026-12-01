'use strict';

const { execFileSync } = require('node:child_process');
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { resolveBinary } = require('../lib/resolve');
const {
  downloadUrl,
  sha256,
  linkStable,
  isStableCurrent,
  installBinary,
} = require('../lib/install');
const { stablePath, versionBinDir, versionBinPath } = require('../lib/paths');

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
  try {
    await assert.rejects(() => resolveBinary(), /does not exist/);
  } finally {
    if (previous === undefined) delete process.env.RGCTL_MCP_BINARY;
    else process.env.RGCTL_MCP_BINARY = previous;
  }
});

test('download URLs are versioned archives by target', () => {
  const linux = downloadUrl('1.2.3', 'x86_64-unknown-linux-gnu', 'tar.gz');
  assert.match(linux, /v1\.2\.3/);
  assert.match(linux, /rgctl-mcp-1\.2\.3-x86_64-unknown-linux-gnu\.tar\.gz$/);

  const win = downloadUrl('1.2.3', 'x86_64-pc-windows-msvc', 'zip');
  assert.match(win, /rgctl-mcp-1\.2\.3-x86_64-pc-windows-msvc\.zip$/);
});

test('sha256 is stable', () => {
  assert.equal(
    sha256(Buffer.from('rgctl')),
    '41dd30abd1c93a9dbd3ce667bc6041a45e55e44b735d921f78feba752070dc90'
  );
});

test('linkStable atomically swaps versions and tracks current version', async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'rgctl-mcp-npm-test-'));
  const prevDataDir = process.env.RGCTL_MCP_DATA_DIR;
  process.env.RGCTL_MCP_DATA_DIR = tmp;
  try {
    fs.mkdirSync(versionBinDir('0.0.9'), { recursive: true });
    fs.writeFileSync(versionBinPath('0.0.9'), 'old-binary');
    linkStable('0.0.9');
    assert.ok(isStableCurrent('0.0.9'));
    assert.ok(!isStableCurrent('0.1.0'));

    const fakeSource = path.join(tmp, 'source-bin');
    fs.writeFileSync(fakeSource, 'new-binary-content');
    const installed = await installBinary({ sourceBinary: fakeSource });
    assert.equal(installed, stablePath());
    assert.ok(isStableCurrent(require('../package.json').version));
    assert.equal(fs.readFileSync(stablePath(), 'utf8'), 'new-binary-content');
  } finally {
    if (prevDataDir === undefined) delete process.env.RGCTL_MCP_DATA_DIR;
    else process.env.RGCTL_MCP_DATA_DIR = prevDataDir;
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('build-npm-platform-pkgs.mjs generates platform packages and checksums', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'rgctl-mcp-build-pkgs-'));
  try {
    const version = require('../package.json').version;
    const dist = path.join(tmp, 'dist');
    const out = path.join(tmp, 'npm-dist');
    const checksums = path.join(tmp, 'checksums.json');
    const target = 'x86_64-unknown-linux-gnu';

    fs.mkdirSync(path.join(dist, 'binaries', target), { recursive: true });
    fs.writeFileSync(path.join(dist, `rgctl-mcp-${version}-${target}.tar.gz`), 'fake-archive');
    fs.writeFileSync(path.join(dist, 'binaries', target, 'rgctl-mcp'), 'fake-bin');

    const script = path.resolve(__dirname, '..', '..', 'scripts', 'build-npm-platform-pkgs.mjs');
    execFileSync(process.execPath, [script, '--dist', dist, '--out', out, '--checksums', checksums], {
      stdio: 'pipe',
    });

    const sums = JSON.parse(fs.readFileSync(checksums, 'utf8'));
    assert.equal(sums[target], sha256(Buffer.from('fake-archive')));

    const pkgJson = JSON.parse(
      fs.readFileSync(path.join(out, 'linux-x64-gnu', 'package.json'), 'utf8')
    );
    assert.equal(pkgJson.name, '@rgctl/mcp-linux-x64-gnu');
    assert.equal(pkgJson.version, version);
    assert.equal(pkgJson.license, 'MIT');

    const exportedBin = require(path.join(out, 'linux-x64-gnu'));
    assert.equal(fs.readFileSync(exportedBin, 'utf8'), 'fake-bin');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
