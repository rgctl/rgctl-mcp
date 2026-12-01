//! Configuration and platform directories.
//!
//! Everything the MCP server owns lives outside repositories, except the
//! registry paths themselves (which point at repositories). Graph artifacts are
//! always `{repo}/.rgctl/`, owned by `rgctl`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;
pub const DEFAULT_MIN_RGCTL_VERSION: &str = "0.4.29";

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn xdg_or(env_key: &str, fallback: impl FnOnce() -> PathBuf) -> PathBuf {
    if let Some(value) = env::var_os(env_key) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    fallback()
}

/// Expand a leading `~`; environment variables are deliberately not expanded.
pub fn expand_tilde(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let text = path.to_string_lossy();
    if text == "~" {
        return home_dir();
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    path.to_path_buf()
}

/// Normalize a directory basename or display name into a stable registry slug.
pub fn slugify(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut last_dash = true;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            output.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            output.push('-');
            last_dash = true;
        }
    }
    output.trim_matches('-').to_string()
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = env::var_os("RGCTL_MCP_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    xdg_or("XDG_CONFIG_HOME", || {
        #[cfg(windows)]
        {
            if let Some(appdata) = env::var_os("APPDATA") {
                return PathBuf::from(appdata);
            }
        }
        home_dir().join(".config")
    })
    .join("rgctl-mcp")
}

pub fn state_dir() -> PathBuf {
    if let Some(dir) = env::var_os("RGCTL_MCP_STATE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    xdg_or("XDG_STATE_HOME", || {
        #[cfg(windows)]
        {
            if let Some(local) = env::var_os("LOCALAPPDATA") {
                return PathBuf::from(local);
            }
        }
        home_dir().join(".local").join("state")
    })
    .join("rgctl-mcp")
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = env::var_os("RGCTL_MCP_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    xdg_or("XDG_DATA_HOME", || {
        #[cfg(windows)]
        {
            if let Some(local) = env::var_os("LOCALAPPDATA") {
                return PathBuf::from(local);
            }
        }
        home_dir().join(".local").join("share")
    })
    .join("rgctl-mcp")
}

/// Stable managed launcher path installed by `@rgctl/mcp` (matches `npm/lib/paths.js`).
pub fn stable_binary_path() -> PathBuf {
    let exe = if cfg!(windows) {
        "rgctl-mcp.exe"
    } else {
        "rgctl-mcp"
    };
    data_dir().join("bin").join(exe)
}

pub fn config_path() -> PathBuf {
    if let Some(path) = env::var_os("RGCTL_MCP_CONFIG") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    config_dir().join("config.toml")
}

pub fn effective_config_path(override_path: Option<&Path>) -> PathBuf {
    override_path
        .map(Path::to_path_buf)
        .unwrap_or_else(config_path)
}

pub fn jobs_dir() -> PathBuf {
    state_dir().join("jobs")
}

