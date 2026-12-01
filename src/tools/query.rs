//! `rgctl_query`: find / callers / callees / relations / inventory.

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::registry::Repo;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QueryOp {
    #[default]
    Find,
    Callers,
    Callees,
    Relations,
    Inventory,
}

impl QueryOp {
    fn as_str(self) -> &'static str {
        match self {
            Self::Find => "find",
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Relations => "relations",
            Self::Inventory => "inventory",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelationDirection {
    Out,
    In,
    Both,
}

impl RelationDirection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Out => "out",
            Self::In => "in",
            Self::Both => "both",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
pub enum InventoryBy {
    #[serde(rename = "type")]
    Type,
    #[serde(rename = "edge")]
    Edge,
    #[serde(rename = "lang")]
    Lang,
    #[serde(rename = "file")]
    File,
    #[serde(rename = "community")]
    Community,
    #[serde(rename = "import-prefix", alias = "import_prefix")]
    ImportPrefix,
}

impl InventoryBy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Edge => "edge",
            Self::Lang => "lang",
            Self::File => "file",
            Self::Community => "community",
            Self::ImportPrefix => "import-prefix",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScopeMode {
    Inside,
    Outside,
    Crossing,
}

impl ScopeMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Inside => "inside",
            Self::Outside => "outside",
            Self::Crossing => "crossing",
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct QueryArgs {
    pub repo: Option<String>,
    pub op: QueryOp,
    /// Symbol name for callers/callees/relations.
    pub symbol: Option<String>,
    /// Name pattern for find.
    pub pattern: Option<String>,
    /// Node type filter for find, e.g. function, class, import.
    #[serde(rename = "type")]
    pub type_filter: Option<String>,
    /// Language filter for find, e.g. rust, java, python.
    pub lang: Option<String>,
    /// Enclosing class/type filter for callers/callees/relations.
    pub class: Option<String>,
    /// 1-based definition line for callers/callees/relations disambiguation.
    pub line: Option<usize>,
    /// File path, basename, or glob filter; must stay inside the repository.
    pub file: Option<String>,
    /// qualified_name prefix scope filter.
    pub scope: Option<String>,
    /// Scope mode: inside (default), outside, or crossing.
    pub scope_mode: Option<ScopeMode>,
    /// Exact symbol name match for find (disable glob).
    #[serde(default)]
    pub exact: Option<bool>,
    /// Annotation filter for find (e.g. `@Transactional` or `Override`).
    pub annotation: Option<String>,
    /// Include annotation attribute text when paired with `annotation`.
    #[serde(default)]
    pub show_attributes: Option<bool>,
    /// Package coordinates (PURL / GAV / crate) for find/callers.
    pub package: Option<String>,
    /// Edge type for relations, e.g. calls, depends_on, injects.
    pub edge: Option<String>,
    /// Edge traversal direction for relations: out (default), in, or both.
    pub direction: Option<RelationDirection>,
    /// Filter edge source node type for relations.
    pub from_type: Option<String>,
    /// Filter edge target node type for relations.
    pub to_type: Option<String>,
    /// Inventory dimension: type, edge, lang, file, community, import-prefix.
    pub by: Option<InventoryBy>,
    /// Bucket key prefix filter for inventory (e.g. `javax.`).
    pub prefix: Option<String>,
    pub depth: Option<u32>,
    pub limit: Option<u32>,
    #[serde(default)]
    pub count_only: Option<bool>,
}

pub async fn run(
    state: &AppState,
    args: QueryArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    let argv = build_argv(&repo, &args, &mut warnings)?;

    let executed =
        super::common::execute_cancellable(state, &repo, &argv, args.op.as_str(), cancel).await?;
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
    args: &QueryArgs,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>, ToolError> {
    let mut argv = vec![args.op.as_str().to_string()];
    let limit = super::common::clamp_limit(args.limit, 50, warnings);

    match args.op {
        QueryOp::Find => {
            if let Some(pattern) = args.pattern.as_deref().filter(|value| !value.is_empty()) {
                argv.push(pattern.to_string());
            }
            if let Some(type_filter) = args.type_filter.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--type".into());
                argv.push(type_filter.to_string());
            }
            if let Some(lang) = args.lang.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--lang".into());
                argv.push(lang.to_string());
            }
            if let Some(file) = args.file.as_deref() {
                argv.push("--file".into());
                argv.push(super::common::file_arg(repo, file)?);
            }
            append_scope(&mut argv, args);
            if args.exact.unwrap_or(false) {
                argv.push("--exact".into());
            }
            if let Some(annotation) = args.annotation.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--annotation".into());
                argv.push(annotation.to_string());
            }
            if args.show_attributes.unwrap_or(false) {
                argv.push("--show-attributes".into());
            }
            if let Some(package) = args.package.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--package".into());
                argv.push(package.to_string());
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
            append_scope(&mut argv, args);
            if matches!(args.op, QueryOp::Callers) {
                if let Some(package) = args.package.as_deref().filter(|v| !v.is_empty()) {
                    argv.push("--package".into());
                    argv.push(package.to_string());
                }
            }
            argv.push("--depth".into());
            argv.push(super::common::clamp_depth(args.depth, 1, warnings).to_string());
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
            argv.push(
                args.direction
                    .unwrap_or(RelationDirection::Out)
                    .as_str()
                    .to_string(),
            );
            if let Some(from_type) = args.from_type.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--from-type".into());
                argv.push(from_type.to_string());
            }
            if let Some(to_type) = args.to_type.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--to-type".into());
                argv.push(to_type.to_string());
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
            append_scope(&mut argv, args);
            argv.push("--depth".into());
            argv.push(super::common::clamp_depth(args.depth, 1, warnings).to_string());
            argv.push("--limit".into());
            argv.push(limit.to_string());
        }
        QueryOp::Inventory => {
            argv.push("--by".into());
            argv.push(args.by.unwrap_or(InventoryBy::Type).as_str().to_string());
            if let Some(file) = args.file.as_deref() {
                argv.push("--file".into());
                argv.push(super::common::file_arg(repo, file)?);
            }
            append_scope(&mut argv, args);
            if let Some(prefix) = args.prefix.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--prefix".into());
                argv.push(prefix.to_string());
            }
            argv.push("--limit".into());
            argv.push(limit.to_string());
        }
    }

    Ok(argv)
}

