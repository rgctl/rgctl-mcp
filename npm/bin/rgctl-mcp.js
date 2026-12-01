#!/usr/bin/env node
'use strict';

const { resolveBinary, localDevBinary, optionalPlatformBinary } = require('../lib/resolve');
const { run } = require('../lib/exec');

async function main() {
  const args = process.argv.slice(2);

  // `update` is handled by the wrapper: copy from the bundled platform package
  // (or download a verified release archive) and atomically swap the stable launcher.
  if (args[0] === 'update') {
    const dev = localDevBinary();
    if (dev) {
      process.stderr.write(`rgctl-mcp: using local build ${dev}\n`);
      return;
    }
    const { installBinary } = require('../lib/install');
    const sourceBinary = optionalPlatformBinary() || undefined;
    const binary = await installBinary({ sourceBinary });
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
