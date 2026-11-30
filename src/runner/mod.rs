//! The only module that executes `rgctl`.

pub mod json;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::process::Command;

use crate::config::Config;
use crate::error::ToolError;
use crate::registry::Repo;

#[derive(Debug, Clone)]
pub struct Runner {
    binary: PathBuf,
    version: semver::Version,
    default_timeout: Duration,
    max_output_bytes: usize,
}

#[derive(Debug)]
pub struct RunOutput {
    pub docs: Vec<Value>,
    pub stderr: String,
    pub exit_code: i32,
    pub duration_ms: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("rgctl could not be started: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("rgctl timed out")]
    Timeout,
    #[error("rgctl produced {bytes} bytes, over the {cap} byte cap")]
    OutputTooLarge { bytes: usize, cap: usize },
    #[error("invalid rgctl JSON: {0}")]
    Parse(String),
    #[error("rgctl exited with {code}: {stderr}")]
    Failed { code: i32, stderr: String },
    #[error("rgctl {found} is older than required {min}")]
    VersionTooOld {
        found: semver::Version,
        min: semver::Version,
    },
    #[error("rgctl was not found: {0}")]
    NotFound(String),
}

impl Runner {
    pub async fn discover(config: &Config, binary_override: Option<&Path>) -> anyhow::Result<Self> {
        let binary = resolve_binary(config, binary_override)?;
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            Command::new(&binary).arg("--version").output(),
        )
        .await
        .map_err(|_| anyhow::anyhow!("timed out running {} --version", binary.display()))??;

        if !output.status.success() {
            anyhow::bail!(
                "{} --version failed: {}",
                binary.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let version = parse_version(&stdout).ok_or_else(|| {
            anyhow::anyhow!("could not parse rgctl version from {:?}", stdout.trim())
        })?;
        let min = semver::Version::parse(&config.rgctl.min_version)
            .unwrap_or_else(|_| semver::Version::new(0, 4, 9));
        if version < min {
            return Err(RunError::VersionTooOld {
                found: version,
                min,
            }
            .into());
        }

        let max_output_bytes = (config.defaults.max_output_kb.max(16) * 1024) as usize;
        Ok(Self {
            binary,
            version,
            default_timeout: Duration::from_secs(config.rgctl.timeout_secs.max(1)),
            max_output_bytes,
        })
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    pub fn version(&self) -> &semver::Version {
        &self.version
    }

    pub fn default_timeout(&self) -> Duration {
        self.default_timeout
    }

    pub fn command(&self, workdir: &Path, args: &[String]) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .current_dir(workdir)
            .arg("-r")
            .arg(workdir)
            .arg("-f")
            .arg("json")
            .args(args)
            .env("RGCTL_FORMAT", "json")
            .env("NO_COLOR", "1")
            .env("CLICOLOR", "0")
            .env("RUST_LOG", "warn")
            .env_remove("RGCTL_BASE_ARTIFACT")
            .env_remove("RGCTL_WITH_LIMITS")
            .env_remove("RGCTL_LOSSLESS")
            .kill_on_drop(true);
        command
    }

    pub async fn run_json(&self, repo: &Repo, args: &[String]) -> Result<RunOutput, RunError> {
        self.run_json_with_env(repo, args, &[]).await
    }

    pub async fn run_json_with_env(
        &self,
        repo: &Repo,
        args: &[String],
        envs: &[(String, String)],
    ) -> Result<RunOutput, RunError> {
        self.run_json_at(&repo.path, args, envs).await
    }

    pub async fn run_json_at(
        &self,
        workdir: &Path,
        args: &[String],
        envs: &[(String, String)],
    ) -> Result<RunOutput, RunError> {
        let mut command = self.command(workdir, args);
        for (key, value) in envs {
            command.env(key, value);
        }

        let started = Instant::now();
        let output = tokio::time::timeout(self.default_timeout, command.output())
            .await
            .map_err(|_| RunError::Timeout)?
            .map_err(RunError::Spawn)?;
        let duration_ms = started.elapsed().as_millis() as u64;

        if output.stdout.len() > self.max_output_bytes {
            return Err(RunError::OutputTooLarge {
                bytes: output.stdout.len(),
                cap: self.max_output_bytes,
            });
        }

        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let exit_code = output.status.code().unwrap_or(-1);
        let docs = json::parse_documents(&output.stdout).map_err(|error| {
            if exit_code != 0 {
                RunError::Failed {
                    code: exit_code,
                    stderr: tail(&stderr, 2000),
                }
            } else {
                RunError::Parse(error)
            }
        })?;

        Ok(RunOutput {
            docs,
            stderr,
            exit_code,
            duration_ms,
        })
    }
}

impl RunOutput {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    pub fn payload(&self) -> Option<&Value> {
        json::payload_document(&self.docs)
    }

