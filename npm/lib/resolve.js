'use strict';

const fs = require('node:fs');
const path = require('node:path');

const { platformInfo } = require('./platform');
const { stablePath } = require('./paths');
const { isStableCurrent } = require('./install');

function exists(file) {
  try {
    return fs.statSync(file).isFile();
  } catch {
    return false;
  }
}

/** Local `cargo build` output, useful when running from the repo. */
function localDevBinary() {
  const root = path.resolve(__dirname, '..', '..');
  const names =
    process.platform === 'win32'
      ? ['rgctl-mcp.exe']
      : ['rgctl-mcp'];
  for (const profile of ['release', 'debug']) {
    for (const name of names) {
      const candidate = path.join(root, 'target', profile, name);
      if (exists(candidate)) return candidate;
    }
  }
  return null;
}

function optionalPlatformBinary() {
  const { packageName } = platformInfo();
  try {
    const binary = require(packageName);
    return typeof binary === 'string' && exists(binary) ? binary : null;
  } catch (error) {
    if (error.code === 'MODULE_NOT_FOUND') return null;
    throw error;
  }
}

/**
 * Resolution order:
 * 1. RGCTL_MCP_BINARY
 * 2. managed install (~/.local/share/rgctl-mcp/bin/rgctl-mcp), unless
 *    `install=true` and the managed install is an older version
 * 3. local cargo build output
 * 4. platform optionalDependency (npx cache)
 * 5. download, only when install=true
 */
async function resolveBinary({ install = false } = {}) {
  if (process.env.RGCTL_MCP_BINARY) {
    const explicit = process.env.RGCTL_MCP_BINARY;
    if (!exists(explicit)) {
      throw new Error(`RGCTL_MCP_BINARY does not exist: ${explicit}`);
    }
    return explicit;
  }

  const pkgVersion = require('../package.json').version;
  const stable = stablePath();
  if (exists(stable) && (!install || isStableCurrent(pkgVersion))) {
    return stable;
  }

  const dev = localDevBinary();
  if (dev) return dev;

  const platformBinary = optionalPlatformBinary();
  if (platformBinary) {
    if (!install) return platformBinary;
    const { installBinary } = require('./install');
    return installBinary({ sourceBinary: platformBinary });
  }

  if (install) {
    const { installBinary } = require('./install');
    return installBinary();
  }

  throw new Error(
    'rgctl-mcp is not installed for this platform; run: npx @rgctl/mcp@latest init'
  );
}

module.exports = { resolveBinary, localDevBinary, optionalPlatformBinary };
