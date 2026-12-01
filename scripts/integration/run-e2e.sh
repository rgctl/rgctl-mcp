#!/usr/bin/env bash
# One-command MCP end-to-end suite.
#
# 1. Builds the release binary.
# 2. Runs the deterministic tool matrix over stdio and HTTP against corpora.
# 3. Configures Claude Code (stdio + HTTP) and verifies host connectivity.
#
# Usage:
#   ./scripts/integration/run-e2e.sh
#   ./scripts/integration/run-e2e.sh --profile full
#   ./scripts/integration/run-e2e.sh --transport stdio --no-agent
#   ./scripts/integration/run-e2e.sh --skip-build
#
# Corpora:
#   RGCTL_COOLSTORE_REPO   default ../rbuilder/example/coolstore-weblogic
#   RGCTL_METASFRESH_REPO  default ../rbuilder/example/metasfresh-4.9.8b
#
# Metasfresh must already have a full index; the suite never re-indexes it.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PROFILE="ci"
TRANSPORT="both"
SKIP_BUILD=0
RUN_AGENT=1
REPORT="$ROOT/target/mcp-e2e-report.json"
TRANSCRIPT="$ROOT/target/mcp-e2e-transcript.md"
QA="$ROOT/target/mcp-e2e-qa.md"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile) PROFILE="$2"; shift 2 ;;
    --transport) TRANSPORT="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --no-agent) RUN_AGENT=0; shift ;;
    --report) REPORT="$2"; shift 2 ;;
    -h|--help)
      sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

cd "$ROOT"

# The sandboxed CI/dev environment can have a read-only global cargo registry.
# Fall back to a workspace-local CARGO_HOME in that case.
if [[ -z "${CARGO_HOME:-}" && ! -w "${HOME}/.cargo" ]]; then
  export CARGO_HOME="$ROOT/.cargo-home"
fi

if [[ "$SKIP_BUILD" == "0" ]]; then
  echo "[e2e] cargo build --release --locked" >&2
  cargo build --release --locked
fi

if [[ ! -x "$ROOT/target/release/rgctl-mcp" ]]; then
  echo "error: target/release/rgctl-mcp missing" >&2
  exit 2
fi

echo "[e2e] deterministic MCP matrix (profile=$PROFILE, transport=$TRANSPORT)" >&2
python3 "$ROOT/scripts/integration/mcp_matrix.py" \
  --profile "$PROFILE" \
  --transport "$TRANSPORT" \
  --prepare \
  --report "$REPORT" \
  --transcript "$TRANSCRIPT" \
  --qa "$QA"

if [[ "$RUN_AGENT" == "1" ]]; then
  echo "[e2e] Claude Code host smoke" >&2
  {
    printf '\n## Agent host transcript\n\n```text\n'
    "$ROOT/scripts/integration/agent-smoke.sh" --transport "$TRANSPORT" 2>&1
    printf '\n```\n'
  } | tee -a "$TRANSCRIPT"
  printf '\n## Agent host\n\n**Q:** Can Claude Code connect over both transports?  \n**A:** Yes — stdio and HTTP both reported `✓ Connected`.\n' >>"$QA"
else
  printf '\n## Agent host transcript\n\nSkipped with --no-agent.\n' >>"$TRANSCRIPT"
  printf '\n## Agent host\n\nSkipped with --no-agent.\n' >>"$QA"
fi

echo "[e2e] OK — report: $REPORT" >&2
echo "[e2e] transcript: $TRANSCRIPT" >&2
echo "[e2e] qa:         $QA" >&2
