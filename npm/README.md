# @rgctl/mcp

MCP server for [rgctl](https://rgctl.io) — multi-repo code graph tools for AI agents.

The server is a native Rust binary. This npm package is an installer/launcher so
onboarding is one command:

```bash
npx -y @rgctl/mcp@latest init
```

`init` detects `rgctl`, registers the current repository, writes
`~/.config/rgctl-mcp/config.toml`, detects Claude Code / Cursor / Codex / VS Code,
and installs the binary at a stable path.

## Requirements

- `rgctl >= 0.4.9` on `PATH` (or an absolute path in the config)
- Node 20+ **only** for the npx installer; the MCP server itself is native
- An MCP client (Claude Code, Cursor, Codex, VS Code, …)

## Commands

```bash
npx -y @rgctl/mcp@latest init
npx -y @rgctl/mcp@latest doctor
npx -y @rgctl/mcp@latest add ~/work/billing --name billing
npx -y @rgctl/mcp@latest list
npx -y @rgctl/mcp@latest remove billing
npx -y @rgctl/mcp@latest index --repo billing --mode full --wait
npx -y @rgctl/mcp@latest status --repo billing
npx -y @rgctl/mcp@latest serve --stdio
npx -y @rgctl/mcp@latest serve --http --port 7331
```

After `init`, clients are usually configured with the stable launcher, not npx:

```json
{
  "mcpServers": {
    "rgctl": {
      "command": "/home/you/.local/share/rgctl-mcp/bin/rgctl-mcp",
      "args": ["serve", "--stdio"]
    }
  }
}
```

For a project-local pin, use `args: ["serve", "--stdio", "--repo", "."]`.

## Tools

`rgctl_repos`, `rgctl_status`, `rgctl_query`, `rgctl_impact`, `rgctl_flow`,
`rgctl_insights`, `rgctl_review`, `rgctl_vuln`, `rgctl_index`, `rgctl_job`.

Indexing and network vulnerability scans are background jobs; poll with
`rgctl_job`. Every MCP-triggered `discover` runs the full profile
(`discover . --full`: graph + CFG/PDG + universe + semantic), so `rgctl_flow`
and `rgctl_vuln(taint)` work without a separate CFG pass.

## How it works

- Graph artifacts stay in `{repo}/.rgctl/`, owned by `rgctl`.
- The MCP server spawns `rgctl -f json` per call and parses stdout. It never
  reimplements graph queries.
- Registry, jobs, logs, and the HTTP token live under XDG config/state/data dirs.
- Default transport is stdio. HTTP is loopback-only and requires a bearer token.

## Environment

| Variable | Purpose |
|---|---|
| `RGCTL_MCP_CONFIG` | Config file path |
| `RGCTL_MCP_DATA_DIR` | Managed binary/install root |
| `RGCTL_MCP_STATE_DIR` | Jobs, logs, locks, HTTP token |
| `RGCTL_MCP_BINARY` | Force a specific `rgctl-mcp` binary |
| `RGCTL_MCP_DOWNLOAD_BASE` | Override the release download base URL |
| `RGCTL_MCP_ALLOW_UNVERIFIED` | Allow downloads without a published checksum (not recommended) |

## Development

```bash
cargo build
cargo test
npm --prefix npm test

# Run from a checkout without installing:
npm --prefix npm exec -- rgctl-mcp doctor
```

## License

MIT OR Apache-2.0
