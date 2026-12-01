//! `rgctl_flow`: slices, CFG/PDG inspection, and CPG façades.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowOp {
    Slice,
    Inspect,
    Cpg,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowDirection {
    Backward,
    Forward,
}

impl FlowDirection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Backward => "backward",
            Self::Forward => "forward",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InspectLayer {
    Cfg,
    Pdg,
    Dom,
}

impl InspectLayer {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cfg => "cfg",
            Self::Pdg => "pdg",
            Self::Dom => "dom",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CpgSub {
    Status,
    Function,
    Calls,
    Flows,
    Mutations,
}

impl CpgSub {
    fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Function => "function",
            Self::Calls => "calls",
            Self::Flows => "flows",
            Self::Mutations => "mutations",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FlowArgs {
    pub repo: Option<String>,
    pub op: FlowOp,
    /// slice / cpg flows: source file relative to the repo.
    pub file: Option<String>,
    pub line: Option<usize>,
    pub variable: Option<String>,
    pub function: Option<String>,
    /// Traversal direction: backward | forward.
    pub direction: Option<FlowDirection>,
    #[serde(default)]
    pub with_alias: Option<bool>,
    #[serde(default)]
    pub taint: Option<bool>,
    /// inspect / cpg function/calls.
    pub symbol: Option<String>,
    /// inspect layer: cfg | pdg | dom.
    pub layer: Option<InspectLayer>,
    pub class: Option<String>,
    /// cpg subcommand: status | function | calls | flows | mutations.
    pub sub: Option<CpgSub>,
    /// cpg mutations type name.
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub member: Option<String>,
}

pub async fn run(
    state: &AppState,
    args: FlowArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let argv = build_argv(&repo, &args)?;

    let executed = super::common::execute_cancellable(state, &repo, &argv, "flow", cancel).await?;
    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    if matches!(args.op, FlowOp::Slice)
        || (matches!(args.op, FlowOp::Cpg) && matches!(args.sub, Some(CpgSub::Flows)))
    {
        warnings.push(
            "this command may lazily append a per-function CFG/PDG archive under .rgctl/analysis/"
                .to_string(),
        );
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

pub fn build_argv(repo: &Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
    match args.op {
        FlowOp::Slice => slice_argv(repo, args),
        FlowOp::Inspect => inspect_argv(repo, args),
        FlowOp::Cpg => cpg_argv(repo, args),
    }
}

fn slice_argv(repo: &Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
    let file = required(&args.file, "file is required for slice")?;
    let line = args
        .line
        .ok_or_else(|| ToolError::new("INVALID_ARGUMENT", "line is required for slice"))?;
    let variable = required(&args.variable, "variable is required for slice")?;

    let mut argv = vec![
        "slice".to_string(),
        super::common::exact_file_arg(repo, file)?,
        "--line".to_string(),
        line.to_string(),
        "--variable".to_string(),
        variable.to_string(),
    ];
    if let Some(function) = args.function.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--function".into());
        argv.push(function.to_string());
    }
    if let Some(direction) = args.direction {
        argv.push("--direction".into());
        argv.push(direction.as_str().to_string());
    }
    if args.with_alias.unwrap_or(false) {
        argv.push("--with-alias".into());
    }
    if args.taint.unwrap_or(false) {
        argv.push("--taint".into());
    }
    Ok(argv)
}

fn inspect_argv(repo: &Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
    let symbol = required(&args.symbol, "symbol is required for inspect")?;
    let layer = args.layer.unwrap_or(InspectLayer::Cfg);
    let mut argv = vec!["inspect".to_string(), symbol.to_string()];
    if let Some(class) = args.class.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--class".into());
        argv.push(class.to_string());
    }
    if let Some(file) = args.file.as_deref() {
        argv.push("--file".into());
        argv.push(super::common::file_arg(repo, file)?);
    }
    argv.push(layer.as_str().to_string());
    Ok(argv)
}

fn cpg_argv(repo: &Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
    let sub = args.sub.unwrap_or(CpgSub::Status);
    let mut argv = vec!["cpg".to_string(), sub.as_str().to_string()];

    match sub {
        CpgSub::Status => {}
        CpgSub::Function | CpgSub::Calls => {
            let symbol = required(&args.symbol, "symbol is required for cpg function/calls")?;
            argv.push(symbol.to_string());
            if let Some(class) = args.class.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--class".into());
                argv.push(class.to_string());
            }
            if let Some(file) = args.file.as_deref() {
                argv.push("--file".into());
                argv.push(super::common::file_arg(repo, file)?);
            }
        }
        CpgSub::Flows => {
            let file = required(&args.file, "file is required for cpg flows")?;
            let line = args.line.ok_or_else(|| {
                ToolError::new("INVALID_ARGUMENT", "line is required for cpg flows")
            })?;
            let variable = required(&args.variable, "variable is required for cpg flows")?;
            argv.push(super::common::exact_file_arg(repo, file)?);
            argv.push("--line".into());
            argv.push(line.to_string());
            argv.push("--variable".into());
            argv.push(variable.to_string());
            if let Some(function) = args.function.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--function".into());
                argv.push(function.to_string());
            }
            if let Some(direction) = args.direction {
                argv.push("--direction".into());
                argv.push(direction.as_str().to_string());
            }
            if args.with_alias.unwrap_or(false) {
                argv.push("--with-alias".into());
            }
        }
        CpgSub::Mutations => {
            let type_name = required(&args.type_name, "type is required for cpg mutations")?;
            argv.push("--type".into());
            argv.push(type_name.to_string());
            if let Some(member) = args.member.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--member".into());
                argv.push(member.to_string());
            }
        }
    }
    Ok(argv)
}

