#!/usr/bin/env bash
# Pre-flight PR gate mirroring ../rbuilder/scripts/preflight-pr.sh.
#
# Usage:
#   ./scripts/preflight-pr.sh          # full check (commits, versions, fmt, clippy, rust tests, npm tests)
#   ./scripts/preflight-pr.sh --lint   # lint-only (commits, versions, fmt, clippy)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

LINT_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --lint|--quick) LINT_ONLY=1 ;;
    *)
      echo "unknown argument: $arg" >&2
      exit 1
      ;;
  esac
done

echo "==> Commit policy (DCO + no AI trailers)"
python3 scripts/check-no-ai-commit-trailers.py --require-dco --all

echo "==> Version lockstep check (Cargo.toml, npm/package.json, server.json)"
python3 - <<'PY'
import json, pathlib, re
cargo = re.search(r'(?m)^version = "([^"]+)"', pathlib.Path("Cargo.toml").read_text()).group(1)
pkg = json.loads(pathlib.Path("npm/package.json").read_text())
srv = json.loads(pathlib.Path("server.json").read_text())
assert pkg["version"] == cargo, f"npm/package.json ({pkg['version']}) != Cargo.toml ({cargo})"
assert srv["version"] == cargo, f"server.json ({srv['version']}) != Cargo.toml ({cargo})"
for dep, ver in pkg.get("optionalDependencies", {}).items():
    if dep.startswith("@rgctl/mcp-"):
        assert ver == cargo, f"{dep} ({ver}) != Cargo.toml ({cargo})"
print(f"OK: all manifests pinned at {cargo}")
PY

echo "==> cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> cargo clippy --all-targets -- -D warnings"
cargo clippy --all-targets -- -D warnings

if [[ "$LINT_ONLY" -eq 0 ]]; then
  echo "==> cargo test --locked"
  cargo test --locked

  echo "==> npm --prefix npm test"
  npm --prefix npm test
fi

echo "==> Pre-flight passed"
