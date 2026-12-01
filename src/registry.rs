//! Repository registry and path safety.
//!
//! The registry maps stable names to canonical repository roots. Graph
//! artifacts are always derived as `{root}/.rgctl/`; this module never invents a
//! central artifact store.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::{Config, expand_tilde};

#[derive(Debug, Clone)]
pub struct Repo {
    pub name: String,
    /// Canonicalized absolute path when possible.
    pub path: PathBuf,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub pinned: bool,
    /// True when this entry represents a merged workspace under `$XDG_STATE_HOME/rgctl-mcp/workspaces/`.
    pub workspace: bool,
}

impl Repo {
    pub fn artifact_dir(&self) -> PathBuf {
        self.path.join(".rgctl")
    }

    pub fn snapshot_path(&self) -> PathBuf {
        self.artifact_dir().join("graph.snapshot.bin")
    }

    pub fn is_indexed(&self) -> bool {
        let artifacts = self.artifact_dir();
        artifacts.join("graph.snapshot.bin").is_file()
            || artifacts.join("graph.db").is_file()
            || artifacts.join("graph.json").is_file()
    }
}

#[derive(Debug, Clone)]
pub struct Registry {
    repos: Vec<Repo>,
    default: Option<String>,
    pinned: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("repository '{requested}' is not registered")]
    NotRegistered {
        requested: String,
        candidates: Vec<String>,
    },
    #[error("no repository specified; pass `repo` or register one with `rgctl-mcp add`")]
    NotSpecified { candidates: Vec<String> },
    #[error("repository '{name}' does not exist at {path}")]
    Missing { name: String, path: PathBuf },
}

impl ResolveError {
    pub fn candidates(&self) -> &[String] {
        match self {
            Self::NotRegistered { candidates, .. } | Self::NotSpecified { candidates } => {
                candidates
            }
            Self::Missing { .. } => &[],
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NotRegistered { .. } => "REPO_NOT_REGISTERED",
            Self::NotSpecified { .. } => "REPO_NOT_SPECIFIED",
            Self::Missing { .. } => "REPO_MISSING",
        }
    }
}

impl Registry {
    pub fn from_config(config: &Config, pinned: Option<&Path>) -> Self {
        let mut repos = Vec::new();
        let mut warnings = Vec::new();

        for (name, entry) in &config.repos {
            if entry.path.trim().is_empty() {
                warnings.push(format!("repo '{name}' has an empty path; ignoring"));
                continue;
            }
            let expanded = expand_tilde(&entry.path);
            let path = canonical_or_self(&expanded);
            if !path.is_dir() {
                warnings.push(format!(
                    "repo '{name}' path does not exist: {}",
                    path.display()
                ));
            }
            repos.push(Repo {
                name: name.clone(),
                path,
                aliases: entry.aliases.clone(),
                tags: entry.tags.clone(),
                pinned: false,
                workspace: false,
            });
        }

        for ws_name in config.workspaces.keys() {
            if repos.iter().any(|repo| &repo.name == ws_name) {
                warnings.push(format!(
                    "workspace '{ws_name}' collides with a registered repo of the same name; ignoring workspace entry"
                ));
                continue;
            }
            let ws_path =
                canonical_or_self(&crate::config::state_dir().join("workspaces").join(ws_name));
            repos.push(Repo {
                name: ws_name.clone(),
                path: ws_path,
                aliases: Vec::new(),
                tags: vec!["workspace".to_string()],
                pinned: false,
                workspace: true,
            });
        }

        let mut pinned_name = None;
        if let Some(raw) = pinned {
            let requested = raw.to_string_lossy().to_string();
            if let Some(index) = repos.iter().position(|repo| {
                repo.name == requested || repo.aliases.iter().any(|alias| alias == &requested)
            }) {
                repos[index].pinned = true;
                pinned_name = Some(repos[index].name.clone());
            } else {
                let expanded = expand_tilde(raw);
                let path = canonical_or_self(&expanded);
                if let Some(existing) = repos.iter_mut().find(|repo| repo.path == path) {
                    existing.pinned = true;
                    pinned_name = Some(existing.name.clone());
                } else {
                    let name = path
                        .file_name()
                        .and_then(|value| value.to_str())
                        .filter(|value| !value.is_empty())
                        .unwrap_or("pinned")
                        .to_string();
                    warnings.push(format!(
                        "pinned repo '{name}' is not in the registry; using {} for this session",
                        path.display()
                    ));
                    pinned_name = Some(name.clone());
                    repos.push(Repo {
                        name,
                        path,
                        aliases: Vec::new(),
                        tags: Vec::new(),
                        pinned: true,
                        workspace: false,
                    });
                }
            }
        }

        let default = config
            .defaults
            .repo
            .as_ref()
            .filter(|name| repos.iter().any(|repo| &repo.name == *name))
            .cloned();

        Self {
            repos,
            default,
            pinned: pinned_name,
            warnings,
        }
    }

