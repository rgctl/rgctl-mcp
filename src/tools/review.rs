//! `rgctl_review`: PR call-path deltas and policy checks.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::registry::{Repo, allowed_path};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOp {
    Paths,
    Check,
    Export,
}

impl ReviewOp {
    fn as_str(self) -> &'static str {
        match self {
            Self::Paths => "paths",
            Self::Check => "check",
            Self::Export => "export",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyntheticHead {
    Worktree,
}

impl SyntheticHead {
    fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReviewArgs {
    pub repo: Option<String>,
    pub op: ReviewOp,
    pub base_ref: Option<String>,
    pub head_ref: Option<String>,
    /// Policy file for review check (required) or export (optional); must live inside the repo.
    pub policy_file: Option<String>,
    /// review check only: fail on warnings as well as errors.
    #[serde(default)]
    pub strict: Option<bool>,
    /// CI artifact path for the base snapshot (inside repo or under `[review] allow_paths`).
    pub base_artifact: Option<String>,
    /// CI artifact path for the head snapshot (inside repo or under `[review] allow_paths`).
    pub head_artifact: Option<String>,
    /// Require pre-built head snapshot; skip delta head synthesis from base artifact.
    #[serde(default)]
    pub full_snapshots: Option<bool>,
    /// `worktree` to synthesize the head snapshot from uncommitted working-tree changes.
    pub synthetic_head: Option<SyntheticHead>,
    /// paths / export: restrict report to one symbol name or stable-key hex.
    pub symbol: Option<String>,
    /// paths / export: reverse-Calls hops in representative spines (default 2).
    pub upstream_depth: Option<u32>,
    /// paths / export: forward-Calls hops in representative spines (default 1).
    pub downstream_depth: Option<u32>,
    /// paths / export: max symbols in the report (default 50).
    pub max_symbols: Option<u32>,
    /// paths / export: fan-out cap per hop (default 10).
    pub fanout: Option<u32>,
}

pub async fn run(
    state: &AppState,
    args: ReviewArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let (config, _) = state.snapshot();
    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    let argv = build_argv(&repo, &config.review.allow_paths, &args, &mut warnings)?;

    let executed =
        super::common::execute_cancellable(state, &repo, &argv, "review", cancel).await?;
    if matches!(args.op, ReviewOp::Check) {
        warnings.push("review check appends .rgctl/violation_ledger.jsonl".into());
    }
    Ok(Json(state.envelope(
        &repo,
        &executed.command,
        &executed.schema_version,
        executed.duration_ms,
        executed.data,
        warnings,
        None,
    )))
}

pub fn build_argv(
    repo: &Repo,
    allow_paths: &[String],
    args: &ReviewArgs,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>, ToolError> {
    let mut argv = vec!["review".to_string(), args.op.as_str().to_string()];

    if let Some(base_ref) = args.base_ref.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--base-ref".into());
        argv.push(base_ref.to_string());
    }
    if let Some(head_ref) = args.head_ref.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--head-ref".into());
        argv.push(head_ref.to_string());
    }

    if let Some(artifact) = args.base_artifact.as_deref().filter(|v| !v.is_empty()) {
        let resolved = allowed_path(repo, artifact, allow_paths)
            .map_err(|error| super::common::path_error(repo, error))?;
        argv.push("--base-artifact".into());
        argv.push(resolved.display().to_string());
    }
    if let Some(artifact) = args.head_artifact.as_deref().filter(|v| !v.is_empty()) {
        let resolved = allowed_path(repo, artifact, allow_paths)
            .map_err(|error| super::common::path_error(repo, error))?;
        argv.push("--head-artifact".into());
        argv.push(resolved.display().to_string());
    }
    if args.full_snapshots.unwrap_or(false) {
        argv.push("--full-snapshots".into());
    }
    if let Some(synthetic) = args.synthetic_head {
        argv.push("--synthetic-head".into());
        argv.push(synthetic.as_str().to_string());
    }

    match args.op {
        ReviewOp::Paths => {
            if args.policy_file.as_deref().is_some_and(|v| !v.is_empty()) {
                return Err(ToolError::new(
                    "INVALID_ARGUMENT",
                    "policy_file is only supported for review check/export, not paths",
                ));
            }
            if args.strict.unwrap_or(false) {
                return Err(ToolError::new(
                    "INVALID_ARGUMENT",
                    "strict is only supported for review check, not paths",
                ));
            }
            append_spine_args(&mut argv, args, warnings);
        }
        ReviewOp::Check => {
            let policy = args
                .policy_file
                .as_deref()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    ToolError::new(
                        "INVALID_ARGUMENT",
                        "policy_file is required for review check",
                    )
                })?;
            argv.push("--policy-file".into());
            argv.push(super::common::exact_file_arg(repo, policy)?);
            if args.strict.unwrap_or(false) {
                argv.push("--strict".into());
            }
        }
        ReviewOp::Export => {
            if args.strict.unwrap_or(false) {
                return Err(ToolError::new(
                    "INVALID_ARGUMENT",
                    "strict is only supported for review check, not export",
                ));
            }
            if let Some(policy) = args.policy_file.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--policy-file".into());
                argv.push(super::common::exact_file_arg(repo, policy)?);
            }
            append_spine_args(&mut argv, args, warnings);
            argv.push("--stdout".into());
        }
    }

    Ok(argv)
}

