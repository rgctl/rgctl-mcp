//! Shared server state: config, registry, runner, jobs, freshness cache.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Result;
use serde_json::Value;

use crate::config::Config;
use crate::envelope::{Envelope, IndexInfo, RgctlInfo, VulnInfo};
use crate::error::{ToolError, recovery_tool};
use crate::jobs::JobManager;
use crate::registry::{Registry, Repo};
use crate::runner::Runner;

pub struct AppState {
    pub config: Config,
    pub registry: Registry,
    pub runner: Runner,
    pub jobs: JobManager,
    status_cache: Mutex<HashMap<String, IndexInfo>>,
}

impl AppState {
    pub async fn load(
        config_path: Option<PathBuf>,
        pinned: Option<PathBuf>,
        binary_override: Option<PathBuf>,
    ) -> Result<Self> {
        let config = Config::load(config_path.as_deref())?;
        let registry = Registry::from_config(&config, pinned.as_deref());
        let runner = Runner::discover(&config, binary_override.as_deref()).await?;
        let jobs = JobManager::load(runner.clone());
        Ok(Self {
            config,
            registry,
            runner,
            jobs,
            status_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn resolve_repo(&self, requested: Option<&str>) -> Result<Repo, ToolError> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        self.registry.resolve(requested, &cwd).map_err(|error| {
            let mut tool_error = ToolError::new(error.code(), error.to_string())
                .candidates(error.candidates().to_vec());
            tool_error = tool_error.recovery(recovery_tool(
                "rgctl_repos",
                Value::Null,
                Some("rgctl-mcp list".to_string()),
            ));
            tool_error
        })
    }

    pub fn ensure_indexed(&self, repo: &Repo) -> Result<(), ToolError> {
        if let Some(job) = self.jobs.running_for(&repo.name) {
            return Err(ToolError::new(
                "INDEX_BUSY",
                format!(
                    "repo '{}' is being indexed (job {}); wait for it before querying",
                    repo.name, job.id
                ),
            )
            .repo(&repo.name)
            .recovery(recovery_tool(
                "rgctl_job",
                serde_json::json!({ "job_id": job.id, "action": "status" }),
                None,
            )));
        }
        if repo.is_indexed() {
            return Ok(());
        }
        Err(ToolError::new(
            "GRAPH_NOT_FOUND",
            format!(
                "no graph snapshot at {}; index this repository first",
                repo.snapshot_path().display()
            ),
        )
        .repo(&repo.name)
        .recovery(recovery_tool(
            "rgctl_index",
            serde_json::json!({ "repo": repo.name, "mode": "discover" }),
            Some(format!("cd {} && rgctl discover .", repo.path.display())),
        )))
    }

    pub fn cached_index(&self, repo: &Repo) -> Option<IndexInfo> {
        self.status_cache
            .lock()
            .expect("status cache lock")
            .get(&repo.name)
            .cloned()
    }

    pub fn cache_index(&self, repo: &Repo, info: IndexInfo) {
        self.status_cache
            .lock()
            .expect("status cache lock")
            .insert(repo.name.clone(), info);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn envelope(
        &self,
        repo: &Repo,
        command: &str,
        schema_version: &str,
        duration_ms: u64,
        data: Value,
        warnings: Vec<String>,
        vuln: Option<VulnInfo>,
    ) -> Envelope {
        Envelope {
            repo: repo.name.clone(),
            path: repo.path.display().to_string(),
            rgctl: RgctlInfo {
                version: self.runner.version().to_string(),
                command: command.to_string(),
                schema_version: schema_version.to_string(),
                duration_ms,
            },
            index: self.cached_index(repo),
            vuln,
            warnings,
            data,
        }
    }
}
