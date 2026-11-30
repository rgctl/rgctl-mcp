//! `rgctl_status`: index state, capabilities, and staleness.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::config::now_rfc3339;
use crate::envelope::{Envelope, IndexInfo};
use crate::error::ToolError;
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatusArgs {
    /// Registered repo name, alias, or path. Defaults to cwd / configured default.
    pub repo: Option<String>,
    /// Re-run status even when a cached freshness record exists.
    #[serde(default)]
    pub refresh: Option<bool>,
}

pub async fn run(state: &AppState, args: StatusArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    let _refresh = args.refresh; // status is always re-run; kept for schema compatibility
    let (payload, info) = fetch_status(state, &repo).await?;
    let mut warnings = Vec::new();
    let missing = payload.get("status").and_then(Value::as_str) == Some("missing");
    if missing {
        warnings.push("repository is not indexed; run rgctl_index(mode=\"discover\")".to_string());
    } else {
        if let Some(info) = &info {
            if !info.current {
                warnings.push(format!(
                    "index is stale ({} dirty file(s)); run rgctl_index(mode=\"update\")",
                    info.dirty_files.unwrap_or(0)
                ));
            }
        }
        let capabilities = payload.get("capabilities");
        let cfg_ready = capabilities
            .and_then(|caps| caps.get("cfg_cpg"))
            .and_then(|cfg| cfg.get("ready"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let semantic_ready = capabilities
            .and_then(|caps| caps.get("semantic_index"))
            .and_then(|semantic| semantic.get("ready"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !cfg_ready || !semantic_ready {
            warnings.push(
                "index is not full-profile (CFG/PDG or semantic index missing); run rgctl_index(mode=\"full\")"
                    .to_string(),
            );
        }
    }
    let data = payload.clone();
    let command = data
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("status")
        .to_string();
    let schema_version = crate::envelope::normalize_schema_version(data.get("schema_version"));
    let duration_ms = 0;

    Ok(Json(state.envelope(
        &repo,
        &command,
        &schema_version,
        duration_ms,
        data,
        warnings,
        None,
    )))
}

/// Run `rgctl status` and interpret the missing-snapshot double-document case.
pub async fn fetch_status(
    state: &AppState,
    repo: &Repo,
) -> Result<(Value, Option<IndexInfo>), ToolError> {
    let argv = vec!["status".to_string()];
    let output = state
        .runner
        .run_json(repo, &argv)
        .await
        .map_err(|error| super::common::run_error(&state.runner, repo, error))?;

    if output.is_missing_status() {
        let payload = output
            .docs
            .first()
            .cloned()
            .ok_or_else(|| ToolError::new("PARSE_ERROR", "missing status payload"))?;
        let info = IndexInfo {
            checked_at: now_rfc3339(),
            current: false,
            dirty_files: payload.get("dirty_files").and_then(Value::as_u64),
        };
        state.cache_index(repo, info.clone());
        return Ok((payload, Some(info)));
    }

    if !output.success() {
        return Err(output.to_tool_error().repo(&repo.name));
    }

    let payload = output
        .payload()
        .cloned()
        .ok_or_else(|| ToolError::new("PARSE_ERROR", "status returned no payload"))?;
    let info = IndexInfo {
        checked_at: now_rfc3339(),
        current: payload
            .get("index_current")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        dirty_files: payload.get("dirty_files").and_then(Value::as_u64),
    };
    state.cache_index(repo, info.clone());
    Ok((payload, Some(info)))
}
