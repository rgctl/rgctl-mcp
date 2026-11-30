//! `rgctl_repos`: registry discovery.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReposArgs {
    /// Also run `rgctl status` for each repo (slower; walks the working tree).
    #[serde(default)]
    pub include_status: Option<bool>,
}

pub async fn run(state: &AppState, args: ReposArgs) -> Result<Json<Envelope>, ToolError> {
    let include_status = args.include_status.unwrap_or(false);
    let mut rows = Vec::new();

    for repo in state.registry.repos() {
        let mut row = json!({
            "name": repo.name,
            "path": repo.path.display().to_string(),
            "aliases": repo.aliases,
            "tags": repo.tags,
            "pinned": repo.pinned,
            "indexed": repo.is_indexed(),
            "artifact_dir": repo.artifact_dir().display().to_string(),
        });

        if include_status {
            match super::status::fetch_status(state, repo).await {
                Ok((payload, _info)) => {
                    row["status"] = payload;
                }
                Err(error) => {
                    row["status_error"] = json!({
                        "error_code": error.code,
                        "message": error.message,
                    });
                }
            }
        }
        rows.push(row);
    }

    let mut warnings = state.registry.warnings.clone();
    if rows.is_empty() {
        warnings.push("no repositories registered; run `rgctl-mcp add .`".to_string());
    }

    let data = json!({
        "repos": rows,
        "default": state.registry.default_name(),
        "pinned": state.registry.pinned_name(),
        "candidates": state.registry.candidates(),
    });

    Ok(Json(state.envelope(
        &stub_repo(state),
        "repos",
        "1",
        0,
        data,
        warnings,
        None,
    )))
}

pub fn stub_repo(state: &AppState) -> crate::registry::Repo {
    state
        .registry
        .repos()
        .first()
        .cloned()
        .unwrap_or_else(|| crate::registry::Repo {
            name: "none".to_string(),
            path: std::env::current_dir().unwrap_or_else(|_| ".".into()),
            aliases: Vec::new(),
            tags: Vec::new(),
            pinned: false,
        })
}
