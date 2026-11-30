//! Helpers shared by tool handlers.

use serde_json::Value;

use crate::envelope::normalize_schema_version;
use crate::error::{ToolError, recovery_tool};
use crate::registry::{PathError, Repo, repo_path};
use crate::runner::{RunError, Runner};
use crate::state::AppState;

pub struct Executed {
    pub data: Value,
    pub command: String,
    pub schema_version: String,
    pub duration_ms: u64,
}

pub async fn execute(
    state: &AppState,
    repo: &Repo,
    argv: &[String],
    fallback_command: &str,
) -> Result<Executed, ToolError> {
    let output = state
        .runner
        .run_json(repo, argv)
        .await
        .map_err(|error| run_error(&state.runner, repo, error))?;
    if !output.success() {
        return Err(output.to_tool_error().repo(&repo.name));
    }
    let data = output
        .payload()
        .cloned()
        .ok_or_else(|| ToolError::new("PARSE_ERROR", "rgctl returned no JSON payload"))?;
    let command = data
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or(fallback_command)
        .to_string();
    let schema_version = normalize_schema_version(data.get("schema_version"));
    Ok(Executed {
        data,
        command,
        schema_version,
        duration_ms: output.duration_ms,
    })
}

pub fn run_error(runner: &Runner, repo: &Repo, error: RunError) -> ToolError {
    let code = match &error {
        RunError::Spawn(_) => "RGCTL_SPAWN_FAILED",
        RunError::Timeout => "RGCTL_TIMEOUT",
        RunError::OutputTooLarge { .. } => "OUTPUT_TOO_LARGE",
        RunError::Parse(_) => "PARSE_ERROR",
        RunError::Failed { .. } => "RGCTL_FAILED",
        RunError::VersionTooOld { .. } => "RGCTL_VERSION_UNSUPPORTED",
        RunError::NotFound(_) => "RGCTL_NOT_FOUND",
    };
    let mut tool_error = ToolError::new(code, error.to_string()).repo(&repo.name);

    match error {
        RunError::OutputTooLarge { bytes, cap } => {
            tool_error = tool_error.recovery(recovery_tool(
                "rgctl_query",
                serde_json::json!({ "repo": repo.name, "limit": 20 }),
                Some(format!(
                    "rgctl produced {bytes} bytes (cap {cap}); lower `limit` or run the CLI directly"
                )),
            ));
        }
        RunError::Timeout => {
            tool_error = tool_error.recovery(recovery_tool(
                "rgctl_status",
                serde_json::json!({ "repo": repo.name }),
                Some(format!(
                    "query timed out after {:?}; the repo may need a smaller query",
                    runner.default_timeout()
                )),
            ));
        }
        RunError::NotFound(_) => {
            tool_error = tool_error.recovery(serde_json::json!({
                "cli": "install rgctl >= 0.4.9 from https://rgctl.io/install.sh and ensure it is on PATH"
            }));
        }
        _ => {}
    }
    tool_error
}

pub fn missing_osv_error(repo: &Repo) -> ToolError {
    ToolError::new(
        "MISSING_OSV_REPORT",
        "no OSV report found; fetch OSV data first",
    )
    .repo(&repo.name)
    .recovery(recovery_tool(
        "rgctl_vuln",
        serde_json::json!({ "repo": repo.name, "op": "fetch" }),
        Some(format!("cd {} && rgctl vuln fetch", repo.path.display())),
    ))
}

pub fn cfg_missing_error(repo: &Repo) -> ToolError {
    ToolError::new(
        "CFG_NOT_INDEXED",
        "this operation requires a prebuilt CFG/PDG archive",
    )
    .repo(&repo.name)
    .recovery(recovery_tool(
        "rgctl_index",
        serde_json::json!({ "repo": repo.name, "mode": "full" }),
        Some(format!(
            "cd {} && rgctl discover . --with-cfg",
            repo.path.display()
        )),
    ))
}

/// A `--file` argument may be an exact path or a glob. Exact paths are
/// canonicalized and required to stay inside the repo. Globs are rejected if
/// absolute or if they contain `..` components.
pub fn file_arg(repo: &Repo, input: &str) -> Result<String, ToolError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            "--file must not be empty",
        ));
    }

    let is_glob =
        input.contains('*') || input.contains('?') || input.contains('[') || input.contains('{');
    if is_glob {
        let path = std::path::Path::new(input);
        if path.is_absolute()
            || path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(ToolError::new(
                "PATH_ESCAPES_REPO",
                format!("glob must stay inside the repository: {input}"),
            )
            .repo(&repo.name));
        }
        return Ok(input.to_string());
    }

    repo_path(repo, input)
        .map(|path| path.display().to_string())
        .map_err(|error| path_error(repo, error))
}

pub fn exact_file_arg(repo: &Repo, input: &str) -> Result<String, ToolError> {
    repo_path(repo, input)
        .map(|path| path.display().to_string())
        .map_err(|error| path_error(repo, error))
}

pub fn path_error(repo: &Repo, error: PathError) -> ToolError {
    ToolError::new("PATH_ESCAPES_REPO", error.to_string()).repo(&repo.name)
}

pub fn clamp_limit(limit: Option<u32>, default: u32) -> u32 {
    limit.unwrap_or(default).clamp(1, 500)
}

pub fn clamp_depth(depth: Option<u32>, default: u32) -> u32 {
    depth.unwrap_or(default).clamp(1, 10)
}

pub fn stale_warnings(index: Option<&crate::envelope::IndexInfo>) -> Vec<String> {
    match index {
        Some(index) if !index.current => vec![format!(
            "index is stale ({} dirty file(s)); run rgctl_index(mode=\"update\")",
            index.dirty_files.unwrap_or(0)
        )],
        _ => Vec::new(),
    }
}
