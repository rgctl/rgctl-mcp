# MCP end-to-end integration tests

Two layers, both run by `run-e2e.sh`:

| Layer | What it proves | Needs an LLM? |
|---|---|---|
| **Tool matrix** (`mcp_matrix.py`) | The release binary serves all 10 tools over **stdio and Streamable HTTP** against real corpora, with full-profile indexes | No |
| **Agent host** (`agent-smoke.sh`) | Claude Code can configure and connect to the server over stdio and HTTP (`claude mcp list` health check) | No |

The agent smoke deliberately uses Claude Code's MCP health check instead of a
prompt, so it is deterministic and works without API credentials.

## Run everything

```bash
./scripts/integration/run-e2e.sh
```

The script:

1. `cargo build --release --locked`
2. Runs the matrix on `coolstore-weblogic` and `metasfresh-4.9.8b`, over both transports
3. Writes `target/mcp-e2e-report.json` and `target/mcp-e2e-transcript.md`
4. Configures Claude Code in a scratch config and checks both servers are `✓ Connected`

## Run only the deterministic matrix

```bash
python3 scripts/integration/mcp_matrix.py --transport both --profile ci --prepare
```

| Flag | Meaning |
|---|---|
| `--repo NAME=PATH` | Use an explicit corpus (repeatable) |
| `--transport stdio\|http\|both` | Exercise one or both transports |
| `--profile ci\|full` | `ci` skips the heaviest operations on metasfresh; `full` runs everything on both |
| `--prepare` | Run `rgctl discover . --full` for corpora that lack CFG/semantic artifacts |
| `--report PATH` | Write a JSON report of every case |
| `--transcript PATH` | Write a Markdown Q→A transcript (question, answer summary, pass/fail, timing) |

Corpora defaults:

```text
../rbuilder/example/coolstore-weblogic
../rbuilder/example/metasfresh-4.9.8b
```

Override with `RGCTL_COOLSTORE_REPO`, `RGCTL_METASFRESH_REPO`, or `--repo`.

**Metasfresh is never re-indexed by this suite.** It must already have a full
index; the matrix fails early otherwise. Coolstore is prepared with
`discover . --full` when needed (fast).

## Run only the agent host smoke

```bash
./scripts/integration/agent-smoke.sh --transport both
```

It creates a scratch `HOME`, `CLAUDE_CONFIG_DIR`, config, token, and HTTP
server, then runs:

```bash
claude mcp add rgctl ... -- rgctl-mcp serve --stdio
claude mcp add rgctl-http --transport http http://127.0.0.1:PORT/mcp -H "Authorization: Bearer ..."
claude mcp list
```

Pass `--keep` to inspect the scratch directory. Set
`RGCTL_REQUIRE_CLAUDE=1` to fail instead of skipping when `claude` is absent.

## Transcript

`target/mcp-e2e-transcript.md` is the human-readable artifact: one section per
transport/corpus, and one `Qn` per tool call with a **natural-language question**,
the exact tool arguments underneath, a compact answer summary (counts, first
symbols, verdicts, job status), and timing. `target/mcp-e2e-qa.md` is the compact
two-line-per-question view.

The agent host transcript is appended to the same file after the matrix run.

## Coverage

The matrix exercises:

- `rgctl_repos`, `rgctl_status`
- `rgctl_query`: find, callers, callees, relations, inventory
- `rgctl_impact`
- `rgctl_flow`: slice (coolstore), inspect cfg, cpg status/function
- `rgctl_insights`: semantic, clones, communities, metrics
- `rgctl_review`: paths (uses a hardlinked `.rgctl-base` snapshot)
- `rgctl_vuln`: triage, deps_check, analyze, threat_model, scan, taint
- `rgctl_index` + `rgctl_job`: update lifecycle and an MCP-triggered
  `discover` on a scratch copy, asserting full CFG/semantic/dashboard artifacts

Vulnerability tests are offline and use a synthetic OSV advisory under a
configured allow-list root; no network calls are made.

## Resource notes

- Coolstore: seconds, small (~1k nodes).
- Metasfresh `ci`: roughly 40–60 s. `inspect cfg` / `cpg function` / semantic
  query dominate (~6–14 s each).
- `--profile full` on metasfresh can be much heavier (CFG/PDG, clones,
  communities, vulnerability reachability). Run it on a machine with enough RAM.
- `discover --full` is the MCP default; the matrix relies on that and does not
  invoke a standard discover through the server.
