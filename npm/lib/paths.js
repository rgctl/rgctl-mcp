'use strict';

const os = require('node:os');
const path = require('node:path');

function dataDir() {
  if (process.env.RGCTL_MCP_DATA_DIR) {
    return process.env.RGCTL_MCP_DATA_DIR;
  }
  let base;
  if (process.platform === 'win32' && process.env.LOCALAPPDATA) {
    base = process.env.LOCALAPPDATA;
  } else if (process.env.XDG_DATA_HOME) {
    base = process.env.XDG_DATA_HOME;
  } else {
    base = path.join(os.homedir(), '.local', 'share');
  }
  return path.join(base, 'rgctl-mcp');
}

function executableName() {
  return process.platform === 'win32' ? 'rgctl-mcp.exe' : 'rgctl-mcp';
}

function stablePath() {
  return path.join(dataDir(), 'bin', executableName());
}

function versionsDir() {
  return path.join(dataDir(), 'versions');
}

function versionBinDir(version) {
  return path.join(versionsDir(), version);
}

function versionBinPath(version) {
  return path.join(versionBinDir(version), executableName());
}

module.exports = {
  dataDir,
  executableName,
  stablePath,
  versionsDir,
  versionBinDir,
  versionBinPath,
};
