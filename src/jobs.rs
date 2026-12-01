//! Background index jobs with per-repo writer locks and concurrency limits.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::config::{jobs_dir, locks_dir, now_rfc3339};
use crate::error::{ToolError, recovery_tool};
use crate::registry::Repo;
use crate::runner::Runner;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub repo: String,
    pub op: String,
    pub status: String,
    pub pid: Option<u32>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub log_path: String,
    pub result_path: String,
    #[serde(default)]
    pub summary: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct JobManager {
    runner: Runner,
    records: Arc<Mutex<HashMap<String, JobRecord>>>,
    locks: Arc<Mutex<HashMap<String, File>>>,
    heavy_semaphore: Arc<Semaphore>,
}

impl JobManager {
    pub fn load(runner: Runner, max_concurrent_heavy: usize) -> Self {
        let manager = Self {
            runner,
            records: Arc::new(Mutex::new(HashMap::new())),
            locks: Arc::new(Mutex::new(HashMap::new())),
            heavy_semaphore: Arc::new(Semaphore::new(max_concurrent_heavy.max(1))),
        };
        manager.load_existing();
        manager
    }

    fn load_existing(&self) {
        let dir = jobs_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut record) = serde_json::from_str::<JobRecord>(&text) else {
                continue;
            };
            if record.status == "running" && !pid_alive(record.pid) {
                record.status = "interrupted".to_string();
                record.finished_at = Some(now_rfc3339());
                record.error = Some("the MCP server restarted while this job was running".into());
                persist_record(&record);
            }
            records.insert(record.id.clone(), record);
        }
    }

    pub fn start(&self, repo: &Repo, op: &str, args: &[String]) -> Result<JobRecord, ToolError> {
        self.start_with_options(repo, op, args, true)
    }

    /// Start a background job that survives after the spawning CLI process exits.
    pub fn start_detached(
        &self,
        repo: &Repo,
        op: &str,
        args: &[String],
    ) -> Result<JobRecord, ToolError> {
        self.start_with_options(repo, op, args, false)
    }

    fn start_with_options(
        &self,
        repo: &Repo,
        op: &str,
        args: &[String],
        kill_on_drop: bool,
    ) -> Result<JobRecord, ToolError> {
        self.check_external_locks(repo, op)?;

        let permit = Arc::clone(&self.heavy_semaphore)
            .try_acquire_owned()
            .map_err(|_| {
                ToolError::new(
                    "INDEX_BUSY",
                    "maximum concurrent heavy/index jobs reached; wait for an active job to finish",
                )
                .repo(&repo.name)
                .recovery(recovery_tool(
                    "rgctl_job",
                    json!({ "action": "status" }),
                    None,
                ))
            })?;

        let lock_path = lock_path_for(&repo.path);
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ToolError::new("LOCK_FAILED", format!("create lock dir: {error}")).repo(&repo.name)
            })?;
        }
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| {
                ToolError::new(
                    "LOCK_FAILED",
                    format!("open {}: {error}", lock_path.display()),
                )
                .repo(&repo.name)
            })?;
        if let Err(error) = lock_file.try_lock_exclusive() {
            return Err(ToolError::new(
                "INDEX_BUSY",
                format!("another index job is running for this repo ({error})"),
            )
            .repo(&repo.name)
            .recovery(recovery_tool(
                "rgctl_job",
                json!({ "action": "status" }),
                None,
            )));
        }

        let id = uuid::Uuid::new_v4().simple().to_string();
        let dir = jobs_dir().join(&id);
        std::fs::create_dir_all(&dir).map_err(|error| {
            ToolError::new("JOB_FAILED", format!("create job dir: {error}")).repo(&repo.name)
        })?;
        let log_path = dir.join("job.log");
        let result_path = dir.join("result.json");

        let stdout = File::create(&result_path).map_err(|error| {
            ToolError::new("JOB_FAILED", format!("create result file: {error}")).repo(&repo.name)
        })?;
        let stderr = File::create(&log_path).map_err(|error| {
            ToolError::new("JOB_FAILED", format!("create log file: {error}")).repo(&repo.name)
        })?;

        let mut command = self.runner.command_for_job(&repo.path, args);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .kill_on_drop(kill_on_drop);

        let mut child = command.spawn().map_err(|error| {
            ToolError::new("JOB_SPAWN_FAILED", format!("spawn rgctl: {error}")).repo(&repo.name)
        })?;
        let pid = child.id();

        let record = JobRecord {
            id: id.clone(),
            repo: repo.name.clone(),
            op: op.to_string(),
            status: "running".to_string(),
            pid,
            started_at: now_rfc3339(),
            finished_at: None,
            exit_code: None,
            log_path: log_path.display().to_string(),
            result_path: result_path.display().to_string(),
            summary: Value::Object(Default::default()),
            error: None,
        };
        persist_record(&record);
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.clone(), record.clone());
        self.locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.clone(), lock_file);

        let records = Arc::clone(&self.records);
        let locks = Arc::clone(&self.locks);
        let id_for_task = id.clone();
        let max_result_bytes = self.runner.max_output_bytes();
        tokio::spawn(async move {
            let _permit = permit;
            let status = child.wait().await;
            let exit_code = status.as_ref().ok().and_then(|status| status.code());
            let error = status.err().map(|error| error.to_string());
            let summary_path = result_path.clone();
            let summary = tokio::task::spawn_blocking(move || {
                summarize_result(&summary_path, max_result_bytes)
            })
            .await
            .unwrap_or_else(|_| Value::Object(Default::default()));

            let updated_record = {
                let mut guard = records
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(record) = guard.get_mut(&id_for_task) {
                    if record.status != "cancelled" {
                        record.status = if exit_code == Some(0) {
                            "succeeded".to_string()
                        } else {
                            "failed".to_string()
                        };
                    }
                    record.finished_at = Some(now_rfc3339());
                    record.exit_code = exit_code;
                    record.summary = summary;
                    if let Some(error) = error {
                        record.error = Some(error);
                    } else if exit_code != Some(0) && record.error.is_none() {
                        record.error = Some(format!(
                            "rgctl exited with {}",
                            exit_code.map_or("signal".to_string(), |code| code.to_string())
                        ));
                    }
                    Some(record.clone())
                } else {
                    None
                }
            };
            if let Some(record) = updated_record {
                let _ = tokio::task::spawn_blocking(move || persist_record(&record)).await;
            }
            locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id_for_task);
        });

        Ok(record)
    }

    fn check_external_locks(&self, repo: &Repo, op: &str) -> Result<(), ToolError> {
        if op == "discover" || op == "full" {
            let pipeline_lock = repo.artifact_dir().join("pipeline.lock");
            if pipeline_lock.exists() {
                let raw = std::fs::read_to_string(&pipeline_lock).unwrap_or_default();
                let pid = raw.trim().parse::<u32>().ok();
                if pid.is_none() || pid_alive(pid) {
                    return Err(ToolError::new(
                        "INDEX_BUSY",
                        format!(
                            "a discover pipeline holds {} (pid {}); wait for it or remove a stale lock",
                            pipeline_lock.display(),
                            raw.trim()
                        ),
                    )
                    .repo(&repo.name)
                    .recovery(recovery_tool(
                        "rgctl_status",
                        json!({ "repo": repo.name }),
                        Some("inspect .rgctl/pipeline.lock".to_string()),
                    )));
                }
            }
            let watch_lock = repo.artifact_dir().join("watch.lock");
            if watch_lock.exists() {
                let raw = std::fs::read_to_string(&watch_lock).unwrap_or_default();
                if let Some((pid, is_watcher)) = parse_watch_lock_text(&raw) {
                    if pid_alive(Some(pid)) {
                        if is_watcher {
                            return Err(ToolError::new(
                                "INDEX_BUSY",
                                format!(
                                    "a watcher holds {} (pid {pid}); use rgctl_index(mode=\"update\") instead",
                                    watch_lock.display(),
                                ),
                            )
                            .repo(&repo.name)
                            .recovery(recovery_tool(
                                "rgctl_index",
                                json!({ "repo": repo.name, "mode": "update" }),
                                None,
                            )));
                        }
                        return Err(ToolError::new(
                            "INDEX_BUSY",
                            format!(
                                "an incremental `rgctl update` holds {} (pid {pid}); wait for it to finish",
                                watch_lock.display(),
                            ),
                        )
                        .repo(&repo.name)
                        .recovery(recovery_tool(
                            "rgctl_status",
                            json!({ "repo": repo.name }),
                            None,
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn running_for(&self, repo: &str) -> Option<JobRecord> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .find(|record| record.repo == repo && record.status == "running")
            .cloned()
    }

    pub fn get(&self, id: &str) -> Option<JobRecord> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
            .cloned()
    }

    pub fn cancel(&self, id: &str) -> Result<JobRecord, ToolError> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let record = records
            .get_mut(id)
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("no job {id}")))?;
        if record.status != "running" {
            return Ok(record.clone());
        }
        let Some(pid) = record.pid else {
            return Err(ToolError::new("JOB_CANCEL_FAILED", "job has no pid"));
        };
        terminate(pid).map_err(|error| {
            ToolError::new("JOB_CANCEL_FAILED", format!("kill pid {pid}: {error}"))
        })?;
        record.status = "cancelled".to_string();
        record.finished_at = Some(now_rfc3339());
        persist_record(record);
        Ok(record.clone())
    }

    pub async fn logs(&self, id: &str, max_bytes: u64) -> Result<String, ToolError> {
        let record = self
            .get(id)
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("no job {id}")))?;
        let path = PathBuf::from(&record.log_path);
        tokio::task::spawn_blocking(move || read_tail(&path, max_bytes))
            .await
            .map_err(|error| ToolError::new("JOB_LOG_FAILED", format!("log reader task: {error}")))?
            .map_err(|error| {
                ToolError::new(
                    "JOB_LOG_FAILED",
                    format!("read {}: {error}", record.log_path),
                )
            })
    }

    pub async fn result(&self, id: &str) -> Result<Value, ToolError> {
        let record = self
            .get(id)
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("no job {id}")))?;
        let path = PathBuf::from(&record.result_path);
        let max_bytes = self.runner.max_output_bytes();
        let result_path_display = record.result_path.clone();
        tokio::task::spawn_blocking(move || {
            let meta = std::fs::metadata(&path).map_err(|error| {
                ToolError::new(
                    "JOB_RESULT_FAILED",
                    format!("stat {result_path_display}: {error}"),
                )
            })?;
            if meta.len() > max_bytes as u64 {
                return Err(ToolError::new(
                    "OUTPUT_TOO_LARGE",
                    format!(
                        "job result is {} bytes, over the {} byte cap; inspect {}",
                        meta.len(),
                        max_bytes,
                        result_path_display
                    ),
                ));
            }
            let bytes = std::fs::read(&path).map_err(|error| {
                ToolError::new(
                    "JOB_RESULT_FAILED",
                    format!("read {result_path_display}: {error}"),
                )
            })?;
            let docs = crate::runner::json::parse_documents(&bytes)
                .map_err(|error| ToolError::new("JOB_RESULT_FAILED", error))?;
            Ok(crate::runner::json::payload_document(&docs)
                .cloned()
                .unwrap_or(Value::Null))
        })
        .await
        .map_err(|error| {
            ToolError::new("JOB_RESULT_FAILED", format!("result reader task: {error}"))
        })?
    }
}

