#!/usr/bin/env node
/**
 * Generate per-platform npm packages (`@rgctl/mcp-*`) and `npm/checksums.json`
 * from built release archives and binaries.
 *
 * Usage:
 *   node scripts/build-npm-platform-pkgs.mjs --dist dist --out npm-dist
 *
 * Expects under `--dist`:
 *   rgctl-mcp-<version>-<target>.(tar.gz|zip)
 *   binaries/<target>/rgctl-mcp(.exe)
 */

import crypto from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const require = createRequire(import.meta.url);

const { TARGETS } = require('../npm/lib/platform.js');
const rootPkg = require('../npm/package.json');

function parseArgs(argv) {
  const out = { dist: 'dist', out: 'npm-dist', checksums: null };
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--dist' && argv[i + 1]) out.dist = argv[++i];
    else if (argv[i] === '--out' && argv[i + 1]) out.out = argv[++i];
    else if (argv[i] === '--checksums' && argv[i + 1]) out.checksums = argv[++i];
  }
  return out;
}

function sha256File(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function main() {
  const { dist, out, checksums: checksumsOverride } = parseArgs(process.argv.slice(2));
  const version = rootPkg.version;
  const checksums = {};
  let builtPackages = 0;

  fs.mkdirSync(out, { recursive: true });

  for (const [key, info] of Object.entries(TARGETS)) {
    const archiveFile = path.join(
      dist,
      `rgctl-mcp-${version}-${info.target}.${info.archive}`
    );
    if (fs.existsSync(archiveFile)) {
      checksums[info.target] = sha256File(archiveFile);
    }

    const executable = info.os === 'win32' ? 'rgctl-mcp.exe' : 'rgctl-mcp';
    const binSource = path.join(dist, 'binaries', info.target, executable);
    if (!fs.existsSync(binSource)) {
      continue;
    }

    const pkgDir = path.join(out, key);
    const binDir = path.join(pkgDir, 'bin');
    fs.mkdirSync(binDir, { recursive: true });

    const binDest = path.join(binDir, executable);
    fs.copyFileSync(binSource, binDest);
    if (info.os !== 'win32') {
      fs.chmodSync(binDest, 0o755);
    }

    const pkgJson = {
      name: info.packageName,
      version,
      description: `${rootPkg.description} (${key})`,
      license: rootPkg.license,
      repository: rootPkg.repository,
      homepage: rootPkg.homepage,
      os: [info.os],
      cpu: [info.cpu],
      ...(info.libc ? { libc: [info.libc] } : {}),
      main: 'index.js',
      files: ['index.js', 'bin', 'LICENSE'],
    };
    fs.writeFileSync(
      path.join(pkgDir, 'package.json'),
      JSON.stringify(pkgJson, null, 2) + '\n'
    );
    fs.writeFileSync(
      path.join(pkgDir, 'index.js'),
      `'use strict';\nconst path = require('node:path');\nmodule.exports = path.join(__dirname, 'bin', ${JSON.stringify(executable)});\n`
    );
    const licenseSrc = path.resolve(__dirname, '..', 'LICENSE');
    if (fs.existsSync(licenseSrc)) {
      fs.copyFileSync(licenseSrc, path.join(pkgDir, 'LICENSE'));
    }
    builtPackages += 1;
  }

  const checksumsPath =
    checksumsOverride || path.resolve(__dirname, '..', 'npm', 'checksums.json');
  fs.writeFileSync(checksumsPath, JSON.stringify(checksums, null, 2) + '\n');
  console.log(
    `built ${builtPackages} platform package(s) and wrote ${Object.keys(checksums).length} checksum(s) to ${checksumsPath}`
  );
}

main();
