//! `rgctl_review`: PR call-path deltas and policy checks.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOp {
    Paths,
    Check,
    Export,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReviewArgs {
    pub repo: Option<String>,
    pub op: ReviewOp,
    pub base_ref: Option<String>,
    pub head_ref: Option<String>,
    /// Policy file for review check/export; must live inside the repo.
    pub policy_file: Option<String>,
    #[serde(default)]
    pub strict: Option<bool>,
    /// CI artifact path for the base snapshot.
    pub base_artifact: Option<String>,
    /// CI artifact path for the head snapshot.
    pub head_artifact: Option<String>,
    /// `worktree` to synthesize the head snapshot from the working tree.
    pub synthetic_head: Option<String>,
}

pub async fn run(state: &AppState, args: ReviewArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut argv = vec!["review".to_string(), args.op.as_str().to_string()];
    if let Some(base_ref) = args.base_ref.as_deref() {
        argv.push("--base-ref".into());
        argv.push(base_ref.to_string());
    }
    if let Some(head_ref) = args.head_ref.as_deref() {
        argv.push("--head-ref".into());
        argv.push(head_ref.to_string());
    }
    if let Some(policy) = args.policy_file.as_deref() {
        argv.push("--policy-file".into());
        argv.push(super::common::exact_file_arg(&repo, policy)?);
    }
    if args.strict.unwrap_or(false) {
        argv.push("--strict".into());
    }
    if let Some(artifact) = args.base_artifact.as_deref() {
        argv.push("--base-artifact".into());
        argv.push(super::common::exact_file_arg(&repo, artifact)?);
    }
    if let Some(artifact) = args.head_artifact.as_deref() {
        argv.push("--head-artifact".into());
        argv.push(super::common::exact_file_arg(&repo, artifact)?);
    }
    if let Some(synthetic) = args.synthetic_head.as_deref() {
        argv.push("--synthetic-head".into());
        argv.push(synthetic.to_string());
    }
    if matches!(args.op, ReviewOp::Export) {
        argv.push("--stdout".into());
    }

    let executed = super::common::execute(state, &repo, &argv, "review").await?;
    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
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

impl ReviewOp {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Paths => "paths",
            Self::Check => "check",
            Self::Export => "export",
        }
    }
}
