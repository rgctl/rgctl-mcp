# Agent instructions for rgctl-mcp

## Summary

`rgctl-mcp` is the standalone native Rust MCP server for [rgctl](https://rgctl.io). It invokes the installed `rgctl` binary through its versioned `-f json` CLI contract, keeping graph artifacts in `{repo}/.rgctl/` and owning only the repository registry, background jobs, client onboarding, and stdio / Streamable HTTP MCP transports.

**Your goal when contributing here:** preserve thin-wrapper separation, CLI contract parity with `rgctl`, async non-blocking hygiene, strict path/transport security, and deterministic cross-platform packaging.

---

## Must-follow rules

- **Never reimplement graph logic:** Every graph query or analysis delegates to `rgctl -f json` via `src/runner/`. Never scrape `stderr` for data and never invoke deprecated `rgctl gql` (mirrors `rgctl` `PRACTICES.md` P15).
- **CLI contract parity (P7):** Every flag emitted by a tool handler must exist on the target `rgctl` subcommand, and every flag/option documented in CLI help or README must exist. Pair every tool/flag change with argv unit tests.
- **No silent caps (P6):** Safety bounds (`limit`, `depth`, `min_loc`, `tail_bytes`, `max_output_bytes`) must emit an explicit warning in `envelope.warnings` or return a structured error (`OUTPUT_TOO_LARGE` / `INVALID_ARGUMENT`) rather than silently altering results.
- **Async vs blocking I/O:** Do **not** run unbounded file reads, recursive directory walks, or large JSON parses on Tokio worker threads — use `tokio::task::spawn_blocking` / `tokio::fs` and bounded streaming reads. Never use `.lock().expect(...)` on server mutexes (recover on poison).
- **Stdio isolation:** `stdout` in `serve --stdio` belongs exclusively to MCP JSON-RPC frames. Logs go to `stderr` (`with_ansi(false)`); the npm wrapper (`npm/lib/exec.js`) must never write to `stdout`.
- **Path & transport safety:**
  - Repository file filters (`--file`) must block `..` traversal and symlink escapes, and pass repo-relative `/` paths to `rgctl`.
  - Streamable HTTP is opt-in, loopback-only (`127.0.0.1` / `::1`), bearer-token authenticated (constant-time compare, `0o600` token file), and validates both `Origin` and `Host` headers.
- **Constrained discover:** Honor `[rgctl] with_limits` and `RGCTL_WITH_LIMITS` so containerized `discover --full` runs stay within cgroup memory budgets.
- **Managed binary symlink:** `init` must preserve `~/.local/share/rgctl-mcp/bin/rgctl-mcp` (never `canonicalize()` into `versions/<ver>/`) and never silently overwrite malformed JSON client configs.
- **Lockstep releases:** Use `./scripts/bump-version.sh <X.Y.Z>` to keep `Cargo.toml`, `npm/package.json` (+ `optionalDependencies`), and `server.json` in sync. `publish = false` (distributed via GitHub Releases + `@rgctl/mcp` npm packages).
- **AI-assisted contributions:** Do **not** add AI `Co-Authored-By` / `Assisted-By` / `Generated-By` trailers or agent emails to commits. Sign commits with DCO `Signed-off-by:` (`git commit -s`). Enforced by `./scripts/check-no-ai-commit-trailers.py`.
- **Pre-flight gate (mandatory before concluding changes / PRs):** Run `./scripts/preflight-pr.sh` (or `--lint` while iterating).

---

## Day-to-day commands

```bash
./scripts/preflight-pr.sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
npm --prefix npm test
```