fn required<'a>(value: &'a Option<String>, message: &str) -> Result<&'a str, ToolError> {
    value
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ToolError::new("INVALID_ARGUMENT", message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn flow_builds_slice_inspect_and_cpg_argvs() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("lib.rs"), "fn f() {}").unwrap();
        let repo = Repo {
            name: "demo".into(),
            path: tmp.path().canonicalize().unwrap(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        };

        let slice = FlowArgs {
            repo: None,
            op: FlowOp::Slice,
            file: Some("src/lib.rs".into()),
            line: Some(1),
            variable: Some("x".into()),
            function: Some("f".into()),
            direction: Some(FlowDirection::Forward),
            with_alias: Some(true),
            taint: Some(true),
            symbol: None,
            layer: None,
            class: None,
            sub: None,
            type_name: None,
            member: None,
        };
        let argv = build_argv(&repo, &slice).unwrap();
        assert_eq!(argv[0], "slice");
        assert!(argv.windows(2).any(|w| w == ["--direction", "forward"]));
        assert!(argv.contains(&"--with-alias".to_string()));
        assert!(argv.contains(&"--taint".to_string()));

        let inspect = FlowArgs {
            repo: None,
            op: FlowOp::Inspect,
            file: Some("lib.rs".into()),
            line: None,
            variable: None,
            function: None,
            direction: None,
            with_alias: None,
            taint: None,
            symbol: Some("f".into()),
            layer: Some(InspectLayer::Pdg),
            class: None,
            sub: None,
            type_name: None,
            member: None,
        };
        let argv = build_argv(&repo, &inspect).unwrap();
        assert_eq!(argv[0], "inspect");
        assert_eq!(argv.last().map(String::as_str), Some("pdg"));

        let cpg = FlowArgs {
            repo: None,
            op: FlowOp::Cpg,
            file: None,
            line: None,
            variable: None,
            function: None,
            direction: None,
            with_alias: None,
            taint: None,
            symbol: None,
            layer: None,
            class: None,
            sub: Some(CpgSub::Mutations),
            type_name: Some("Order".into()),
            member: Some("total".into()),
        };
        let argv = build_argv(&repo, &cpg).unwrap();
        assert_eq!(
            argv,
            vec!["cpg", "mutations", "--type", "Order", "--member", "total"]
        );
    }
}
