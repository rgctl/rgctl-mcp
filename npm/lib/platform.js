/**
 * Map the current Node platform to an npm platform package and a release target.
 */
'use strict';

const TARGETS = {
  'linux-x64-gnu': {
    packageName: '@rgctl/mcp-linux-x64-gnu',
    target: 'x86_64-unknown-linux-gnu',
  },
  'linux-arm64-gnu': {
    packageName: '@rgctl/mcp-linux-arm64-gnu',
    target: 'aarch64-unknown-linux-gnu',
  },
  'linux-x64-musl': {
    packageName: '@rgctl/mcp-linux-x64-musl',
    target: 'x86_64-unknown-linux-musl',
  },
  'darwin-x64': {
    packageName: '@rgctl/mcp-darwin-x64',
    target: 'x86_64-apple-darwin',
  },
  'darwin-arm64': {
    packageName: '@rgctl/mcp-darwin-arm64',
    target: 'aarch64-apple-darwin',
  },
  'win32-x64': {
    packageName: '@rgctl/mcp-win32-x64-msvc',
    target: 'x86_64-pc-windows-msvc',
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

function platformInfo() {
  const platform = process.platform;
  const arch = process.arch;

  if (platform === 'linux') {
    const libc = isMusl() ? 'musl' : 'gnu';
    const key = `linux-${arch}-${libc}`;
    const info = TARGETS[key];
    if (!info) {
      throw new Error(
        `unsupported platform ${platform}-${arch} (${libc}); install with: cargo install rgctl-mcp`
      );
    }
    return { ...info, key, executable: 'rgctl-mcp' };
  }

  if (platform === 'darwin') {
    const key = `darwin-${arch}`;
    const info = TARGETS[key];
    if (!info) {
      throw new Error(
        `unsupported platform ${platform}-${arch}; install with: cargo install rgctl-mcp`
      );
    }
    return { ...info, key, executable: 'rgctl-mcp' };
  }

  if (platform === 'win32') {
    const key = `win32-${arch}`;
    const info = TARGETS[key];
    if (!info) {
      throw new Error(
        `unsupported platform ${platform}-${arch}; install with: cargo install rgctl-mcp`
      );
    }
    return { ...info, key, executable: 'rgctl-mcp.exe' };
  }

  throw new Error(
    `unsupported platform ${platform}-${arch}; install with: cargo install rgctl-mcp`
  );
}

module.exports = { platformInfo, TARGETS, isMusl };
