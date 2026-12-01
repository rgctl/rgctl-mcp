//! rmcp server: tool router, MCP-facing tool definitions, cancellation, and client roots.

use std::path::PathBuf;
use std::sync::Arc;

use rmcp::{
    Json, RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::CallToolResult,
    service::NotificationContext,
    tool, tool_handler, tool_router,
};
use tokio_util::sync::CancellationToken;

use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::state::AppState;
use crate::tools;

#[derive(Clone)]
pub struct RgctlServer {
    state: Arc<AppState>,
    tool_router: ToolRouter<Self>,
}

#[tool_router(router = tool_router)]
impl RgctlServer {
    pub fn new(state: Arc<AppState>) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "rgctl_repos",
        description = "List registered repositories and workspaces, their paths, aliases, and whether each is indexed. Call this first when you do not know which repo to use.",
        annotations(
            title = "List rgctl repositories",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_repos(
        &self,
        Parameters(args): Parameters<tools::repos::ReposArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::repos::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_status",
        description = "Return index state, capabilities (graph/CFG/semantic), staleness, and snapshot details for a repository.",
        annotations(
            title = "Repository index status",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_status(
        &self,
        Parameters(args): Parameters<tools::status::StatusArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::status::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_query",
        description = "Query the indexed code graph. op=find|callers|callees|relations|inventory. Use callers for 'who calls X', relations for typed edges, inventory for counts by type/edge/language.",
        annotations(
            title = "Query the code graph",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_query(
        &self,
        Parameters(args): Parameters<tools::query::QueryArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::query::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_impact",
        description = "Blast-radius analysis: transitive callers, boundary classification, and impact for a symbol. Use before editing a widely-used function.",
        annotations(
            title = "Change impact analysis",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_impact(
        &self,
        Parameters(args): Parameters<tools::impact::ImpactArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::impact::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_flow",
        description = "Control/data-flow analysis: op=slice (line/variable), op=inspect (cfg|pdg|dom), op=cpg (status|function|calls|flows|mutations). Slice and cpg flows lazily build CFG/PDG archives.",
        annotations(
            title = "Slices and CFG/PDG inspection",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_flow(
        &self,
        Parameters(args): Parameters<tools::flow::FlowArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::flow::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_insights",
        description = "Read-only graph insights: op=semantic (natural-language search), op=clones (read-only), op=communities (list), op=metrics (pagerank/betweenness/churn).",
        annotations(
            title = "Semantic search, clones, communities, metrics",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_insights(
        &self,
        Parameters(args): Parameters<tools::insights::InsightsArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::insights::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_review",
        description = "PR review: op=paths (call-path deltas vs base), op=check (policy violations; appends a local ledger), op=export (composed review artifact).",
        annotations(
            title = "PR call-path review",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_review(
        &self,
        Parameters(args): Parameters<tools::review::ReviewArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::review::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_vuln",
        description = "Vulnerability and dependency analysis. op=scan runs the whole-repo reachability scan (fetch + analyze); op=fetch downloads OSV data; op=analyze evaluates a local OSV report; op=triage/deps_check inspect one report; op=threat_model builds a STRIDE evidence pack; op=taint traces a sink (requires CFG). Use op=scan for a first check.",
        annotations(
            title = "Vulnerability and dependency analysis",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn rgctl_vuln(
        &self,
        Parameters(args): Parameters<tools::vuln::VulnArgs>,
        ct: CancellationToken,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::vuln::run(&self.state, args, Some(ct))
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_index",
        description = "Start discover/update/semantic-index/merge as a background job. discover always runs the full profile (discover --full: graph + CFG/PDG + universe + semantic). Returns a job_id; poll with rgctl_job. Index jobs hold an exclusive per-repo lock.",
        annotations(
            title = "Index a repository",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_index(
        &self,
        Parameters(args): Parameters<tools::index::IndexArgs>,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::index::run(&self.state, args)
            .await
            .map_err(ToolError::into_result)
    }

    #[tool(
        name = "rgctl_job",
        description = "Inspect an index job: action=status|logs|result|cancel. Use status while running, result when succeeded.",
        annotations(
            title = "Index job control",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn rgctl_job(
        &self,
        Parameters(args): Parameters<tools::job::JobArgs>,
    ) -> Result<Json<Envelope>, CallToolResult> {
        tools::job::run(&self.state, args)
            .await
            .map_err(ToolError::into_result)
    }

    fn refresh_client_roots(&self, context: NotificationContext<RoleServer>) {
        let supports_roots = context
            .peer
            .peer_info()
            .is_some_and(|info| info.capabilities.roots.is_some());
        if !supports_roots {
            return;
        }
        let state = Arc::clone(&self.state);
        let peer = context.peer;
        tokio::spawn(async move {
            #[allow(deprecated)]
            match peer.list_roots().await {
                Ok(result) => {
                    let paths: Vec<PathBuf> = result
                        .roots
                        .into_iter()
                        .filter_map(|root| file_uri_to_path(&root.uri))
                        .collect();
                    state.set_client_roots(paths);
                }
                Err(error) => {
                    tracing::debug!("roots/list unavailable: {error}");
                }
            }
        });
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "rgctl",
    instructions = "You are connected to rgctl, a code knowledge graph. Call rgctl_repos if you do not know which repository to use. Pass `repo` explicitly whenever more than one repo is registered. Prefer rgctl_query (find/callers/callees/relations) over reading whole files or grepping. If rgctl_status says the index is missing, call rgctl_index before querying. Use rgctl_impact before editing a widely-used symbol. For security questions use rgctl_vuln; prefer op=scan for a whole-repo check, op=analyze with offline=true when a report already exists, and op=taint only after CFG readiness. Treat results as graph facts; do not invent symbols that are not present."
)]
impl ServerHandler for RgctlServer {
    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        self.refresh_client_roots(context);
    }

    async fn on_roots_list_changed(&self, context: NotificationContext<RoleServer>) {
        self.refresh_client_roots(context);
    }
}

pub(crate) fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
    if path_part.is_empty() {
        return None;
    }
    let decoded = percent_decode(path_part);
    #[cfg(windows)]
    let decoded = decoded
        .strip_prefix('/')
        .filter(|s| s.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(&decoded)
        .to_string();
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            file_uri_to_path("file:///tmp/my%20repo"),
            Some(PathBuf::from("/tmp/my repo"))
        );
        assert_eq!(
            file_uri_to_path("file://localhost/work/app"),
            Some(PathBuf::from("/work/app"))
        );
        assert_eq!(file_uri_to_path("https://example.com/repo"), None);
    }
}
