/**
 * Map the current Node platform to an npm platform package and a release target.
 */
'use strict';

const TARGETS = {
  'linux-x64-gnu': {
    packageName: '@rgctl/mcp-linux-x64-gnu',
    target: 'x86_64-unknown-linux-gnu',
    archive: 'tar.gz',
    os: 'linux',
    cpu: 'x64',
    libc: 'glibc',
  },
  'linux-arm64-gnu': {
    packageName: '@rgctl/mcp-linux-arm64-gnu',
    target: 'aarch64-unknown-linux-gnu',
    archive: 'tar.gz',
    os: 'linux',
    cpu: 'arm64',
    libc: 'glibc',
  },
  'linux-x64-musl': {
    packageName: '@rgctl/mcp-linux-x64-musl',
    target: 'x86_64-unknown-linux-musl',
    archive: 'tar.gz',
    os: 'linux',
    cpu: 'x64',
    libc: 'musl',
  },
  'linux-arm64-musl': {
    packageName: '@rgctl/mcp-linux-arm64-musl',
    target: 'aarch64-unknown-linux-musl',
    archive: 'tar.gz',
    os: 'linux',
    cpu: 'arm64',
    libc: 'musl',
  },
  'darwin-x64': {
    packageName: '@rgctl/mcp-darwin-x64',
    target: 'x86_64-apple-darwin',
    archive: 'tar.gz',
    os: 'darwin',
    cpu: 'x64',
  },
  'darwin-arm64': {
    packageName: '@rgctl/mcp-darwin-arm64',
    target: 'aarch64-apple-darwin',
    archive: 'tar.gz',
    os: 'darwin',
    cpu: 'arm64',
  },
  'win32-x64': {
    packageName: '@rgctl/mcp-win32-x64-msvc',
    target: 'x86_64-pc-windows-msvc',
    archive: 'zip',
    os: 'win32',
    cpu: 'x64',
  },
  'win32-arm64': {
    packageName: '@rgctl/mcp-win32-arm64-msvc',
    target: 'aarch64-pc-windows-msvc',
    archive: 'zip',
    os: 'win32',
    cpu: 'arm64',
  },
};

function isMusl() {
  if (process.platform !== 'linux') return false;
  try {
    const report = process.report?.getReport?.();
    return !report?.header?.glibcVersionRuntime;
  } catch {
    return false;
  }
}

function unsupportedError(label) {
  return new Error(
    `unsupported platform ${label}; build from source: cargo install --git https://github.com/rgctl/rgctl-mcp`
  );
}

function platformInfo() {
  const platform = process.platform;
  const arch = process.arch;

  if (platform === 'linux') {
    const libc = isMusl() ? 'musl' : 'gnu';
    const key = `linux-${arch}-${libc}`;
    const info = TARGETS[key];
    if (!info) throw unsupportedError(`${platform}-${arch} (${libc})`);
    return { ...info, key, executable: 'rgctl-mcp' };
  }

  if (platform === 'darwin') {
    const key = `darwin-${arch}`;
    const info = TARGETS[key];
    if (!info) throw unsupportedError(`${platform}-${arch}`);
    return { ...info, key, executable: 'rgctl-mcp' };
  }

  if (platform === 'win32') {
    const key = `win32-${arch}`;
    const info = TARGETS[key];
    if (!info) throw unsupportedError(`${platform}-${arch}`);
    return { ...info, key, executable: 'rgctl-mcp.exe' };
  }

  throw unsupportedError(`${platform}-${arch}`);
}

module.exports = { platformInfo, TARGETS, isMusl };
