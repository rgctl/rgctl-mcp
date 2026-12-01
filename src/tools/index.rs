//! `rgctl_index`: discover / update / semantic-index / merge as background jobs.

use std::collections::HashSet;

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::config::state_dir;
use crate::envelope::Envelope;
use crate::error::{ToolError, recovery_tool};
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IndexMode {
    /// Alias for `full`; always runs `discover . --full`.
    Discover,
    /// Always runs `discover . --full`.
    Full,
    Update,
    SemanticIndex,
    Merge,
}

impl IndexMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Discover => "discover",
            Self::Full => "full",
            Self::Update => "update",
            Self::SemanticIndex => "semantic_index",
            Self::Merge => "merge",
        }
    }
}

pub fn discover_argv() -> Vec<String> {
    vec![
        "discover".to_string(),
        ".".to_string(),
        "--full".to_string(),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IndexArgs {
    pub repo: Option<String>,
    /// `discover` and `full` both run `discover . --full`.
    pub mode: IndexMode,
    /// Language filters (supported for discover/full/update only).
    pub languages: Option<Vec<String>>,
    /// Path exclude globs (supported for discover/full/update only).
    pub exclude: Option<Vec<String>>,
    /// Workspace name for `mode=merge`.
    pub workspace: Option<String>,
}

pub fn build_single_repo_argv(args: &IndexArgs) -> Result<Vec<String>, ToolError> {
    let has_languages = args.languages.as_ref().is_some_and(|v| !v.is_empty());
    let has_exclude = args.exclude.as_ref().is_some_and(|v| !v.is_empty());

    let mut argv = match args.mode {
        // MCP-triggered discovery is always the full profile. Do not add a
        // standard/with-cfg variant here: agents depend on CFG/PDG, the
        // universe bundle, and the semantic index being present.
        IndexMode::Discover | IndexMode::Full => discover_argv(),
        IndexMode::Update => vec!["update".to_string()],
        IndexMode::SemanticIndex => {
            if has_languages || has_exclude {
                return Err(ToolError::new(
                    "INVALID_ARGUMENT",
                    "languages and exclude filters are not supported for mode=semantic_index",
                ));
            }
            vec!["semantic".to_string(), "index".to_string()]
        }
        IndexMode::Merge => {
            return Err(ToolError::new(
                "INVALID_ARGUMENT",
                "merge mode uses run_merge",
            ));
        }
    };

    if let Some(languages) = args.languages.as_ref().filter(|values| !values.is_empty()) {
        argv.push("-l".into());
        argv.push(languages.join(","));
    }
    for pattern in args.exclude.iter().flatten() {
        if !pattern.trim().is_empty() {
            argv.push("-e".into());
            argv.push(pattern.clone());
        }
    }

    Ok(argv)
}

pub async fn run(state: &AppState, args: IndexArgs) -> Result<Json<Envelope>, ToolError> {
    run_with_detach(state, args, false).await
}

pub async fn run_with_detach(
    state: &AppState,
    args: IndexArgs,
    detached: bool,
) -> Result<Json<Envelope>, ToolError> {
    if matches!(args.mode, IndexMode::Merge) {
        return run_merge(state, args, detached).await;
    }

    let repo = state.resolve_repo(args.repo.as_deref())?;
    if repo.workspace {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            format!(
                "'{}' is a merged workspace; rebuild it with mode=\"merge\" and workspace=\"{}\"",
                repo.name, repo.name
            ),
        )
        .repo(&repo.name)
        .recovery(recovery_tool(
            "rgctl_index",
            json!({ "mode": "merge", "workspace": repo.name }),
            None,
        )));
    }

    match args.mode {
        IndexMode::Update | IndexMode::SemanticIndex => state.ensure_indexed(&repo)?,
        _ => {}
    }

    let argv = build_single_repo_argv(&args)?;

    let record = if detached {
        state
            .jobs
            .start_detached(&repo, args.mode.as_str(), &argv)?
    } else {
        state.jobs.start(&repo, args.mode.as_str(), &argv)?
    };
    let data = json!({
        "job_id": record.id,
        "status": record.status,
        "mode": args.mode.as_str(),
        "repo": repo.name,
        "message": "indexing runs in the background; poll with rgctl_job",
    });

    let mut warnings = vec![
        "index jobs hold an exclusive per-repo lock; queries for this repo are blocked until it finishes"
            .to_string(),
    ];
    if matches!(args.mode, IndexMode::Discover | IndexMode::Full) {
        warnings.push(
            "discover always runs the full profile (graph + CFG/PDG + universe + semantic); expect minutes and several GB on large repos"
                .to_string(),
        );
    }

    Ok(Json(
        state.envelope(&repo, "index", "1", 0, data, warnings, None),
    ))
}