fn append_scope(argv: &mut Vec<String>, args: &QueryArgs) {
    if let Some(scope) = args.scope.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--scope".into());
        argv.push(scope.to_string());
    }
    if let Some(mode) = args.scope_mode {
        argv.push("--scope-mode".into());
        argv.push(mode.as_str().to_string());
    }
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

    fn test_repo(dir: &std::path::Path) -> Repo {
        Repo {
            name: "demo".into(),
            path: dir.to_path_buf(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        }
    }

    #[test]
    fn find_emits_extended_filters_and_clamping_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = test_repo(tmp.path());
        let args = QueryArgs {
            op: QueryOp::Find,
            pattern: Some("*Service".into()),
            type_filter: Some("class".into()),
            lang: Some("java".into()),
            file: Some("OrderService.java".into()),
            scope: Some("com.example".into()),
            scope_mode: Some(ScopeMode::Inside),
            exact: Some(true),
            annotation: Some("Transactional".into()),
            show_attributes: Some(true),
            package: Some("pkg:maven/com.example/app@1.0".into()),
            limit: Some(1000),
            ..Default::default()
        };
        let mut warnings = Vec::new();
        let argv = build_argv(&repo, &args, &mut warnings).unwrap();
        assert!(argv.contains(&"--lang".to_string()));
        assert!(argv.contains(&"--scope".to_string()));
        assert!(argv.contains(&"--scope-mode".to_string()));
        assert!(argv.contains(&"--exact".to_string()));
        assert!(argv.contains(&"--annotation".to_string()));
        assert!(argv.contains(&"--show-attributes".to_string()));
        assert!(argv.contains(&"--package".to_string()));
        assert!(argv.contains(&"500".to_string()));
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn relations_and_inventory_emit_typed_enum_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = test_repo(tmp.path());
        let mut warnings = Vec::new();
        let rel_args = QueryArgs {
            op: QueryOp::Relations,
            edge: Some("injects".into()),
            direction: Some(RelationDirection::Both),
            from_type: Some("class".into()),
            to_type: Some("interface".into()),
            ..Default::default()
        };
        let argv = build_argv(&repo, &rel_args, &mut warnings).unwrap();
        assert_eq!(argv[0], "relations");
        assert!(argv.windows(2).any(|w| w == ["--direction", "both"]));
        assert!(argv.windows(2).any(|w| w == ["--from-type", "class"]));
        assert!(argv.windows(2).any(|w| w == ["--to-type", "interface"]));

        let inv_args = QueryArgs {
            op: QueryOp::Inventory,
            by: Some(InventoryBy::ImportPrefix),
            prefix: Some("javax.".into()),
            ..Default::default()
        };
        let argv = build_argv(&repo, &inv_args, &mut warnings).unwrap();
        assert!(argv.windows(2).any(|w| w == ["--by", "import-prefix"]));
        assert!(argv.windows(2).any(|w| w == ["--prefix", "javax."]));
    }
}
