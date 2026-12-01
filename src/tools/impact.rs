//! `rgctl_impact`: blast-radius analysis.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize, JsonSchema)]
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
    /// 1-based definition line to disambiguate overloads.
    pub line: Option<usize>,
    /// Label impact nodes using boundary catalogs (REST, messaging, etc.).
    #[serde(default)]
    pub classify_boundary: Option<bool>,
    /// Restrict boundary classification to kinds/methods (e.g. `REST_ENDPOINT`, `POST`).
    pub boundary: Option<Vec<String>>,
}

pub async fn run(
    state: &AppState,
    args: ImpactArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    let argv = build_argv(&repo, &args, &mut warnings)?;

    let executed =
        super::common::execute_cancellable(state, &repo, &argv, "blast-radius", cancel).await?;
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

pub fn build_argv(
    repo: &Repo,
    args: &ImpactArgs,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>, ToolError> {
    if args.symbol.trim().is_empty() {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            "symbol must not be empty",
        ));
    }

    let mut argv = vec!["blast-radius".to_string(), args.symbol.clone()];
    if let Some(depth) = args.depth {
        argv.push("--depth".into());
        argv.push(super::common::clamp_depth(Some(depth), 5, warnings).to_string());
    }
    if let Some(class) = args.class.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--class".into());
        argv.push(class.to_string());
    }
    if let Some(file) = args.file.as_deref() {
        argv.push("--file".into());
        argv.push(super::common::file_arg(repo, file)?);
    }
    if let Some(line) = args.line {
        argv.push("--line".into());
        argv.push(line.to_string());
    }
    if args.summary.unwrap_or(false) {
        argv.push("--summary".into());
    }
    if args.with_slices.unwrap_or(false) {
        argv.push("--with-slices".into());
    }
    if args.classify_boundary.unwrap_or(false) {
        argv.push("--classify-boundary".into());
    }
    for kind in args.boundary.iter().flatten() {
        if !kind.trim().is_empty() {
            argv.push("--boundary".into());
            argv.push(kind.trim().to_string());
        }
    }

    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impact_emits_boundary_and_line_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo {
            name: "demo".into(),
            path: tmp.path().to_path_buf(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        };
        let args = ImpactArgs {
            symbol: "CartService::clearCart".into(),
            line: Some(88),
            classify_boundary: Some(true),
            boundary: Some(vec!["REST_ENDPOINT".into(), "POST".into()]),
            summary: Some(true),
            ..Default::default()
        };
        let mut warnings = Vec::new();
        let argv = build_argv(&repo, &args, &mut warnings).unwrap();
        assert_eq!(argv[0], "blast-radius");
        assert!(argv.windows(2).any(|w| w == ["--line", "88"]));
        assert!(argv.contains(&"--classify-boundary".to_string()));
        assert!(
            argv.windows(2)
                .any(|w| w == ["--boundary", "REST_ENDPOINT"])
        );
        assert!(argv.windows(2).any(|w| w == ["--boundary", "POST"]));
        assert!(argv.contains(&"--summary".to_string()));
    }
}
