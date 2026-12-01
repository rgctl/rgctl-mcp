'use strict';

const { execFileSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { platformInfo } = require('./platform');
const {
  stablePath,
  versionBinDir,
  versionBinPath,
} = require('./paths');

const DOWNLOAD_TIMEOUT_MS = 60_000;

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
        'rgctl-mcp: warning: no checksum for this platform; downloading unverified archive\n'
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

function downloadUrl(version, target, archive) {
  const ext = archive || (target.includes('windows') ? 'zip' : 'tar.gz');
  const base = (
    process.env.RGCTL_MCP_DOWNLOAD_BASE ||
    `https://github.com/rgctl/rgctl-mcp/releases/download/v${version}`
  ).replace(/\/+$/, '');
  return `${base}/rgctl-mcp-${version}-${target}.${ext}`;
}

async function download(version, target, archive) {
  const url = downloadUrl(version, target, archive);
  process.stderr.write(`rgctl-mcp: downloading ${url}\n`);
  const response = await fetch(url, {
    redirect: 'follow',
    signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS),
    headers: {
      'User-Agent': `rgctl-mcp/${version}`,
    },
  });
  if (!response.ok) {
    throw new Error(`download failed (${response.status} ${response.statusText}) from ${url}`);
  }
  const buffer = Buffer.from(await response.arrayBuffer());
  verify(buffer, target);
  return buffer;
}

function extractArchive(buffer, archive, executable, destination) {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'rgctl-mcp-extract-'));
  try {
    const archivePath = path.join(tmpDir, `archive.${archive}`);
    fs.writeFileSync(archivePath, buffer);
    if (archive === 'tar.gz') {
      execFileSync('tar', ['-xzf', archivePath, '-C', tmpDir], { stdio: 'pipe' });
    } else if (archive === 'zip') {
      if (process.platform === 'win32') {
        execFileSync(
          'powershell.exe',
          [
            '-NoProfile',
            '-NonInteractive',
            '-Command',
            `Expand-Archive -LiteralPath '${archivePath.replace(/'/g, "''")}' -DestinationPath '${tmpDir.replace(/'/g, "''")}' -Force`,
          ],
          { stdio: 'pipe' }
        );
      } else {
        execFileSync('unzip', ['-qo', archivePath, '-d', tmpDir], { stdio: 'pipe' });
      }
    } else {
      throw new Error(`unsupported archive format: ${archive}`);
    }

    const extracted = findExecutable(tmpDir, executable);
    if (!extracted) {
      throw new Error(`archive did not contain ${executable}`);
    }
    fs.copyFileSync(extracted, destination);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

function findExecutable(dir, executable) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isFile() && entry.name === executable) {
      return full;
    }
    if (entry.isDirectory()) {
      const nested = findExecutable(full, executable);
      if (nested) return nested;
    }
  }
  return null;
}

function isStableCurrent(version) {
  const stable = stablePath();
  const target = versionBinPath(version);
  if (!exists(stable) || !exists(target)) return false;
  if (process.platform === 'win32') {
    try {
      return fs.statSync(stable).size === fs.statSync(target).size;
    } catch {
      return false;
    }
  }
  try {
    return fs.realpathSync(stable) === fs.realpathSync(target);
  } catch {
    return false;
  }
}

async function installBinary({ sourceBinary } = {}) {
  const version = require('../package.json').version;
  const { target, archive, executable } = platformInfo();
  const destination = versionBinPath(version);

  if (!exists(destination)) {
    fs.mkdirSync(versionBinDir(version), { recursive: true });
    const temporary = `${destination}.tmp-${process.pid}`;

    try {
      if (sourceBinary) {
        fs.copyFileSync(sourceBinary, temporary);
      } else {
        const buffer = await download(version, target, archive);
        extractArchive(buffer, archive, executable, temporary);
      }

      if (process.platform !== 'win32') {
        fs.chmodSync(temporary, 0o755);
      }
      fs.renameSync(temporary, destination);
    } catch (error) {
      fs.rmSync(temporary, { force: true });
      throw error;
    }
  }

  linkStable(version);
  return stablePath();
}

function linkStable(version) {
  const stable = stablePath();
  const target = versionBinPath(version);
  fs.mkdirSync(path.dirname(stable), { recursive: true });

  if (process.platform === 'win32') {
    const temporary = `${stable}.tmp-${process.pid}`;
    fs.copyFileSync(target, temporary);
    try {
      fs.renameSync(temporary, stable);
    } catch (error) {
      fs.rmSync(temporary, { force: true });
      throw error;
    }
    return;
  }

  // Atomic symlink swap via rename(2): never unlink `stable` first so running
  // MCP hosts never observe a missing launcher path.
  const relative = path.relative(path.dirname(stable), target);
  const temporary = `${stable}.tmp-${process.pid}`;
  fs.rmSync(temporary, { force: true });
  fs.symlinkSync(relative, temporary);
  fs.renameSync(temporary, stable);
}

module.exports = {
  installBinary,
  linkStable,
  isStableCurrent,
  downloadUrl,
  verify,
  sha256,
};
