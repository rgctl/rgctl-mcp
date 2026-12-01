//! Helpers shared by tool handlers.

use serde_json::Value;

use tokio_util::sync::CancellationToken;

use crate::config::DEFAULT_MIN_RGCTL_VERSION;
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

pub async fn execute_cancellable(
    state: &AppState,
    repo: &Repo,
    argv: &[String],
    fallback_command: &str,
    cancel: Option<CancellationToken>,
) -> Result<Executed, ToolError> {
    let output = state
        .runner
        .run_json_cancellable(repo, argv, cancel)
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
        RunError::Cancelled => "REQUEST_CANCELLED",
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
                "cli": format!("install rgctl >= {DEFAULT_MIN_RGCTL_VERSION} from https://rgctl.io/install.sh and ensure it is on PATH")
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

/// A `--file` filter argument may be a basename, repo-relative path, in-repo
/// absolute path, or glob.
///
/// - `..` traversal and paths escaping the repository are rejected.
/// - Existing paths are canonicalized to prevent symlink escapes, then returned
///   as repo-relative forward-slash strings so `rgctl` segment-boundary matching
///   (PRACTICES P7) works consistently.
/// - Relative patterns/basenames that do not exist at the repo root (e.g.
///   `OrderRepo.java` or `src/**/*.rs`) are validated and passed through.
pub fn file_arg(repo: &Repo, input: &str) -> Result<String, ToolError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            "--file must not be empty",
        ));
    }

    let path = std::path::Path::new(input);
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(ToolError::new(
            "PATH_ESCAPES_REPO",
            format!("file filter must stay inside the repository: {input}"),
        )
        .repo(&repo.name));
    }

    let is_glob =
        input.contains('*') || input.contains('?') || input.contains('[') || input.contains('{');
    if is_glob {
        if path.is_absolute() || input.starts_with('~') {
            return Err(ToolError::new(
                "PATH_ESCAPES_REPO",
                format!("glob must stay inside the repository: {input}"),
            )
            .repo(&repo.name));
        }
        return Ok(input.replace('\\', "/"));
    }

    if path.is_absolute() || input.starts_with('~') {
        let canonical = repo_path(repo, input).map_err(|error| path_error(repo, error))?;
        return Ok(to_repo_relative(repo, &canonical));
    }

    let candidate = repo.path.join(path);
    if candidate.exists() {
        let canonical = repo_path(repo, input).map_err(|error| path_error(repo, error))?;
        return Ok(to_repo_relative(repo, &canonical));
    }

    let normalized = input.replace('\\', "/");
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    Ok(normalized.to_string())
}

fn to_repo_relative(repo: &Repo, canonical: &std::path::Path) -> String {
    let rel = canonical.strip_prefix(&repo.path).unwrap_or(canonical);
    rel.to_string_lossy().replace('\\', "/")
}

pub fn exact_file_arg(repo: &Repo, input: &str) -> Result<String, ToolError> {
    repo_path(repo, input)
        .map(|path| path.display().to_string())
        .map_err(|error| path_error(repo, error))
}

pub fn path_error(repo: &Repo, error: PathError) -> ToolError {
    let code = match error {
        PathError::Missing(_) => "PATH_NOT_FOUND",
        PathError::Escapes(_) => "PATH_ESCAPES_REPO",
        PathError::NotAllowed(_) => "PATH_NOT_ALLOWED",
    };
    ToolError::new(code, error.to_string()).repo(&repo.name)
}

pub fn clamp_limit(limit: Option<u32>, default: u32, warnings: &mut Vec<String>) -> u32 {
    clamp_u32("limit", limit, default, 1, 500, warnings)
}

pub fn clamp_depth(depth: Option<u32>, default: u32, warnings: &mut Vec<String>) -> u32 {
    clamp_u32("depth", depth, default, 1, 10, warnings)
}

pub fn clamp_u32(
    name: &str,
    value: Option<u32>,
    default: u32,
    min: u32,
    max: u32,
    warnings: &mut Vec<String>,
) -> u32 {
    match value {
        Some(requested) => {
            let clamped = requested.clamp(min, max);
            if clamped != requested {
                warnings.push(format!(
                    "parameter `{name}`={requested} was clamped to {clamped} (allowed range {min}..={max})"
                ));
            }
            clamped
        }
        None => default,
    }
}

pub fn clamp_usize(
    name: &str,
    value: Option<usize>,
    default: usize,
    min: usize,
    max: usize,
    warnings: &mut Vec<String>,
) -> usize {
    match value {
        Some(requested) => {
            let clamped = requested.clamp(min, max);
            if clamped != requested {
                warnings.push(format!(
                    "parameter `{name}`={requested} was clamped to {clamped} (allowed range {min}..={max})"
                ));
            }
            clamped
        }
        None => default,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_repo(root: &std::path::Path) -> Repo {
        Repo {
            name: "demo".into(),
            path: root.canonicalize().unwrap(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        }
    }

    #[test]
    fn file_arg_normalizes_in_repo_paths_and_allows_basenames_and_globs() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src/repo")).unwrap();
        let file = repo_root.join("src/repo/OrderRepo.java");
        fs::write(&file, "class OrderRepo {}").unwrap();
        let repo = test_repo(&repo_root);

        assert_eq!(
            file_arg(&repo, "src/repo/OrderRepo.java").unwrap(),
            "src/repo/OrderRepo.java"
        );
        assert_eq!(
            file_arg(&repo, file.to_str().unwrap()).unwrap(),
            "src/repo/OrderRepo.java"
        );
        assert_eq!(file_arg(&repo, "OrderRepo.java").unwrap(), "OrderRepo.java");
        assert_eq!(file_arg(&repo, "src/**/*.java").unwrap(), "src/**/*.java");
    }

    #[test]
    fn file_arg_rejects_traversal_and_outside_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, "secret").unwrap();
        let repo = test_repo(&repo_root);

        let err = file_arg(&repo, "../secret.txt").unwrap_err();
        assert_eq!(err.code(), "PATH_ESCAPES_REPO");

        let err = file_arg(&repo, outside.to_str().unwrap()).unwrap_err();
        assert_eq!(err.code(), "PATH_ESCAPES_REPO");

        let err = exact_file_arg(&repo, "missing.rs").unwrap_err();
        assert_eq!(err.code(), "PATH_NOT_FOUND");
    }

    #[test]
    fn clamping_emits_warning_only_when_value_changes() {
        let mut warnings = Vec::new();
        assert_eq!(clamp_limit(Some(50), 50, &mut warnings), 50);
        assert!(warnings.is_empty());

        assert_eq!(clamp_limit(Some(999), 50, &mut warnings), 500);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("limit"));

        assert_eq!(clamp_depth(Some(99), 1, &mut warnings), 10);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[1].contains("depth"));
    }
}
