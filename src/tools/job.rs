//! `rgctl_job`: poll, read logs, read results, or cancel index jobs.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    Status,
    Logs,
    Result,
    Cancel,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct JobArgs {
    pub job_id: String,
    pub action: JobAction,
    /// Maximum log tail in bytes (default 8192, max 65536).
    pub tail_bytes: Option<u64>,
}

pub async fn run(state: &AppState, args: JobArgs) -> Result<Json<Envelope>, ToolError> {
    let mut record = state
        .jobs
        .get(&args.job_id)
        .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("no job {}", args.job_id)))?;
    let registry = state.registry();
    let repo = registry.get(&record.repo).cloned().unwrap_or_else(|| Repo {
        name: record.repo.clone(),
        path: std::env::current_dir().unwrap_or_else(|_| ".".into()),
        aliases: Vec::new(),
        tags: Vec::new(),
        pinned: false,
        workspace: false,
    });

    let mut warnings = Vec::new();
    let data = match args.action {
        JobAction::Status => serde_json::to_value(&record)
            .map_err(|error| ToolError::new("JOB_FAILED", error.to_string()))?,
        JobAction::Logs => {
            let bytes = match args.tail_bytes {
                Some(requested) => {
                    let clamped = requested.clamp(256, 65536);
                    if clamped != requested {
                        warnings.push(format!(
                            "parameter `tail_bytes`={requested} was clamped to {clamped} (allowed range 256..=65536)"
                        ));
                    }
                    clamped
                }
                None => 8192,
            };
            let logs = state.jobs.logs(&args.job_id, bytes).await?;
            json!({
                "job_id": args.job_id,
                "status": record.status,
                "tail_bytes": bytes,
                "logs": logs,
            })
        }
        JobAction::Result => {
            let result = state.jobs.result(&args.job_id).await?;
            json!({
                "job_id": args.job_id,
                "status": record.status,
                "result": result,
            })
        }
        JobAction::Cancel => {
            record = state.jobs.cancel(&args.job_id)?;
            serde_json::to_value(&record)
                .map_err(|error| ToolError::new("JOB_FAILED", error.to_string()))?
        }
    };

    if record.status == "running" {
        warnings.push("job is still running; poll again with action=status".into());
    }

    Ok(Json(
        state.envelope(&repo, "job", "1", 0, data, warnings, None),
    ))
}
