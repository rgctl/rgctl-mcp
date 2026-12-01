//! `rgctl_status`: index state, capabilities, and staleness.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::config::now_rfc3339;
use crate::envelope::{Envelope, IndexInfo};
use crate::error::ToolError;
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatusArgs {
    /// Registered repo name, alias, or path. Defaults to cwd / configured default.
    pub repo: Option<String>,
    /// When false and a cached status check exists, return the cached summary without re-walking the repo (default: true).
    #[serde(default)]
    pub refresh: Option<bool>,
}

pub struct FetchedStatus {
    pub payload: Value,
    pub info: Option<IndexInfo>,
    pub duration_ms: u64,
}

pub async fn run(
    state: &AppState,
    args: StatusArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    let refresh = args.refresh.unwrap_or(true);
    if !refresh {
        if let Some(cached) = state.cached_index(&repo) {
            let mut warnings = super::common::stale_warnings(Some(&cached));
            warnings.push(
                "returned cached index freshness (refresh=false); pass refresh=true for live capabilities"
                    .to_string(),
            );
            let data = serde_json::json!({
                "status": if repo.is_indexed() { "ok" } else { "missing" },
                "cached": true,
                "index_current": cached.current,
                "dirty_files": cached.dirty_files,
                "checked_at": cached.checked_at,
            });
            return Ok(Json(
                state.envelope(&repo, "status", "3", 0, data, warnings, None),
            ));
        }
    }

    let fetched = fetch_status(state, &repo, cancel).await?;
    let payload = fetched.payload;
    let info = fetched.info;
    let duration_ms = fetched.duration_ms;
    let mut warnings = Vec::new();
    let missing = payload.get("status").and_then(Value::as_str) == Some("missing");
    if missing {
        if repo.workspace {
            warnings.push(format!(
                "merged workspace is not built; run rgctl_index(mode=\"merge\", workspace=\"{}\")",
                repo.name
            ));
        } else {
            warnings
                .push("repository is not indexed; run rgctl_index(mode=\"discover\")".to_string());
        }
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
        if !repo.workspace && (!cfg_ready || !semantic_ready) {
            warnings.push(
                "index is not full-profile (CFG/PDG or semantic index missing); run rgctl_index(mode=\"full\")"
                    .to_string(),
            );
        }
    }
    let command = payload
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("status")
        .to_string();
    let schema_version = crate::envelope::normalize_schema_version(payload.get("schema_version"));

    Ok(Json(state.envelope(
        &repo,
        &command,
        &schema_version,
        duration_ms,
        payload,
        warnings,
        None,
    )))
}

/// Run `rgctl status` and interpret the missing-snapshot double-document case.
pub async fn fetch_status(
    state: &AppState,
    repo: &Repo,
    cancel: Option<CancellationToken>,
) -> Result<FetchedStatus, ToolError> {
    let argv = vec!["status".to_string()];
    let output = state
        .runner
        .run_json_cancellable(repo, &argv, cancel)
        .await
        .map_err(|error| super::common::run_error(&state.runner, repo, error))?;
    let duration_ms = output.duration_ms;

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
        return Ok(FetchedStatus {
            payload,
            info: Some(info),
            duration_ms,
        });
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
    Ok(FetchedStatus {
        payload,
        info: Some(info),
        duration_ms,
    })
}