/// Match `rgctl`'s `.rgctl/watch.lock` format: bare `<pid>`, `watch:<pid>`, or `update:<pid>`.
pub(crate) fn parse_watch_lock_text(text: &str) -> Option<(u32, bool)> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("update:") {
        return rest.trim().parse::<u32>().ok().map(|pid| (pid, false));
    }
    if let Some(rest) = trimmed.strip_prefix("watch:") {
        return rest.trim().parse::<u32>().ok().map(|pid| (pid, true));
    }
    trimmed.parse::<u32>().ok().map(|pid| (pid, true))
}

fn lock_path_for(repo_path: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(repo_path.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    locks_dir().join(format!("{hex}.lock"))
}

fn persist_record(record: &JobRecord) {
    let dir = jobs_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("{}.json", record.id));
    let Ok(text) = serde_json::to_string_pretty(record) else {
        return;
    };
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

fn summarize_result(result_path: &Path, max_bytes: usize) -> Value {
    let Ok(meta) = std::fs::metadata(result_path) else {
        return Value::Object(Default::default());
    };
    if meta.len() > (max_bytes.saturating_mul(4)) as u64 {
        return json!({
            "truncated": true,
            "result_bytes": meta.len(),
        });
    }
    let Ok(bytes) = std::fs::read(result_path) else {
        return Value::Object(Default::default());
    };
    let Ok(docs) = crate::runner::json::parse_documents(&bytes) else {
        return Value::Object(Default::default());
    };
    let Some(payload) = crate::runner::json::payload_document(&docs) else {
        return Value::Object(Default::default());
    };
    if let Some(summary) = payload.get("summary") {
        return summary.clone();
    }
    if let Some(metrics) = payload.get("metrics") {
        return metrics.clone();
    }
    let mut summary = serde_json::Map::new();
    for key in [
        "command",
        "schema_version",
        "files_affected",
        "nodes",
        "edges",
    ] {
        if let Some(value) = payload.get(key) {
            summary.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(summary)
}

fn read_tail(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > max_bytes {
        file.seek(SeekFrom::Start(len - max_bytes))?;
    }
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

#[cfg(unix)]
fn pid_alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(windows)]
fn pid_alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    let filter = format!("PID eq {pid}");
    let Ok(output) = std::process::Command::new("tasklist")
        .args(["/FI", &filter, "/NH"])
        .output()
    else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .any(|line| line.split_whitespace().any(|tok| tok == pid.to_string()))
}

#[cfg(all(not(unix), not(windows)))]
fn pid_alive(_pid: Option<u32>) -> bool {
    false
}

#[cfg(unix)]
fn terminate(pid: u32) -> std::io::Result<()> {
    let result = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn terminate(pid: u32) -> std::io::Result<()> {
    std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .status()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_watch_lock_formats() {
        assert_eq!(parse_watch_lock_text("12345\n"), Some((12345, true)));
        assert_eq!(parse_watch_lock_text("watch:42"), Some((42, true)));
        assert_eq!(parse_watch_lock_text("update:99\n"), Some((99, false)));
        assert_eq!(parse_watch_lock_text("garbage"), None);
    }
}