    pub fn is_missing_status(&self) -> bool {
        json::is_missing_status(&self.docs)
    }

    pub fn to_tool_error(&self) -> ToolError {
        if let Some(error) = json::error_document(&self.docs) {
            let code = error
                .get("error_code")
                .and_then(Value::as_str)
                .or_else(|| error.get("error").and_then(Value::as_str))
                .unwrap_or("RGCTL_FAILED")
                .to_string();
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("rgctl command failed")
                .to_string();
            let candidates = error
                .get("candidates")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(|row| {
                            row.get("qualified_name")
                                .and_then(Value::as_str)
                                .or_else(|| row.get("name").and_then(Value::as_str))
                                .map(str::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let recovery = error
                .get("recovery_command")
                .and_then(Value::as_str)
                .map(|command| serde_json::json!({ "cli": command }))
                .unwrap_or(Value::Null);

            let mut tool_error = ToolError::new(code, message).candidates(candidates);
            if !recovery.is_null() {
                tool_error = tool_error.recovery(recovery);
            }
            return tool_error;
        }

        ToolError::new(
            "RGCTL_FAILED",
            format!(
                "rgctl exited with {}: {}",
                self.exit_code,
                tail(&self.stderr, 2000)
            ),
        )
    }
}

pub fn parse_version(stdout: &str) -> Option<semver::Version> {
    let line = stdout.lines().next()?.trim();
    let rest = line.strip_prefix("rgctl v")?;
    let raw = rest.split_whitespace().next()?;
    semver::Version::parse(raw).ok()
}

fn resolve_binary(config: &Config, override_binary: Option<&Path>) -> Result<PathBuf, RunError> {
    if let Some(path) = override_binary {
        return check_binary(path);
    }

    let configured = config.rgctl.binary.trim();
    if !configured.is_empty() && configured != "rgctl" {
        return check_binary(&crate::config::expand_tilde(configured));
    }

    if let Ok(path) = which::which("rgctl") {
        return Ok(path);
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let candidates = [
        home.as_ref().map(|home| home.join(".local/bin/rgctl")),
        Some(PathBuf::from("/usr/local/bin/rgctl")),
        Some(PathBuf::from("/opt/homebrew/bin/rgctl")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err(RunError::NotFound(
        "install rgctl from https://rgctl.io/install.sh and ensure it is on PATH".to_string(),
    ))
}

fn check_binary(path: &Path) -> Result<PathBuf, RunError> {
    if path.is_file() {
        Ok(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
    } else {
        Err(RunError::NotFound(format!(
            "{} does not exist or is not a file",
            path.display()
        )))
    }
}

fn tail(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.len() <= limit {
        return text.to_string();
    }
    let mut start = text.len() - limit;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_version_line() {
        let version = parse_version("rgctl v0.4.30 (https://github.com/rgctl/rgctl)\n").unwrap();
        assert_eq!(version, semver::Version::new(0, 4, 30));
    }

    #[test]
    fn rejects_unexpected_version_line() {
        assert!(parse_version("rgctl 0.4.30").is_none());
    }
}