    pub fn repos(&self) -> &[Repo] {
        &self.repos
    }

    pub fn default_name(&self) -> Option<&str> {
        self.default.as_deref()
    }

    pub fn pinned_name(&self) -> Option<&str> {
        self.pinned.as_deref()
    }

    pub fn get(&self, name: &str) -> Option<&Repo> {
        self.repos
            .iter()
            .find(|repo| repo.name == name || repo.aliases.iter().any(|alias| alias == name))
    }

    pub fn candidates(&self) -> Vec<String> {
        self.repos.iter().map(|repo| repo.name.clone()).collect()
    }

    /// Resolution order:
    /// 1. explicit name/alias/path
    /// 2. `--repo` pin
    /// 3. MCP client roots inside a registered repo
    /// 4. cwd inside a registered repo
    /// 5. configured default
    /// 6. the only registered repo
    #[cfg(test)]
    pub fn resolve(&self, requested: Option<&str>, cwd: &Path) -> Result<Repo, ResolveError> {
        self.resolve_with_roots(requested, &[], cwd)
    }

    pub fn resolve_with_roots(
        &self,
        requested: Option<&str>,
        roots: &[PathBuf],
        cwd: &Path,
    ) -> Result<Repo, ResolveError> {
        if let Some(requested) = requested.map(str::trim).filter(|value| !value.is_empty()) {
            if let Some(repo) = self.get(requested) {
                self.ensure_exists(repo)?;
                return Ok(repo.clone());
            }
            if looks_like_path(requested) {
                let path = canonical_or_self(&expand_tilde(requested));
                if let Some(repo) = self.repos.iter().find(|repo| repo.path == path) {
                    self.ensure_exists(repo)?;
                    return Ok(repo.clone());
                }
                return Err(ResolveError::NotRegistered {
                    requested: requested.to_string(),
                    candidates: self.candidates(),
                });
            }
            return Err(ResolveError::NotRegistered {
                requested: requested.to_string(),
                candidates: self.candidates(),
            });
        }

        if let Some(name) = &self.pinned {
            if let Some(repo) = self.get(name) {
                self.ensure_exists(repo)?;
                return Ok(repo.clone());
            }
        }

        for root in roots {
            if let Some(repo) = self.repo_for_cwd(root) {
                self.ensure_exists(repo)?;
                return Ok(repo.clone());
            }
        }

        if let Some(repo) = self.repo_for_cwd(cwd) {
            self.ensure_exists(repo)?;
            return Ok(repo.clone());
        }

        if let Some(name) = &self.default {
            if let Some(repo) = self.get(name) {
                self.ensure_exists(repo)?;
                return Ok(repo.clone());
            }
        }

        if self.repos.len() == 1 {
            let repo = &self.repos[0];
            self.ensure_exists(repo)?;
            return Ok(repo.clone());
        }

        Err(ResolveError::NotSpecified {
            candidates: self.candidates(),
        })
    }

    pub fn repo_for_cwd(&self, cwd: &Path) -> Option<&Repo> {
        let cwd = canonical_or_self(cwd);
        self.repos
            .iter()
            .filter(|repo| cwd.starts_with(&repo.path))
            .max_by_key(|repo| repo.path.components().count())
    }

    fn ensure_exists(&self, repo: &Repo) -> Result<(), ResolveError> {
        // Workspaces are materialized on first `rgctl_index(mode="merge")`;
        // allow resolution so `ensure_indexed` can return an actionable
        // `GRAPH_NOT_FOUND` recovery hint pointing at `mode="merge"`.
        if repo.workspace || repo.path.is_dir() {
            Ok(())
        } else {
            Err(ResolveError::Missing {
                name: repo.name.clone(),
                path: repo.path.clone(),
            })
        }
    }
}

