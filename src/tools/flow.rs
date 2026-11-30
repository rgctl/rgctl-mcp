//! `rgctl_flow`: slices, CFG/PDG inspection, and CPG façades.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowOp {
    Slice,
    Inspect,
    Cpg,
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
    /// backward | forward
    pub direction: Option<String>,
    #[serde(default)]
    pub with_alias: Option<bool>,
    #[serde(default)]
    pub taint: Option<bool>,
    /// inspect / cpg function/calls.
    pub symbol: Option<String>,
    /// inspect layer: cfg | pdg | dom.
    pub layer: Option<String>,
    pub class: Option<String>,
    /// cpg subcommand: status | function | calls | flows | mutations.
    pub sub: Option<String>,
    /// cpg mutations type name.
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub member: Option<String>,
}

pub async fn run(state: &AppState, args: FlowArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let argv = match args.op {
        FlowOp::Slice => slice_argv(&repo, &args)?,
        FlowOp::Inspect => inspect_argv(&repo, &args)?,
        FlowOp::Cpg => cpg_argv(&repo, &args)?,
    };

    let executed = super::common::execute(state, &repo, &argv, "flow").await?;
    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    if matches!(args.op, FlowOp::Slice | FlowOp::Cpg) {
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

fn slice_argv(repo: &crate::registry::Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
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
    if let Some(function) = args.function.as_deref() {
        argv.push("--function".into());
        argv.push(function.to_string());
    }
    if let Some(direction) = args.direction.as_deref() {
        argv.push("--direction".into());
        argv.push(direction.to_string());
    }
    if args.with_alias.unwrap_or(false) {
        argv.push("--with-alias".into());
    }
    if args.taint.unwrap_or(false) {
        argv.push("--taint".into());
    }
    Ok(argv)
}

fn inspect_argv(repo: &crate::registry::Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
    let symbol = required(&args.symbol, "symbol is required for inspect")?;
    let layer = args.layer.as_deref().unwrap_or("cfg");
    if !matches!(layer, "cfg" | "pdg" | "dom") {
        return Err(ToolError::new(
            "INVALID_ARGUMENT",
            "layer must be cfg, pdg, or dom",
        ));
    }
    let mut argv = vec!["inspect".to_string(), symbol.to_string()];
    if let Some(class) = args.class.as_deref() {
        argv.push("--class".into());
        argv.push(class.to_string());
    }
    if let Some(file) = args.file.as_deref() {
        argv.push("--file".into());
        argv.push(super::common::file_arg(repo, file)?);
    }
    argv.push(layer.to_string());
    Ok(argv)
}

fn cpg_argv(repo: &crate::registry::Repo, args: &FlowArgs) -> Result<Vec<String>, ToolError> {
    let sub = args.sub.as_deref().unwrap_or("status");
    let mut argv = vec!["cpg".to_string(), sub.to_string()];

    match sub {
        "status" => {}
        "function" | "calls" => {
            let symbol = required(&args.symbol, "symbol is required for cpg function/calls")?;
            argv.push(symbol.to_string());
            if let Some(class) = args.class.as_deref() {
                argv.push("--class".into());
                argv.push(class.to_string());
            }
            if let Some(file) = args.file.as_deref() {
                argv.push("--file".into());
                argv.push(super::common::file_arg(repo, file)?);
            }
        }
        "flows" => {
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
            if let Some(function) = args.function.as_deref() {
                argv.push("--function".into());
                argv.push(function.to_string());
            }
            if let Some(direction) = args.direction.as_deref() {
                argv.push("--direction".into());
                argv.push(direction.to_string());
            }
            if args.with_alias.unwrap_or(false) {
                argv.push("--with-alias".into());
            }
        }
        "mutations" => {
            let type_name = required(&args.type_name, "type is required for cpg mutations")?;
            argv.push("--type".into());
            argv.push(type_name.to_string());
            if let Some(member) = args.member.as_deref() {
                argv.push("--member".into());
                argv.push(member.to_string());
            }
        }
        other => {
            return Err(ToolError::new(
                "INVALID_ARGUMENT",
                format!("unsupported cpg subcommand: {other}"),
            ));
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
