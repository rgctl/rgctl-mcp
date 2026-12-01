#!/usr/bin/env bash
# Lockstep-bump version across Cargo.toml, npm/package.json (and optionalDependencies),
# and server.json. Mirrors ../rbuilder/scripts/bump-version.sh conventions.
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "Usage: $0 <X.Y.Z>" >&2
  exit 1
fi

VERSION="$1"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "error: invalid semver '$VERSION'" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

python3 - "$ROOT" "$VERSION" <<'PY'
import json
import pathlib
import re
import sys

root = pathlib.Path(sys.argv[1])
version = sys.argv[2]

cargo_path = root / "Cargo.toml"
cargo = cargo_path.read_text()
updated, count = re.subn(
    r'(?m)^version = "[^"]+"',
    f'version = "{version}"',
    cargo,
    count=1,
)
if count != 1:
    raise SystemExit("failed to update version in Cargo.toml")
cargo_path.write_text(updated)

pkg_path = root / "npm" / "package.json"
pkg = json.loads(pkg_path.read_text())
pkg["version"] = version
if "optionalDependencies" in pkg:
    for dep in list(pkg["optionalDependencies"]):
        if dep.startswith("@rgctl/mcp-"):
            pkg["optionalDependencies"][dep] = version
pkg_path.write_text(json.dumps(pkg, indent=2) + "\n")

server_path = root / "server.json"
if server_path.exists():
    srv = json.loads(server_path.read_text())
    srv["version"] = version
    for p in srv.get("packages", []):
        if p.get("identifier") == "@rgctl/mcp":
            p["version"] = version
    server_path.write_text(json.dumps(srv, indent=2) + "\n")

print(f"bumped Cargo.toml, npm/package.json, and server.json to {version}")
PY