pub fn canonical_or_self(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn looks_like_path(value: &str) -> bool {
    value.starts_with('.')
        || value.starts_with('~')
        || value.starts_with('/')
        || value.starts_with('\\')
        || value.contains('/')
        || value.contains('\\')
}

#[derive(Debug, thiserror::Error)]
pub enum PathError {
    #[error("path does not exist: {0}")]
    Missing(PathBuf),
    #[error("path escapes the repository: {0}")]
    Escapes(PathBuf),
    #[error("path is not under an allowed root: {0}")]
    NotAllowed(PathBuf),
}

/// Resolve an input path relative to the repo and require it to stay inside.
pub fn repo_path(repo: &Repo, input: &str) -> Result<PathBuf, PathError> {
    let expanded = expand_tilde(input);
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        repo.path.join(expanded)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|_| PathError::Missing(joined.clone()))?;
    if !canonical.starts_with(&repo.path) {
        return Err(PathError::Escapes(canonical));
    }
    Ok(canonical)
}

/// Resolve a path that may live either inside the repo or under an explicitly
/// configured allow-list root.
pub fn allowed_path(
    repo: &Repo,
    input: &str,
    allow_paths: &[String],
) -> Result<PathBuf, PathError> {
    let expanded = expand_tilde(input);
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        repo.path.join(expanded)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|_| PathError::Missing(joined.clone()))?;
    if canonical.starts_with(&repo.path) {
        return Ok(canonical);
    }
    for allowed in allow_paths {
        let root = canonical_or_self(&expand_tilde(allowed));
        if canonical.starts_with(root) {
            return Ok(canonical);
        }
    }
    Err(PathError::NotAllowed(canonical))
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name, self.path.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn registry_with(repo_path: &Path) -> Registry {
        let mut config = Config::default();
        config.repos.insert(
            "demo".into(),
            crate::config::RepoConfig {
                path: repo_path.display().to_string(),
                aliases: vec!["d".into()],
                tags: vec![],
            },
        );
        Registry::from_config(&config, None)
    }

    #[test]
    fn resolves_name_alias_and_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let registry = registry_with(&repo_root);

        assert_eq!(
            registry.resolve(Some("demo"), tmp.path()).unwrap().name,
            "demo"
        );
        assert_eq!(
            registry.resolve(Some("d"), tmp.path()).unwrap().name,
            "demo"
        );
        assert_eq!(
            registry.resolve(None, &repo_root.join("src")).unwrap().name,
            "demo"
        );
    }

    #[test]
    fn pins_by_registry_name() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        let mut config = Config::default();
        config.repos.insert(
            "demo".into(),
            crate::config::RepoConfig {
                path: repo_root.display().to_string(),
                aliases: vec![],
                tags: vec![],
            },
        );
        let registry = Registry::from_config(&config, Some(Path::new("demo")));
        assert_eq!(registry.pinned_name(), Some("demo"));
    }

    #[test]
    fn rejects_unknown_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = registry_with(tmp.path());
        let err = registry.resolve(Some("nope"), tmp.path()).unwrap_err();
        assert_eq!(err.code(), "REPO_NOT_REGISTERED");
        assert_eq!(err.candidates(), &["demo".to_string()]);
    }

    #[test]
    fn path_escape_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        fs::write(repo_root.join("inside.txt"), "x").unwrap();
        fs::write(tmp.path().join("outside.txt"), "x").unwrap();

        let repo = Repo {
            name: "demo".into(),
            path: repo_root.canonicalize().unwrap(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        };

        assert!(repo_path(&repo, "inside.txt").is_ok());
        assert!(matches!(
            repo_path(&repo, "../outside.txt"),
            Err(PathError::Escapes(_))
        ));
    }

    #[test]
    fn loads_workspaces_and_resolves_client_roots_before_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();

        let mut config = Config::default();
        config.repos.insert(
            "first".into(),
            crate::config::RepoConfig {
                path: first.display().to_string(),
                aliases: vec![],
                tags: vec![],
            },
        );
        config.repos.insert(
            "second".into(),
            crate::config::RepoConfig {
                path: second.display().to_string(),
                aliases: vec![],
                tags: vec![],
            },
        );
        config.workspaces.insert(
            "combined".into(),
            crate::config::WorkspaceConfig {
                repos: vec!["first".into(), "second".into()],
            },
        );

        let registry = Registry::from_config(&config, None);
        let ws = registry.resolve(Some("combined"), tmp.path()).unwrap();
        assert!(ws.workspace);
        assert_eq!(ws.name, "combined");

        let resolved = registry
            .resolve_with_roots(None, std::slice::from_ref(&second), &first)
            .unwrap();
        assert_eq!(resolved.name, "second");
    }
}