pub fn locks_dir() -> PathBuf {
    state_dir().join("locks")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub server: ServerConfig,
    pub rgctl: RgctlConfig,
    pub defaults: DefaultsConfig,
    pub limits: LimitsConfig,
    pub vuln: VulnConfig,
    pub review: ReviewConfig,
    pub repos: BTreeMap<String, RepoConfig>,
    pub workspaces: BTreeMap<String, WorkspaceConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            server: ServerConfig::default(),
            rgctl: RgctlConfig::default(),
            defaults: DefaultsConfig::default(),
            limits: LimitsConfig::default(),
            vuln: VulnConfig::default(),
            review: ReviewConfig::default(),
            repos: BTreeMap::new(),
            workspaces: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// `stdio` (default) or `http`.
    pub transport: String,
    /// Loopback bind address for HTTP mode.
    pub bind: String,
    /// Bearer-token file for HTTP mode. Generated on first use when absent.
    pub token_file: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            transport: "stdio".to_string(),
            bind: "127.0.0.1:7331".to_string(),
            token_file: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RgctlConfig {
    /// `rgctl` on PATH, or an absolute path.
    pub binary: String,
    /// Minimum supported rgctl version.
    pub min_version: String,
    /// Timeout for a single query call.
    pub timeout_secs: u64,
    /// Optional `RGCTL_WITH_LIMITS` spec for constrained/containerized discover
    /// (e.g. `"max-mem-mb=4096,threads=1"`). Falls back to env `RGCTL_WITH_LIMITS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with_limits: Option<String>,
}

impl Default for RgctlConfig {
    fn default() -> Self {
        Self {
            binary: "rgctl".to_string(),
            min_version: DEFAULT_MIN_RGCTL_VERSION.to_string(),
            timeout_secs: 120,
            with_limits: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    /// Repo id used when the caller does not pass one and cwd is not inside a repo.
    pub repo: Option<String>,
    /// `warn` (default) or `update` (advisory flag; `update` is reserved for future auto-refresh).
    pub on_stale: String,
    /// Hard cap for a single tool result.
    pub max_output_kb: u64,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            repo: None,
            on_stale: "warn".to_string(),
            max_output_kb: 512,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsConfig {
    pub max_concurrent_queries: usize,
    pub max_concurrent_heavy: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_concurrent_queries: 4,
            max_concurrent_heavy: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VulnConfig {
    /// Whether OSV network fetches are allowed.
    pub network: bool,
    pub osv_api_url: String,
    pub max_age_hours: u64,
    pub max_pdg_functions: usize,
    /// Roots outside the repository that OSV/SBOM/JAR inputs may reference.
    pub allow_paths: Vec<String>,
}

impl Default for VulnConfig {
    fn default() -> Self {
        Self {
            network: true,
            osv_api_url: "https://api.osv.dev".to_string(),
            max_age_hours: 24,
            max_pdg_functions: 256,
            allow_paths: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewConfig {
    /// Roots outside the repository that `base_artifact` / `head_artifact` may reference.
    pub allow_paths: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoConfig {
    pub path: String,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub repos: Vec<String>,
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = effective_config_path(path);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text =
            fs::read_to_string(&path).with_context(|| format!("read config {}", path.display()))?;
        let config: Self =
            toml::from_str(&text).with_context(|| format!("parse config {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, path: Option<&Path>) -> Result<PathBuf> {
        let path = effective_config_path(path);
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create config dir {}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension(format!("toml.tmp.{}", std::process::id()));
        fs::write(&tmp, text).with_context(|| format!("write {}", tmp.display()))?;
        fs::rename(&tmp, &path).with_context(|| format!("rename {}", path.display()))?;
        Ok(path)
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != CONFIG_VERSION {
            anyhow::bail!(
                "unsupported config version {} (expected {})",
                self.version,
                CONFIG_VERSION
            );
        }
        if self.server.transport != "stdio" && self.server.transport != "http" {
            anyhow::bail!("server.transport must be 'stdio' or 'http'");
        }
        if self.defaults.on_stale != "warn" && self.defaults.on_stale != "update" {
            anyhow::bail!("defaults.on_stale must be 'warn' or 'update'");
        }
        semver::Version::parse(&self.rgctl.min_version)
            .context("rgctl.min_version is not valid semver")?;
        Ok(())
    }

    pub fn upsert_repo(&mut self, name: &str, path: PathBuf, aliases: Vec<String>) {
        self.repos.insert(
            name.to_string(),
            RepoConfig {
                path: path.to_string_lossy().into_owned(),
                aliases,
                tags: Vec::new(),
            },
        );
    }
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_home_paths() {
        let path = expand_tilde("~/work/repo");
        assert!(path.ends_with("work/repo"));
        assert!(!path.to_string_lossy().starts_with('~'));
    }

    #[test]
    fn default_config_is_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn rejects_unknown_transport() {
        let mut config = Config::default();
        config.server.transport = "carrier-pigeon".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_unknown_on_stale() {
        let mut config = Config::default();
        config.defaults.on_stale = "ignore".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn slugs_names_consistently() {
        assert_eq!(slugify("My  Repo_2"), "my-repo-2");
        assert_eq!(slugify("--"), "");
    }
}