fn append_spine_args(argv: &mut Vec<String>, args: &ReviewArgs, warnings: &mut Vec<String>) {
    if let Some(symbol) = args.symbol.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--symbol".into());
        argv.push(symbol.to_string());
    }
    if args.upstream_depth.is_some() {
        let depth =
            super::common::clamp_u32("upstream_depth", args.upstream_depth, 2, 0, 10, warnings);
        argv.push("--upstream-depth".into());
        argv.push(depth.to_string());
    }
    if args.downstream_depth.is_some() {
        let depth = super::common::clamp_u32(
            "downstream_depth",
            args.downstream_depth,
            1,
            0,
            10,
            warnings,
        );
        argv.push("--downstream-depth".into());
        argv.push(depth.to_string());
    }
    if args.max_symbols.is_some() {
        let max = super::common::clamp_u32("max_symbols", args.max_symbols, 50, 1, 500, warnings);
        argv.push("--max-symbols".into());
        argv.push(max.to_string());
    }
    if args.fanout.is_some() {
        let fanout = super::common::clamp_u32("fanout", args.fanout, 10, 1, 100, warnings);
        argv.push("--fanout".into());
        argv.push(fanout.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_repo(dir: &std::path::Path) -> Repo {
        Repo {
            name: "demo".into(),
            path: dir.canonicalize().unwrap(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        }
    }

    fn base_args(op: ReviewOp) -> ReviewArgs {
        ReviewArgs {
            repo: None,
            op,
            base_ref: None,
            head_ref: None,
            policy_file: None,
            strict: None,
            base_artifact: None,
            head_artifact: None,
            full_snapshots: None,
            synthetic_head: None,
            symbol: None,
            upstream_depth: None,
            downstream_depth: None,
            max_symbols: None,
            fanout: None,
        }
    }

    #[test]
    fn paths_rejects_policy_and_strict_and_supports_spine_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = test_repo(tmp.path());
        let mut warnings = Vec::new();

        let mut args = base_args(ReviewOp::Paths);
        args.strict = Some(true);
        assert_eq!(
            build_argv(&repo, &[], &args, &mut warnings)
                .unwrap_err()
                .code(),
            "INVALID_ARGUMENT"
        );

        let mut args = base_args(ReviewOp::Paths);
        args.max_symbols = Some(25);
        args.fanout = Some(5);
        args.upstream_depth = Some(2);
        args.downstream_depth = Some(1);
        args.synthetic_head = Some(SyntheticHead::Worktree);
        let argv = build_argv(&repo, &[], &args, &mut warnings).unwrap();
        assert!(argv.windows(2).any(|w| w == ["--max-symbols", "25"]));
        assert!(argv.windows(2).any(|w| w == ["--fanout", "5"]));
        assert!(
            argv.windows(2)
                .any(|w| w == ["--synthetic-head", "worktree"])
        );
    }

    #[test]
    fn check_requires_policy_and_export_rejects_strict() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        let external = tmp.path().join("ci-artifacts");
        fs::create_dir_all(&repo_root).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(repo_root.join("policy.toml"), "").unwrap();
        let base_snap = external.join("graph.snapshot.bin");
        fs::write(&base_snap, "snap").unwrap();

        let repo = test_repo(&repo_root);
        let mut warnings = Vec::new();

        let args = base_args(ReviewOp::Check);
        assert_eq!(
            build_argv(&repo, &[], &args, &mut warnings)
                .unwrap_err()
                .code(),
            "INVALID_ARGUMENT"
        );

        let mut args = base_args(ReviewOp::Check);
        args.policy_file = Some("policy.toml".into());
        args.strict = Some(true);
        args.base_artifact = Some(base_snap.display().to_string());
        let argv = build_argv(
            &repo,
            &[external.display().to_string()],
            &args,
            &mut warnings,
        )
        .unwrap();
        assert!(argv.contains(&"--strict".to_string()));
        assert!(argv.contains(&"--base-artifact".to_string()));

        let mut export_args = base_args(ReviewOp::Export);
        export_args.strict = Some(true);
        assert_eq!(
            build_argv(&repo, &[], &export_args, &mut warnings)
                .unwrap_err()
                .code(),
            "INVALID_ARGUMENT"
        );
    }
}
