//! `rgctl_insights`: semantic search, clones, communities, metrics.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightsOp {
    Semantic,
    Clones,
    Communities,
    Metrics,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InsightsArgs {
    pub repo: Option<String>,
    pub op: InsightsOp,
    /// Natural-language query for semantic search.
    pub query: Option<String>,
    pub limit: Option<u32>,
    /// clones mode: exact | bloom | fragment.
    pub mode: Option<String>,
    pub min_loc: Option<u32>,
    #[serde(default)]
    pub pagerank: Option<bool>,
    #[serde(default)]
    pub betweenness: Option<bool>,
    #[serde(default)]
    pub communities: Option<bool>,
    #[serde(default)]
    pub churn: Option<bool>,
    #[serde(default)]
    pub include_tests: Option<bool>,
}

pub async fn run(state: &AppState, args: InsightsArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut argv = match args.op {
        InsightsOp::Semantic => {
            let query = args
                .query
                .as_deref()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ToolError::new("INVALID_ARGUMENT", "query is required"))?;
            vec![
                "semantic".to_string(),
                "query".to_string(),
                query.to_string(),
                "--limit".to_string(),
                super::common::clamp_limit(args.limit, 20).to_string(),
            ]
        }
        InsightsOp::Clones => {
            let mut argv = vec![
                "clones".to_string(),
                "--no-write".to_string(),
                "--mode".to_string(),
                args.mode.clone().unwrap_or_else(|| "exact".to_string()),
            ];
            argv.push("--min-loc".into());
            argv.push(args.min_loc.unwrap_or(5).clamp(1, 500).to_string());
            argv
        }
        InsightsOp::Communities => vec!["communities".to_string(), "list".to_string()],
        InsightsOp::Metrics => {
            let mut argv = vec!["metrics".to_string()];
            let mut any = false;
            if args.pagerank.unwrap_or(false) {
                argv.push("--pagerank".into());
                any = true;
            }
            if args.betweenness.unwrap_or(false) {
                argv.push("--betweenness".into());
                any = true;
            }
            if args.communities.unwrap_or(false) {
                argv.push("--communities".into());
                any = true;
            }
            if args.churn.unwrap_or(false) {
                argv.push("--churn".into());
                any = true;
            }
            if args.include_tests.unwrap_or(false) {
                argv.push("--include-tests".into());
            }
            if !any {
                argv.push("--pagerank".into());
            }
            argv
        }
    };

    if matches!(args.op, InsightsOp::Clones) {
        // Safety: never let the MCP surface write clone caches.
        if !argv.iter().any(|arg| arg == "--no-write") {
            argv.push("--no-write".into());
        }
    }

    let executed = super::common::execute(state, &repo, &argv, "insights").await?;
    let warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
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
