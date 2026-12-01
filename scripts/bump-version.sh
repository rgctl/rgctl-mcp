#!/usr/bin/env bash
# Lockstep-bump version across Cargo.toml, Cargo.lock, npm/package.json
# (+ optionalDependencies), server.json, and scaffold docs/releases/vX.Y.Z.md.
#
# Mirrors ../rbuilder/scripts/bump-version.sh.
#
# Usage:
#   ./scripts/bump-version.sh patch          # 0.1.0 -> 0.1.1
#   ./scripts/bump-version.sh minor          # 0.1.0 -> 0.2.0
#   ./scripts/bump-version.sh major          # 0.1.0 -> 1.0.0
#   ./scripts/bump-version.sh 0.2.0          # set exact version
#   ./scripts/bump-version.sh patch --pr     # also branch, commit -s, push & open PR
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

ARG="${1:-}"
OPEN_PR=0
if [[ "${2:-}" == "--pr" ]]; then
  OPEN_PR=1
fi

if [[ -z "$ARG" ]]; then
  echo "Usage: $0 <patch|minor|major|X.Y.Z> [--pr]" >&2
  exit 1
fi

prev="$(python3 - <<'PY'
import re
from pathlib import Path
m = re.search(r'(?m)^version = "([^"]+)"', Path("Cargo.toml").read_text())
if not m:
    raise SystemExit("could not find package version in Cargo.toml")
print(m.group(1))
PY
)"

new="$(python3 - "$prev" "$ARG" <<'PY'
import re, sys
prev, arg = sys.argv[1], sys.argv[2]
if re.match(r'^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$', arg):
    print(arg)
    raise SystemExit(0)
m = re.match(r'^([0-9]+)\.([0-9]+)\.([0-9]+)', prev)
if not m:
    raise SystemExit(f"cannot parse current version: {prev}")
maj, min_, pat = map(int, m.groups())
if arg == "patch":
    print(f"{maj}.{min_}.{pat + 1}")
elif arg == "minor":
    print(f"{maj}.{min_ + 1}.0")
elif arg == "major":
    print(f"{maj + 1}.0.0")
else:
    raise SystemExit(f"error: unknown bump '{arg}' (use patch|minor|major|X.Y.Z)")
PY
)"

if [[ "$OPEN_PR" == "1" ]]; then
  if [[ -n "$(git status --porcelain)" ]]; then
    echo "error: working tree is not clean; commit or stash changes before --pr" >&2
    exit 1
  fi
  git checkout -b "release/v${new}"
fi

python3 - "$prev" "$new" <<'PY'
import json
import pathlib
import re
import sys

prev, version = sys.argv[1], sys.argv[2]

cargo_path = pathlib.Path("Cargo.toml")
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

lock_path = pathlib.Path("Cargo.lock")
if lock_path.exists():
    lock = lock_path.read_text()
    lock_updated = re.sub(
        rf'(name = "rgctl-mcp"\nversion = )"{re.escape(prev)}"',
        rf'\1"{version}"',
        lock,
        count=1,
    )
    if lock_updated != lock:
        lock_path.write_text(lock_updated)

pkg_path = pathlib.Path("npm/package.json")
pkg = json.loads(pkg_path.read_text())
pkg["version"] = version
if "optionalDependencies" in pkg:
    for dep in list(pkg["optionalDependencies"]):
        if dep.startswith("@rgctl/mcp-"):
            pkg["optionalDependencies"][dep] = version
pkg_path.write_text(json.dumps(pkg, indent=2) + "\n")

server_path = pathlib.Path("server.json")
if server_path.exists():
    srv = json.loads(server_path.read_text())
    srv["version"] = version
    for p in srv.get("packages", []):
        if p.get("identifier") == "@rgctl/mcp":
            p["version"] = version
    server_path.write_text(json.dumps(srv, indent=2) + "\n")

print(f"bumped Cargo.toml, Cargo.lock, npm/package.json, and server.json: {prev} -> {version}")
PY

NOTES_FILE="docs/releases/v${new}.md"
if [[ ! -f "$NOTES_FILE" ]]; then
  mkdir -p docs/releases
  LAST_TAG="$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null || echo "")"
  if [[ -n "$LAST_TAG" ]]; then
    COMMITS="$(git log "${LAST_TAG}..HEAD" --no-merges --pretty=format:'- %s (%h)' || true)"
  else
    COMMITS="$(git log -n 20 --no-merges --pretty=format:'- %s (%h)' || true)"
  fi
  cat > "$NOTES_FILE" <<EOF
# rgctl-mcp v${new}

## Highlights

${COMMITS:-- Maintenance and reliability improvements.}
EOF
  echo "scaffolded $NOTES_FILE"
fi

if [[ "$OPEN_PR" == "1" ]]; then
  git add Cargo.toml Cargo.lock npm/package.json server.json "$NOTES_FILE"
  git commit -s -m "chore(release): v${new}"
  git push -u origin "release/v${new}"
  gh pr create \
    --base main \
    --head "release/v${new}" \
    --title "chore(release): v${new}" \
    --body "Automated release bump \`v${prev}\` → \`v${new}\`. Merging this PR into \`main\` automatically tags \`v${new}\`, publishes GitHub Release binaries, and publishes \`@rgctl/mcp\` to npm."
  exit 0
fi

echo "next: review git diff, then open a Release PR (or run with --pr):"
echo "  $0 $new --pr"