async fn run_merge(
    state: &AppState,
    args: IndexArgs,
    detached: bool,
) -> Result<Json<Envelope>, ToolError> {
    let workspace = args
        .workspace
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ToolError::new("INVALID_ARGUMENT", "workspace is required for merge"))?;
    let (config, registry) = state.snapshot();
    let entry = config.workspaces.get(workspace).ok_or_else(|| {
        ToolError::new(
            "WORKSPACE_NOT_FOUND",
            format!("no workspace '{workspace}' in config"),
        )
    })?;
    if entry.repos.is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            format!("workspace '{workspace}' has no repos"),
        ));
    }

    let mut repos = Vec::new();
    for name in &entry.repos {
        let repo = registry.get(name).ok_or_else(|| {
            ToolError::new(
                "REPO_NOT_REGISTERED",
                format!("workspace '{workspace}' references unknown repo '{name}'"),
            )
            .candidates(registry.candidates())
        })?;
        // ensure_indexed also checks whether an active index job is running for `repo`.
        state.ensure_indexed(repo)?;
        repos.push(repo.clone());
    }

    let mut basenames = HashSet::new();
    for repo in &repos {
        let name = repo
            .path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(&repo.name)
            .to_string();
        if !basenames.insert(name.clone()) {
            return Err(ToolError::new(
                "MERGE_BASENAME_COLLISION",
                format!(
                    "two workspace repos share the basename '{name}'; rgctl merge would silently collapse them"
                ),
            ));
        }
    }

    let output_dir = state_dir().join("workspaces").join(workspace);
    std::fs::create_dir_all(&output_dir).map_err(|error| {
        ToolError::new("MERGE_FAILED", format!("create workspace dir: {error}"))
    })?;
    let output_dir = crate::registry::canonical_or_self(&output_dir);

    let mut argv = vec!["merge".to_string()];
    for repo in &repos {
        argv.push(repo.path.display().to_string());
    }
    argv.push("--output-dir".into());
    argv.push(output_dir.display().to_string());

    // Lock and run against the workspace output directory rather than any single member repo.
    let workspace_repo = Repo {
        name: workspace.to_string(),
        path: output_dir.clone(),
        aliases: Vec::new(),
        tags: vec!["workspace".to_string()],
        pinned: false,
        workspace: true,
    };

    let record = if detached {
        state.jobs.start_detached(&workspace_repo, "merge", &argv)?
    } else {
        state.jobs.start(&workspace_repo, "merge", &argv)?
    };
    let data = json!({
        "job_id": record.id,
        "status": record.status,
        "workspace": workspace,
        "output_dir": output_dir.display().to_string(),
        "repos": repos.iter().map(|repo| repo.name.clone()).collect::<Vec<_>>(),
    });

    Ok(Json(state.envelope(
        &workspace_repo,
        "merge",
        "1",
        0,
        data,
        vec![
            "merged graphs expose structural queries only (no CFG/PDG/semantic); repo basenames must be unique"
                .to_string(),
        ],
        None,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_is_always_full() {
        assert_eq!(discover_argv(), vec!["discover", ".", "--full"]);
    }

    #[test]
    fn semantic_index_rejects_language_and_exclude_filters() {
        let args = IndexArgs {
            repo: None,
            mode: IndexMode::SemanticIndex,
            languages: Some(vec!["rust".into()]),
            exclude: None,
            workspace: None,
        };
        let err = build_single_repo_argv(&args).unwrap_err();
        assert_eq!(err.code(), "INVALID_ARGUMENT");
    }
}
