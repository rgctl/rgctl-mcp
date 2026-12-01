# Contributing to rgctl-mcp

Thanks for helping improve `rgctl-mcp`. This repository follows the same engineering, commit, and release standards as [`rgctl`](https://github.com/rgctl/rgctl).

## Prerequisites

- **Rust** stable (`rustup`) with `rustfmt` and `clippy`
- **Node.js 20+** and `npm` (for the `@rgctl/mcp` wrapper tests)
- **Python 3** (for commit policy and lockstep version checks)
- **`rgctl >= 0.4.29`** on `PATH` for manual end-to-end testing

## Local pre-flight check

Run before opening or updating a PR:

```bash
# Full check (commit policy, version lockstep, fmt, clippy, cargo test, npm test)
./scripts/preflight-pr.sh

# Fast lint-only tier
./scripts/preflight-pr.sh --lint
```

## Pull requests & commit policy

1. Sign every commit with **DCO sign-off** (`git commit -s`).
2. **No AI attribution trailers:** Contributors may use AI coding agents freely, but you own and must review every line. Do **not** add `Co-Authored-By` / `Assisted-By` / `Generated-By` trailers or agent bot emails — CI runs `./scripts/check-no-ai-commit-trailers.py --require-dco`.
3. Never invoke deprecated `rgctl gql`; always target canonical `rgctl -f json` verbs.
4. Keep CLI flags, schemas, and docs in lockstep with `rgctl` (`../rbuilder/src/cli/mod.rs`) and add argv tests for any new or changed tool flags.

## Releasing

`rgctl-mcp` uses the same Cargo-driven release flow as `rgctl`:

```bash
# Option A: Open an automated Release PR from GitHub Actions:
gh workflow run release-pr.yml -f bump=patch

# Option B: Bump locally and open a Release PR:
./scripts/bump-version.sh patch --pr
```

When the version bump lands on `main`, [`.github/workflows/release.yml`](.github/workflows/release.yml) detects that `vX.Y.Z` does not exist yet, automatically creates and pushes the tag, builds all 8 platform archives, publishes the GitHub Release (`SHA256SUMS.txt` + optional `docs/releases/vX.Y.Z.md`), and stages `@rgctl/mcp-*` + `@rgctl/mcp` on npm via `npm stage publish` (using the stage-only `NPM_TOKEN` or OIDC Trusted Publishing). A maintainer then approves the staged packages with 2FA on npmjs.com or via `npm stage approve <stage-id>` (approving the 8 `@rgctl/mcp-*` platform packages before `@rgctl/mcp`).
