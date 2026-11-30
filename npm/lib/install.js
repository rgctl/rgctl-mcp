'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const { platformInfo } = require('./platform');
const {
  stablePath,
  versionBinDir,
  versionBinPath,
} = require('./paths');

function exists(file) {
  try {
    return fs.statSync(file).isFile();
  } catch {
    return false;
  }
}

function sha256(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex');
}

function expectedChecksum(target) {
  try {
    const sums = require('../checksums.json');
    return sums[target] || null;
  } catch {
    return null;
  }
}

function verify(buffer, target) {
  const expected = expectedChecksum(target);
  if (!expected) {
    if (process.env.RGCTL_MCP_ALLOW_UNVERIFIED === '1') {
      process.stderr.write(
        'rgctl-mcp: warning: no checksum for this platform; downloading unverified binary\n'
      );
      return;
    }
    throw new Error(
      `no checksum published for ${target}; refusing to install an unverified binary ` +
        '(set RGCTL_MCP_ALLOW_UNVERIFIED=1 to override)'
    );
  }
  const actual = sha256(buffer);
  if (actual !== expected) {
    throw new Error(
      `checksum mismatch for ${target}: expected ${expected}, got ${actual}`
    );
  }
}

function downloadUrl(version, target) {
  const base = (
    process.env.RGCTL_MCP_DOWNLOAD_BASE ||
    `https://github.com/rgctl/rgctl-mcp/releases/download/v${version}`
  ).replace(/\/+$/, '');
  return `${base}/rgctl-mcp-${version}-${target}`;
}

async function download(version, target) {
  const url = downloadUrl(version, target);
  process.stderr.write(`rgctl-mcp: downloading ${url}\n`);
  const response = await fetch(url, { redirect: 'follow' });
  if (!response.ok) {
    throw new Error(`download failed (${response.status} ${response.statusText}) from ${url}`);
  }
  const buffer = Buffer.from(await response.arrayBuffer());
  verify(buffer, target);
  return buffer;
}

async function installBinary({ sourceBinary } = {}) {
  const version = require('../package.json').version;
  const { target } = platformInfo();
  const destination = versionBinPath(version);

  if (!exists(destination)) {
    fs.mkdirSync(versionBinDir(version), { recursive: true });
    const temporary = `${destination}.tmp-${process.pid}`;

    if (sourceBinary) {
      fs.copyFileSync(sourceBinary, temporary);
    } else {
      const buffer = await download(version, target);
      fs.writeFileSync(temporary, buffer);
    }

    if (process.platform !== 'win32') {
      fs.chmodSync(temporary, 0o755);
    }
    fs.renameSync(temporary, destination);
  }

  linkStable(version);
  return stablePath();
}

function linkStable(version) {
  const stable = stablePath();
  fs.mkdirSync(path.dirname(stable), { recursive: true });
  fs.rmSync(stable, { force: true });

  if (process.platform === 'win32') {
    fs.copyFileSync(versionBinPath(version), stable);
    return;
  }

  const relative = path.relative(path.dirname(stable), versionBinPath(version));
  const temporary = `${stable}.tmp-${process.pid}`;
  fs.symlinkSync(relative, temporary);
  fs.renameSync(temporary, stable);
}

module.exports = { installBinary, downloadUrl, verify, sha256 };
