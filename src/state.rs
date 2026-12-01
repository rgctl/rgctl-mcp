//! Shared server state: config, registry (auto-reloaded on mtime change),
//! client roots, runner, jobs, and freshness cache.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::SystemTime;

use anyhow::Result;
use serde_json::Value;

use crate::config::{Config, effective_config_path};
use crate::envelope::{Envelope, IndexInfo, RgctlInfo, VulnInfo};
use crate::error::{ToolError, recovery_tool};
use crate::jobs::JobManager;
use crate::registry::{Registry, Repo};
use crate::runner::Runner;

struct DynamicConfig {
    mtime: Option<SystemTime>,
    config: Config,
    registry: Registry,
}

pub struct AppState {
    config_path: PathBuf,
    pinned: Option<PathBuf>,
    dynamic: RwLock<DynamicConfig>,
    pub config: Config,
    pub runner: Runner,
    pub jobs: JobManager,
    status_cache: Mutex<HashMap<String, IndexInfo>>,
    client_roots: Mutex<Vec<PathBuf>>,
}

impl AppState {
    pub async fn load(
        config_path: Option<PathBuf>,
        pinned: Option<PathBuf>,
        binary_override: Option<PathBuf>,
    ) -> Result<Self> {
        let resolved_config_path = effective_config_path(config_path.as_deref());
        let mtime = file_mtime(&resolved_config_path);
        let config = Config::load(config_path.as_deref())?;
        let registry = Registry::from_config(&config, pinned.as_deref());
        let runner = Runner::discover(&config, binary_override.as_deref()).await?;
        let jobs = JobManager::load(runner.clone(), config.limits.max_concurrent_heavy);
        Ok(Self {
            config_path: resolved_config_path,
            pinned,
            dynamic: RwLock::new(DynamicConfig {
                mtime,
                config: config.clone(),
                registry,
            }),
            config,
            runner,
            jobs,
            status_cache: Mutex::new(HashMap::new()),
            client_roots: Mutex::new(Vec::new()),
        })
    }

    /// Return the latest registry and config snapshot, reloading `config.toml`
    /// if its modification time changed since last load.
    pub fn snapshot(&self) -> (Config, Registry) {
        let current_mtime = file_mtime(&self.config_path);
        {
            let guard = self
                .dynamic
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.mtime == current_mtime {
                return (guard.config.clone(), guard.registry.clone());
            }
        }
        let mut guard = self
            .dynamic
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.mtime != current_mtime {
            match Config::load(Some(&self.config_path)) {
                Ok(new_config) => {
                    let new_registry = Registry::from_config(&new_config, self.pinned.as_deref());
                    guard.mtime = current_mtime;
                    guard.config = new_config;
                    guard.registry = new_registry;
                }
                Err(error) => {
                    tracing::warn!(
                        "failed to reload config {}: {error:#}; keeping previous registry",
                        self.config_path.display()
                    );
                    guard.mtime = current_mtime;
                }
            }
        }
        (guard.config.clone(), guard.registry.clone())
    }

    pub fn registry(&self) -> Registry {
        self.snapshot().1
    }

    pub fn set_client_roots(&self, roots: Vec<PathBuf>) {
        *self
            .client_roots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = roots;
    }

    pub fn client_roots(&self) -> Vec<PathBuf> {
        self.client_roots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn resolve_repo(&self, requested: Option<&str>) -> Result<Repo, ToolError> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let roots = self.client_roots();
        let registry = self.registry();
        registry
            .resolve_with_roots(requested, &roots, &cwd)
            .map_err(|error| {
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
        if repo.workspace {
            return Err(ToolError::new(
                "GRAPH_NOT_FOUND",
                format!(
                    "merged workspace '{}' has not been built yet at {}; run rgctl_index(mode=\"merge\", workspace=\"{}\") first",
                    repo.name,
                    repo.snapshot_path().display(),
                    repo.name
                ),
            )
            .repo(&repo.name)
            .recovery(recovery_tool(
                "rgctl_index",
                serde_json::json!({ "mode": "merge", "workspace": repo.name }),
                Some(format!(
                    "rgctl-mcp index --mode merge --workspace {} --wait",
                    repo.name
                )),
            )));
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
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&repo.name)
            .cloned()
    }

    pub fn cache_index(&self, repo: &Repo, info: IndexInfo) {
        self.status_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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

fn file_mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}
