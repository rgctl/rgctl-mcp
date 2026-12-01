# rgctl-mcp

A standalone MCP server for [rgctl](https://rgctl.io). It is **not** part of the
rgctl repository: it invokes the installed `rgctl` binary through its versioned
`-f json` CLI contract and owns only a repository registry, jobs, and client
onboarding.

```
agent host ──stdio/http──► rgctl-mcp ──spawn──► rgctl ──► {repo}/.rgctl/
```

## Why this shape

- `rgctl` stays the graph engine; this repo never reimplements graph queries.
- Graph artifacts stay at `{repo}/.rgctl/` (the rgctl contract).
- Registry, jobs, logs, HTTP token live in XDG config/state/data directories.
- Queries are subprocess-per-call; indexing runs as background jobs.
- Every MCP-triggered `discover` uses the full profile (`discover . --full`): graph +
  CFG/PDG + universe + semantic index.
- Default transport is stdio. HTTP is opt-in, loopback-only, token-authenticated.

## Quick start

```bash
# From a repo you already index with rgctl:
npx -y @rgctl/mcp@latest init
npx -y @rgctl/mcp@latest doctor

# Or from this checkout:
cargo build
./target/debug/rgctl-mcp init --repo . --dry-run
./target/debug/rgctl-mcp serve --stdio
```

`init` registers the repo, writes `~/.config/rgctl-mcp/config.toml`, and wires
detected agent clients with an absolute launcher path.

## Tools

| Tool | Purpose |
|---|---|
| `rgctl_repos` | List registered repos and index state |
| `rgctl_status` | Index freshness and capabilities |
| `rgctl_query` | find / callers / callees / relations / inventory |
| `rgctl_impact` | blast-radius |
| `rgctl_flow` | slices, CFG/PDG, CPG |
| `rgctl_insights` | semantic search, clones, communities, metrics |
| `rgctl_review` | PR call-path paths/check/export |
| `rgctl_vuln` | scan/fetch/analyze/triage/deps_check/threat_model/taint |
| `rgctl_index` | full-profile discover/update/semantic-index/merge jobs |
| `rgctl_job` | job status/logs/result/cancel |

## Configuration

```toml
version = 1

[server]
transport = "stdio"
bind = "127.0.0.1:7331"

[rgctl]
binary = "rgctl"
min_version = "0.4.29"
timeout_secs = 120
# Optional memory/thread limits for constrained/containerized discover:
# with_limits = "max-mem-mb=4096,threads=1"

[defaults]
repo = "my-repo"
max_output_kb = 512

[vuln]
network = true
osv_api_url = "https://api.osv.dev"
max_age_hours = 24

[repos.my-repo]
path = "~/work/my-repo"
aliases = ["my"]
```

Paths:

| Data | Location |
|---|---|
| Config | `$XDG_CONFIG_HOME/rgctl-mcp/config.toml` |
| State (jobs/logs/token) | `$XDG_STATE_HOME/rgctl-mcp/` |
| Managed binary | `$XDG_DATA_HOME/rgctl-mcp/bin/` |
| Graph artifacts | `{repo}/.rgctl/` |

## Integration tests

```bash
./scripts/integration/run-e2e.sh
```

This builds the release binary, runs every MCP tool over stdio and Streamable
HTTP against coolstore and metasfresh, and verifies Claude Code can connect to
both transports. Results are written to `target/mcp-e2e-report.json` and a
question/answer transcript at `target/mcp-e2e-transcript.md`. See
[scripts/integration/README.md](scripts/integration/README.md).

## Development

```bash
cargo test
cargo fmt --check
npm --prefix npm test
```

Smoke test the MCP handshake:

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"smoke","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
  | ./target/debug/rgctl-mcp serve --stdio
```

## License

MIT
