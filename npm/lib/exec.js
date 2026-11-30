'use strict';

const { spawn } = require('node:child_process');

/**
 * Exec a native binary with inherited stdio so the MCP transport is untouched.
 * Never log to stdout from this module.
 */
function run(binary, args) {
  const child = spawn(binary, args, {
    stdio: 'inherit',
    windowsHide: true,
  });

  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    process.on(signal, () => {
      try {
        child.kill(signal);
      } catch {
        // The child may already be gone.
      }
    });
  }

  child.on('error', (error) => {
    process.stderr.write(`rgctl-mcp: ${error.message}\n`);
    process.exit(1);
  });

  child.on('exit', (code, signal) => {
    if (signal) {
      process.kill(process.pid, signal);
    } else {
      process.exit(code ?? 1);
    }
  });

  return child;
}

module.exports = { run };
