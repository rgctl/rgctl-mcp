//! `rgctl_insights`: semantic search, clones, communities, metrics.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightsOp {
    Semantic,
    Clones,
    Communities,
    Metrics,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CloneMode {
    Exact,
    Bloom,
    Fragment,
}

impl CloneMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Bloom => "bloom",
            Self::Fragment => "fragment",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InsightsArgs {
    pub repo: Option<String>,
    pub op: InsightsOp,
    /// Natural-language query for semantic search.
    pub query: Option<String>,
    pub limit: Option<u32>,
    /// clones mode: exact | bloom | fragment.
    pub mode: Option<CloneMode>,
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

pub async fn run(
    state: &AppState,
    args: InsightsArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    let argv = build_argv(&args, &mut warnings)?;

    let executed =
        super::common::execute_cancellable(state, &repo, &argv, "insights", cancel).await?;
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

pub fn build_argv(
    args: &InsightsArgs,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>, ToolError> {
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
                super::common::clamp_limit(args.limit, 20, warnings).to_string(),
            ]
        }
        InsightsOp::Clones => {
            let min_loc = super::common::clamp_u32("min_loc", args.min_loc, 5, 1, 500, warnings);
            vec![
                "clones".to_string(),
                "--no-write".to_string(),
                "--mode".to_string(),
                args.mode.unwrap_or(CloneMode::Exact).as_str().to_string(),
                "--min-loc".to_string(),
                min_loc.to_string(),
            ]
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

    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_always_passes_no_write_and_clamps_min_loc() {
        let args = InsightsArgs {
            repo: None,
            op: InsightsOp::Clones,
            query: None,
            limit: None,
            mode: Some(CloneMode::Bloom),
            min_loc: Some(999),
            pagerank: None,
            betweenness: None,
            communities: None,
            churn: None,
            include_tests: None,
        };
        let mut warnings = Vec::new();
        let argv = build_argv(&args, &mut warnings).unwrap();
        assert!(argv.contains(&"--no-write".to_string()));
        assert!(argv.windows(2).any(|w| w == ["--mode", "bloom"]));
        assert!(argv.windows(2).any(|w| w == ["--min-loc", "500"]));
        assert_eq!(warnings.len(), 1);
    }
}
