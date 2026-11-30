//! `rgctl_impact`: blast-radius analysis.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImpactArgs {
    pub repo: Option<String>,
    /// Symbol FQN, e.g. CartService::clearCart.
    pub symbol: String,
    pub depth: Option<u32>,
    #[serde(default)]
    pub summary: Option<bool>,
    /// Include on-demand slices; slower and may build CFG artifacts.
    #[serde(default)]
    pub with_slices: Option<bool>,
    pub class: Option<String>,
    pub file: Option<String>,
}

pub async fn run(state: &AppState, args: ImpactArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    if args.symbol.trim().is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            "symbol must not be empty",
        ));
    }

    let mut argv = vec!["blast-radius".to_string(), args.symbol.clone()];
    if let Some(depth) = args.depth {
        argv.push("--depth".into());
        argv.push(super::common::clamp_depth(Some(depth), 5).to_string());
    }
    if let Some(class) = args.class.as_deref() {
        argv.push("--class".into());
        argv.push(class.to_string());
    }
    if let Some(file) = args.file.as_deref() {
        argv.push("--file".into());
        argv.push(super::common::file_arg(&repo, file)?);
    }
    if args.summary.unwrap_or(false) {
        argv.push("--summary".into());
    }
    if args.with_slices.unwrap_or(false) {
        argv.push("--with-slices".into());
    }

    let executed = super::common::execute(state, &repo, &argv, "blast-radius").await?;
    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    if args.with_slices.unwrap_or(false) {
        warnings.push("with_slices is expensive; prefer summary=true for a first look".into());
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
