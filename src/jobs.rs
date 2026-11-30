//! Background index jobs with per-repo writer locks.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Stdio;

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
}

impl JobManager {
    pub fn load(runner: Runner) -> Self {
        let manager = Self {
            runner,
            records: Arc::new(Mutex::new(HashMap::new())),
            locks: Arc::new(Mutex::new(HashMap::new())),
        };
        manager.load_existing();
        manager
    }

    fn load_existing(&self) {
        let dir = jobs_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let mut records = self.records.lock().expect("job records lock");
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
        self.check_external_locks(repo, op)?;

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

        let mut command = self.runner.command(&repo.path, args);
        command
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .kill_on_drop(true);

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
            .expect("job records lock")
            .insert(id.clone(), record.clone());
        self.locks
            .lock()
            .expect("job locks lock")
            .insert(id.clone(), lock_file);

        let records = Arc::clone(&self.records);
        let locks = Arc::clone(&self.locks);
        let id_for_task = id.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let exit_code = status.as_ref().ok().and_then(|status| status.code());
            let summary = summarize_result(&result_path);
            let error = status.err().map(|error| error.to_string());
            let mut guard = records.lock().expect("job records lock");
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
                persist_record(record);
            }
            locks.lock().expect("job locks lock").remove(&id_for_task);
        });

        Ok(record)
    }

    fn check_external_locks(&self, repo: &Repo, op: &str) -> Result<(), ToolError> {
        if op == "discover" || op == "full" {
            let pipeline_lock = repo.artifact_dir().join("pipeline.lock");
            if pipeline_lock.exists() {
                let pid = std::fs::read_to_string(&pipeline_lock).unwrap_or_default();
                return Err(ToolError::new(
                    "INDEX_BUSY",
                    format!(
                        "a discover pipeline holds {} (pid {}); wait for it or remove a stale lock",
                        pipeline_lock.display(),
                        pid.trim()
                    ),
                )
                .repo(&repo.name)
                .recovery(recovery_tool(
                    "rgctl_status",
                    json!({ "repo": repo.name }),
                    Some("inspect .rgctl/pipeline.lock".to_string()),
                )));
            }
            let watch_lock = repo.artifact_dir().join("watch.lock");
            if watch_lock.exists() {
                let pid = std::fs::read_to_string(&watch_lock).unwrap_or_default();
                return Err(ToolError::new(
                    "INDEX_BUSY",
                    format!(
                        "a watcher holds {} (pid {}); use rgctl_index(mode=\"update\") instead",
                        watch_lock.display(),
                        pid.trim()
                    ),
                )
                .repo(&repo.name)
                .recovery(recovery_tool(
                    "rgctl_index",
                    json!({ "repo": repo.name, "mode": "update" }),
                    None,
                )));
            }
        }
        Ok(())
    }

    pub fn running_for(&self, repo: &str) -> Option<JobRecord> {
        self.records
            .lock()
            .expect("job records lock")
            .values()
            .find(|record| record.repo == repo && record.status == "running")
            .cloned()
    }

    pub fn get(&self, id: &str) -> Option<JobRecord> {
        self.records
            .lock()
            .expect("job records lock")
            .get(id)
            .cloned()
    }

    pub fn cancel(&self, id: &str) -> Result<JobRecord, ToolError> {
        let mut records = self.records.lock().expect("job records lock");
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

    pub fn logs(&self, id: &str, max_bytes: u64) -> Result<String, ToolError> {
        let record = self
            .get(id)
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("no job {id}")))?;
        let path = PathBuf::from(&record.log_path);
        read_tail(&path, max_bytes).map_err(|error| {
            ToolError::new(
                "JOB_LOG_FAILED",
                format!("read {}: {error}", path.display()),
            )
        })
    }

    pub fn result(&self, id: &str) -> Result<Value, ToolError> {
        let record = self
            .get(id)
            .ok_or_else(|| ToolError::new("JOB_NOT_FOUND", format!("no job {id}")))?;
        let path = PathBuf::from(&record.result_path);
        let text = std::fs::read_to_string(&path).map_err(|error| {
            ToolError::new(
                "JOB_RESULT_FAILED",
                format!("read {}: {error}", path.display()),
            )
        })?;
        let docs = crate::runner::json::parse_documents(text.as_bytes())
            .map_err(|error| ToolError::new("JOB_RESULT_FAILED", error))?;
        Ok(crate::runner::json::payload_document(&docs)
            .cloned()
            .unwrap_or(Value::Null))
    }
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
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

fn summarize_result(result_path: &Path) -> Value {
    let Ok(text) = std::fs::read_to_string(result_path) else {
        return Value::Object(Default::default());
    };
    let Ok(docs) = crate::runner::json::parse_documents(text.as_bytes()) else {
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

#[cfg(not(unix))]
fn pid_alive(pid: Option<u32>) -> bool {
    pid.is_some()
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
