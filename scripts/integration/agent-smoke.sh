#!/usr/bin/env bash
# Configure the release MCP server in Claude Code and verify host connectivity.
#
# This does not call an LLM: `claude mcp list` performs an MCP health check for
# both stdio and HTTP servers, which is exactly the host-adapter layer we need.
#
# Usage:
#   ./scripts/integration/agent-smoke.sh --transport both
#   ./scripts/integration/agent-smoke.sh --transport http --repo /path/to/corpus
#
# Env:
#   RGCTL_MCP_BIN   release binary (default: target/release/rgctl-mcp)
#   RGCTL_BIN       rgctl binary (default: ../rbuilder/target/release/rgctl)
#   RGCTL_E2E_REPO  corpus (default: ../rbuilder/example/coolstore-weblogic)
#   RGCTL_REQUIRE_CLAUDE=1  fail instead of skipping when claude is absent

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN="${RGCTL_MCP_BIN:-$ROOT/target/release/rgctl-mcp}"
RGCTL="${RGCTL_BIN:-$ROOT/../rbuilder/target/release/rgctl}"
REPO="${RGCTL_E2E_REPO:-$ROOT/../rbuilder/example/coolstore-weblogic}"
TRANSPORT="both"
KEEP=0
REQUIRE="${RGCTL_REQUIRE_CLAUDE:-0}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --transport) TRANSPORT="$2"; shift 2 ;;
    --repo) REPO="$2"; shift 2 ;;
    --binary) BIN="$2"; shift 2 ;;
    --rgctl) RGCTL="$2"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    --require) REQUIRE=1; shift ;;
    -h|--help)
      sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [[ "$TRANSPORT" != "stdio" && "$TRANSPORT" != "http" && "$TRANSPORT" != "both" ]]; then
  echo "error: --transport must be stdio, http, or both" >&2
  exit 2
fi
if [[ ! -x "$BIN" ]]; then
  echo "error: missing release binary $BIN (run: cargo build --release --locked)" >&2
  exit 2
fi
if [[ ! -x "$RGCTL" ]]; then
  echo "error: missing rgctl binary $RGCTL" >&2
  exit 2
fi
if [[ ! -d "$REPO" ]]; then
  echo "error: corpus not found: $REPO" >&2
  exit 2
fi
if ! command -v claude >/dev/null 2>&1; then
  if [[ "$REQUIRE" == "1" ]]; then
    echo "error: claude not on PATH" >&2
    exit 2
  fi
  echo "skip: claude not on PATH" >&2
  exit 0
fi

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/rgctl-mcp-agent.XXXXXX")"
HOME_DIR="$SCRATCH/home"
CLAUDE_CONFIG="$SCRATCH/claude-config"
PROJECT="$SCRATCH/project"
STATE="$SCRATCH/state"
DATA="$SCRATCH/data"
CONFIG="$SCRATCH/config.toml"
HTTP_PID=""

cleanup() {
  if [[ -n "$HTTP_PID" ]]; then
    kill "$HTTP_PID" >/dev/null 2>&1 || true
    wait "$HTTP_PID" 2>/dev/null || true
  fi
  if [[ "$KEEP" == "1" ]]; then
    echo "[agent-smoke] scratch kept: $SCRATCH" >&2
  else
    rm -rf "$SCRATCH"
  fi
}
trap cleanup EXIT

mkdir -p "$HOME_DIR" "$CLAUDE_CONFIG" "$PROJECT" "$STATE" "$DATA"

REPO_NAME="$(basename "$REPO" | tr '[:upper:]' '[:lower:]' | sed 's/[^a-z0-9_-]/_/g')"

cat >"$CONFIG" <<EOF
version = 1

[server]
transport = "stdio"

[rgctl]
binary = "$RGCTL"
min_version = "0.4.9"
timeout_secs = 300

[defaults]
repo = "$REPO_NAME"
max_output_kb = 32768

[vuln]
network = false

[repos.$REPO_NAME]
path = "$REPO"
aliases = []
tags = []
EOF

export HOME="$HOME_DIR"
export CLAUDE_CONFIG_DIR="$CLAUDE_CONFIG"
export RGCTL_MCP_CONFIG="$CONFIG"
export RGCTL_MCP_STATE_DIR="$STATE"
export RGCTL_MCP_DATA_DIR="$DATA"

cd "$PROJECT"

echo "[agent-smoke] transport=$TRANSPORT repo=$REPO" >&2
echo "[agent-smoke] $(claude --version 2>&1 | head -1)" >&2

if [[ "$TRANSPORT" == "stdio" || "$TRANSPORT" == "both" ]]; then
  claude mcp add rgctl -s local \
    -e RGCTL_MCP_CONFIG="$CONFIG" \
    -e RGCTL_MCP_STATE_DIR="$STATE" \
    -e RGCTL_MCP_DATA_DIR="$DATA" \
    -- "$BIN" serve --stdio >/dev/null
  echo "[agent-smoke] added stdio server" >&2
fi

if [[ "$TRANSPORT" == "http" || "$TRANSPORT" == "both" ]]; then
  PORT="$(python3 - <<'PY'
import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])
PY
)"
  "$BIN" serve --http --port "$PORT" >"$SCRATCH/http.log" 2>&1 &
  HTTP_PID=$!
  for _ in $(seq 1 100); do
    if curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1; then
      break
    fi
    sleep 0.1
  done
  if ! curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1; then
    echo "error: HTTP MCP server did not become healthy; see $SCRATCH/http.log" >&2
    cat "$SCRATCH/http.log" >&2 || true
    exit 1
  fi
  TOKEN="$(cat "$STATE/http-token")"
  claude mcp add rgctl-http -s local \
    --transport http \
    "http://127.0.0.1:$PORT/mcp" \
    -H "Authorization: Bearer $TOKEN" >/dev/null
  echo "[agent-smoke] added HTTP server on port $PORT" >&2
fi

echo "[agent-smoke] claude mcp list" >&2
OUTPUT="$(claude mcp list 2>&1)"
printf '%s\n' "$OUTPUT"

if [[ "$TRANSPORT" == "stdio" || "$TRANSPORT" == "both" ]]; then
  if ! printf '%s\n' "$OUTPUT" | grep -Eq 'rgctl:.*Connected'; then
    echo "error: stdio server is not connected" >&2
    exit 1
  fi
fi
if [[ "$TRANSPORT" == "http" || "$TRANSPORT" == "both" ]]; then
  if ! printf '%s\n' "$OUTPUT" | grep -Eq 'rgctl-http:.*Connected'; then
    echo "error: HTTP server is not connected" >&2
    exit 1
  fi
fi

echo "[agent-smoke] OK — Claude Code connected over $TRANSPORT" >&2
