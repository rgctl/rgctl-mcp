#!/usr/bin/env node
'use strict';

const { resolveBinary } = require('../lib/resolve');
const { run } = require('../lib/exec');

async function main() {
  const args = process.argv.slice(2);

  // `update` is handled by the wrapper: download/copy a binary into the managed
  // install and atomically swap the stable launcher.
  if (args[0] === 'update') {
    const { localDevBinary } = require('../lib/resolve');
    const dev = localDevBinary();
    if (dev) {
      process.stderr.write(`rgctl-mcp: using local build ${dev}\n`);
      return;
    }
    const { installBinary } = require('../lib/install');
    const binary = await installBinary();
    process.stderr.write(`rgctl-mcp: installed ${binary}\n`);
    return;
  }

  // `init` must run from a stable path so the generated client config does not
  // point into the npx cache. `--via-npx` and `--dry-run` keep the temporary
  // platform binary path.
  const needsInstall =
    args[0] === 'init' &&
    !args.includes('--via-npx') &&
    !args.includes('--dry-run');

  const binary = await resolveBinary({ install: needsInstall });
  run(binary, args);
}

main().catch((error) => {
  process.stderr.write(`rgctl-mcp: ${error.message}\n`);
  process.stderr.write('rgctl-mcp: run `npx @rgctl/mcp@latest init` to install\n');
  process.exit(1);
});
