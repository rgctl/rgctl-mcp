//! `rgctl_query`: find / callers / callees / relations / inventory.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QueryOp {
    Find,
    Callers,
    Callees,
    Relations,
    Inventory,
}

impl QueryOp {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Find => "find",
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Relations => "relations",
            Self::Inventory => "inventory",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct QueryArgs {
    pub repo: Option<String>,
    pub op: QueryOp,
    /// Symbol name for callers/callees/relations.
    pub symbol: Option<String>,
    /// Name pattern for find.
    pub pattern: Option<String>,
    /// Node type filter, e.g. function, class, import.
    #[serde(rename = "type")]
    pub type_filter: Option<String>,
    pub class: Option<String>,
    /// File path or glob; must stay inside the repository.
    pub file: Option<String>,
    /// Edge type for relations, e.g. calls, depends_on, injects.
    pub edge: Option<String>,
    pub direction: Option<String>,
    /// Inventory dimension: type, edge, lang, file, community, import-prefix.
    pub by: Option<String>,
    pub depth: Option<u32>,
    pub limit: Option<u32>,
    #[serde(default)]
    pub count_only: Option<bool>,
}

pub async fn run(state: &AppState, args: QueryArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut argv = vec![args.op.as_str().to_string()];
    let limit = super::common::clamp_limit(args.limit, 50);

    match args.op {
        QueryOp::Find => {
            if let Some(pattern) = args.pattern.as_deref().filter(|value| !value.is_empty()) {
                argv.push(pattern.to_string());
            }
            if let Some(type_filter) = args.type_filter.as_deref() {
                argv.push("--type".into());
                argv.push(type_filter.to_string());
            }
            if let Some(file) = args.file.as_deref() {
                argv.push("--file".into());
                argv.push(super::common::file_arg(&repo, file)?);
            }
            argv.push("--limit".into());
            argv.push(limit.to_string());
            if args.count_only.unwrap_or(false) {
                argv.push("--count-only".into());
            }
        }
        QueryOp::Callers | QueryOp::Callees => {
            let symbol = required(&args.symbol, "symbol is required for callers/callees")?;
            argv.push(symbol.to_string());
            if let Some(class) = args.class.as_deref() {
                argv.push("--class".into());
                argv.push(class.to_string());
            }
            if let Some(file) = args.file.as_deref() {
                argv.push("--file".into());
                argv.push(super::common::file_arg(&repo, file)?);
            }
            argv.push("--depth".into());
            argv.push(super::common::clamp_depth(args.depth, 1).to_string());
            argv.push("--limit".into());
            argv.push(limit.to_string());
        }
        QueryOp::Relations => {
            if let Some(symbol) = args.symbol.as_deref().filter(|value| !value.is_empty()) {
                argv.push(symbol.to_string());
            }
            let edge = required(&args.edge, "edge is required for relations")?;
            argv.push("--edge".into());
            argv.push(edge.to_string());
            argv.push("--direction".into());
            argv.push(args.direction.as_deref().unwrap_or("out").to_string());
            argv.push("--depth".into());
            argv.push(super::common::clamp_depth(args.depth, 1).to_string());
            argv.push("--limit".into());
            argv.push(limit.to_string());
        }
        QueryOp::Inventory => {
            argv.push("--by".into());
            argv.push(args.by.as_deref().unwrap_or("type").to_string());
            argv.push("--limit".into());
            argv.push(limit.to_string());
        }
    }

    let executed = super::common::execute(state, &repo, &argv, args.op.as_str()).await?;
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

fn required<'a>(value: &'a Option<String>, message: &str) -> Result<&'a str, ToolError> {
    value
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ToolError::new("INVALID_ARGUMENT", message))
}

#[allow(dead_code)]
pub fn empty_data() -> Value {
    Value::Object(Default::default())
}
