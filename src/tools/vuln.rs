//! `rgctl_vuln`: OSV fetch, reachability analysis, triage, deps check,
//! threat modeling, and sink-first taint.

use std::path::{Path, PathBuf};

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::config::VulnConfig;
use crate::envelope::{Envelope, VulnInfo};
use crate::error::{ToolError, recovery_tool};
use crate::registry::{Repo, allowed_path};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VulnOp {
    Scan,
    Fetch,
    Analyze,
    Triage,
    DepsCheck,
    ThreatModel,
    Taint,
}

impl VulnOp {
    fn as_str(self) -> &'static str {
        match self {
            Self::Scan => "scan",
            Self::Fetch => "fetch",
            Self::Analyze => "analyze",
            Self::Triage => "triage",
            Self::DepsCheck => "deps_check",
            Self::ThreatModel => "threat_model",
            Self::Taint => "taint",
        }
    }

    fn is_job(self) -> bool {
        matches!(self, Self::Scan | Self::Fetch)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VulnArgs {
    pub repo: Option<String>,
    pub op: VulnOp,
    /// `latest` or a path under `.rgctl/osv/` (or an allowed root).
    pub osv: Option<String>,
    /// CycloneDX/SPDX JSON path.
    pub sbom: Option<String>,
    /// Trivy/Grype/OSV-Scanner JSON path (bypasses OSV cache and network fetch).
    pub from_report: Option<String>,
    /// Never contact the network; use the local `.rgctl/osv/` cache.
    pub offline: Option<bool>,
    /// threat_model only: permit live OSV queries when no cache exists.
    pub online: Option<bool>,
    #[serde(default)]
    pub with_dep_stubs: Option<bool>,
    /// scan / analyze only: elevate inconclusive findings to exploitable.
    #[serde(default)]
    pub strict_reachability: Option<bool>,
    /// taint sink symbol.
    pub sink: Option<String>,
    pub depth: Option<usize>,
    pub max_depth: Option<usize>,
    pub max_pdg_functions: Option<usize>,
    pub include_jars: Option<Vec<String>>,
    pub include_node_modules: Option<Vec<String>>,
    /// Run analyze/threat_model as a background job.
    #[serde(default, rename = "async")]
    pub run_async: Option<bool>,
}

#[derive(Debug)]
pub struct VulnPlan {
    pub argv: Vec<String>,
    pub vuln_info: VulnInfo,
    pub warnings: Vec<String>,
}

pub async fn run(
    state: &AppState,
    args: VulnArgs,
    cancel: Option<CancellationToken>,
) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let is_job_op = args.op.is_job();
    let run_async =
        args.run_async.unwrap_or(false) && matches!(args.op, VulnOp::Analyze | VulnOp::ThreatModel);

    let (config, _) = state.snapshot();
    let repo_for_plan = repo.clone();
    let vuln_config = config.vuln;
    let plan = tokio::task::spawn_blocking(move || build_plan(&vuln_config, &repo_for_plan, &args))
        .await
        .map_err(|error| ToolError::new("INTERNAL_ERROR", format!("vuln plan task: {error}")))??;

    let mut warnings = super::common::stale_warnings(state.cached_index(&repo).as_ref());
    warnings.extend(plan.warnings);

    let op = plan.vuln_info.op.clone();

    if is_job_op || run_async {
        let record = state.jobs.start(&repo, &op, &plan.argv)?;
        let data = json!({
            "job_id": record.id,
            "status": record.status,
            "op": op,
            "mode": op,
            "network_used": plan.vuln_info.network_used,
            "osv_source": plan.vuln_info.osv_source,
        });
        return Ok(Json(state.envelope(
            &repo,
            &format!("vuln {}", op.replace('_', "-")),
            "1",
            0,
            data,
            warnings,
            Some(plan.vuln_info),
        )));
    }

    let executed =
        super::common::execute_cancellable(state, &repo, &plan.argv, "vuln", cancel).await?;
    Ok(Json(state.envelope(
        &repo,
        &executed.command,
        &executed.schema_version,
        executed.duration_ms,
        executed.data,
        warnings,
        Some(plan.vuln_info),
    )))
}

pub fn build_plan(
    config: &VulnConfig,
    repo: &Repo,
    args: &VulnArgs,
) -> Result<VulnPlan, ToolError> {
    let mut warnings = Vec::new();
    let network_allowed = config.network;
    let has_from_report = args
        .from_report
        .as_deref()
        .map(str::trim)
        .is_some_and(|v| !v.is_empty());
    let offline = args
        .offline
        .unwrap_or(has_from_report || matches!(args.op, VulnOp::Analyze | VulnOp::ThreatModel));

    let mut network_used = false;
    let mut osv_source = "none".to_string();
    let mut report_age_hours = None;

    let argv = match args.op {
        VulnOp::Fetch => {
            if !network_allowed {
                return Err(network_denied(repo));
            }
            network_used = true;
            osv_source = "network".into();
            let mut argv = vec!["vuln".to_string(), "fetch".to_string()];
            argv.push("--osv-api-url".into());
            argv.push(config.osv_api_url.clone());
            append_include_args(config, repo, args, &mut argv)?;
            if let Some(sbom) = args.sbom.as_deref().filter(|v| !v.is_empty()) {
                argv.push("--sbom".into());
                argv.push(optional_path(config, repo, sbom)?);
            }
            argv
        }
        VulnOp::Scan => {
            let mut argv = vec!["vuln".to_string(), "scan".to_string()];
            if let Some(report) = args.from_report.as_deref().filter(|v| !v.trim().is_empty()) {
                let resolved = optional_path(config, repo, report)?;
                osv_source = format!("report:{resolved}");
            } else {
                let choice = scan_osv(config, repo, args.osv.as_deref(), offline)?;
                osv_source = choice.source;
                report_age_hours = choice.age_hours;
                if let Some(path) = &choice.path {
                    argv.push("--osv".into());
                    argv.push(path.display().to_string());
                } else {
                    if !network_allowed {
                        return Err(network_denied(repo));
                    }
                    network_used = true;
                }
            }
            if offline && !has_from_report {
                argv.push("--offline".into());
            }
            append_common_vuln_args(config, repo, args, true, &mut argv)?;
            if network_used {
                argv.push("--osv-api-url".into());
                argv.push(config.osv_api_url.clone());
            }
            argv
        }
        VulnOp::Analyze => {
            let mut argv = vec!["vuln".to_string(), "analyze".to_string()];
            if let Some(report) = args.from_report.as_deref().filter(|v| !v.trim().is_empty()) {
                let resolved = optional_path(config, repo, report)?;
                osv_source = format!("report:{resolved}");
            } else {
                let choice = scan_osv(config, repo, args.osv.as_deref(), offline)?;
                osv_source = choice.source;
                report_age_hours = choice.age_hours;
                if let Some(path) = &choice.path {
                    argv.push("--osv".into());
                    argv.push(path.display().to_string());
                } else if !offline {
                    if !network_allowed {
                        return Err(network_denied(repo));
                    }
                    network_used = true;
                    osv_source = "network".into();
                    argv.push("--osv-api-url".into());
                    argv.push(config.osv_api_url.clone());
                } else {
                    return Err(super::common::missing_osv_error(repo));
                }
            }
            if offline && !has_from_report {
                argv.push("--offline".into());
            }
            append_common_vuln_args(config, repo, args, true, &mut argv)?;
            argv
        }
        VulnOp::Triage | VulnOp::DepsCheck => {
            let Some((path, source, age)) =
                scan_osv(config, repo, args.osv.as_deref(), true)?.into_path()
            else {
                return Err(super::common::missing_osv_error(repo));
            };
            osv_source = source;
            report_age_hours = age;
            if matches!(args.op, VulnOp::Triage) {
                vec![
                    "vuln".to_string(),
                    "triage".to_string(),
                    "--osv".to_string(),
                    path.display().to_string(),
                ]
            } else {
                let mut argv = vec![
                    "deps".to_string(),
                    "check".to_string(),
                    "--osv".to_string(),
                    path.display().to_string(),
                ];
                append_include_args(config, repo, args, &mut argv)?;
                argv
            }
        }
        VulnOp::ThreatModel => {
            if args.strict_reachability.unwrap_or(false) {
                return Err(ToolError::new(
                    "INVALID_ARGUMENT",
                    "strict_reachability is only supported for scan/analyze, not threat_model",
                ));
            }
            let mut argv = vec!["vuln".to_string(), "threat-model".to_string()];
            if let Some(report) = args.from_report.as_deref().filter(|v| !v.trim().is_empty()) {
                let resolved = optional_path(config, repo, report)?;
                osv_source = format!("report:{resolved}");
                argv.push("--offline".into());
            } else {
                if let Some(explicit) = args.osv.as_deref().filter(|value| !value.is_empty()) {
                    let path = if explicit.eq_ignore_ascii_case("latest") {
                        latest_osv(repo)?
                    } else {
                        allowed_path(repo, explicit, &config.allow_paths)
                            .map_err(|error| super::common::path_error(repo, error))?
                    };
                    osv_source = format!("cache:{}", path.display());
                    report_age_hours = age_hours(&path);
                    argv.push("--osv".into());
                    argv.push(path.display().to_string());
                }
                if args.online.unwrap_or(false) {
                    if !network_allowed {
                        return Err(network_denied(repo));
                    }
                    network_used = true;
                    if osv_source == "none" {
                        osv_source = "network".into();
                    }
                    argv.push("--online".into());
                    argv.push("--osv-api-url".into());
                    argv.push(config.osv_api_url.clone());
                } else {
                    if osv_source == "none" {
                        let path = latest_osv(repo)?;
                        osv_source = format!("cache:{}", path.display());
                        report_age_hours = age_hours(&path);
                        argv.push("--osv".into());
                        argv.push(path.display().to_string());
                    }
                    argv.push("--offline".into());
                }
            }
            if args.max_depth.is_some() {
                let max_depth = super::common::clamp_usize(
                    "max_depth",
                    args.max_depth,
                    8,
                    1,
                    32,
                    &mut warnings,
                );
                argv.push("--max-depth".into());
                argv.push(max_depth.to_string());
            }
            if args.max_pdg_functions.is_some() {
                let cap = config.max_pdg_functions.max(1);
                let max_pdg = super::common::clamp_usize(
                    "max_pdg_functions",
                    args.max_pdg_functions,
                    cap,
                    1,
                    cap,
                    &mut warnings,
                );
                argv.push("--max-pdg-functions".into());
                argv.push(max_pdg.to_string());
            }
            append_common_vuln_args(config, repo, args, false, &mut argv)?;
            argv
        }
        VulnOp::Taint => {
            let sink = args
                .sink
                .as_deref()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ToolError::new("INVALID_ARGUMENT", "sink is required for taint"))?;
            let cfg = repo
                .artifact_dir()
                .join("analysis")
                .join("cfg_pdg.archive.bin");
            if !cfg.is_file() {
                return Err(super::common::cfg_missing_error(repo));
            }
            let depth = super::common::clamp_usize("depth", args.depth, 8, 1, 32, &mut warnings);
            vec![
                "taint".to_string(),
                "--sink".to_string(),
                sink.to_string(),
                "--source".to_string(),
                "external".to_string(),
                "--depth".to_string(),
                depth.to_string(),
            ]
        }
    };

    if report_age_hours.is_some_and(|age| age > config.max_age_hours) {
        warnings.push(format!(
            "OSV cache is {}h old (max_age_hours={}); run rgctl_vuln(op=\"fetch\")",
            report_age_hours.unwrap_or_default(),
            config.max_age_hours
        ));
    }

    let vuln_info = VulnInfo {
        op: args.op.as_str().to_string(),
        osv_source,
        offline,
        network_used,
        report_age_hours,
    };

    Ok(VulnPlan {
        argv,
        vuln_info,
        warnings,
    })
}

struct OsvChoice {
    path: Option<PathBuf>,
    source: String,
    age_hours: Option<u64>,
}

impl OsvChoice {
    fn into_path(self) -> Option<(PathBuf, String, Option<u64>)> {
        self.path.map(|path| (path, self.source, self.age_hours))
    }
}

fn scan_osv(
    config: &VulnConfig,
    repo: &Repo,
    explicit: Option<&str>,
    offline: bool,
) -> Result<OsvChoice, ToolError> {
    if let Some(explicit) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        if explicit.eq_ignore_ascii_case("latest") {
            return latest_osv(repo).map(|path| OsvChoice {
                age_hours: age_hours(&path),
                source: format!("cache:{}", path.display()),
                path: Some(path),
            });
        }
        let path = allowed_path(repo, explicit, &config.allow_paths)
            .map_err(|error| super::common::path_error(repo, error))?;
        return Ok(OsvChoice {
            source: format!("cache:{}", path.display()),
            age_hours: age_hours(&path),
            path: Some(path),
        });
    }

    if offline {
        return latest_osv(repo).map(|path| OsvChoice {
            age_hours: age_hours(&path),
            source: format!("cache:{}", path.display()),
            path: Some(path),
        });
    }

    Ok(OsvChoice {
        path: None,
        source: "network".to_string(),
        age_hours: None,
    })
}

fn latest_osv(repo: &Repo) -> Result<PathBuf, ToolError> {
    let root = repo.artifact_dir().join("osv");
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
                continue;
            };
            if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
                newest = Some((modified, path));
            }
        }
    }
    newest
        .map(|(_, path)| path)
        .ok_or_else(|| super::common::missing_osv_error(repo))
}

fn age_hours(path: &Path) -> Option<u64> {
    let modified = path.metadata().ok()?.modified().ok()?;
    modified
        .elapsed()
        .ok()
        .map(|duration| duration.as_secs() / 3600)
}

fn append_common_vuln_args(
    config: &VulnConfig,
    repo: &Repo,
    args: &VulnArgs,
    allow_strict_reachability: bool,
    argv: &mut Vec<String>,
) -> Result<(), ToolError> {
    if let Some(sbom) = args.sbom.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--sbom".into());
        argv.push(optional_path(config, repo, sbom)?);
    }
    if let Some(report) = args.from_report.as_deref().filter(|v| !v.is_empty()) {
        argv.push("--from-report".into());
        argv.push(optional_path(config, repo, report)?);
    }
    if args.with_dep_stubs.unwrap_or(false) {
        argv.push("--with-dep-stubs".into());
    }
    if allow_strict_reachability && args.strict_reachability.unwrap_or(false) {
        argv.push("--strict-reachability".into());
    }
    append_include_args(config, repo, args, argv)?;
    Ok(())
}

fn append_include_args(
    config: &VulnConfig,
    repo: &Repo,
    args: &VulnArgs,
    argv: &mut Vec<String>,
) -> Result<(), ToolError> {
    for path in args.include_jars.iter().flatten() {
        argv.push("--include-jars".into());
        argv.push(optional_path(config, repo, path)?);
    }
    for path in args.include_node_modules.iter().flatten() {
        argv.push("--include-node-modules".into());
        argv.push(optional_path(config, repo, path)?);
    }
    Ok(())
}

fn optional_path(config: &VulnConfig, repo: &Repo, input: &str) -> Result<String, ToolError> {
    allowed_path(repo, input, &config.allow_paths)
        .map(|path| path.display().to_string())
        .map_err(|error| super::common::path_error(repo, error))
}

fn network_denied(repo: &Repo) -> ToolError {
    ToolError::new(
        "NETWORK_DENIED",
        "OSV network access is disabled by config ([vuln] network = false)",
    )
    .repo(&repo.name)
    .recovery(recovery_tool(
        "rgctl_vuln",
        json!({ "repo": repo.name, "op": "analyze", "osv": "latest", "offline": true }),
        Some("set [vuln] network = true in ~/.config/rgctl-mcp/config.toml".to_string()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_repo(dir: &std::path::Path) -> Repo {
        Repo {
            name: "demo".into(),
            path: dir.canonicalize().unwrap(),
            aliases: vec![],
            tags: vec![],
            pinned: false,
            workspace: false,
        }
    }

    fn base_args(op: VulnOp) -> VulnArgs {
        VulnArgs {
            repo: None,
            op,
            osv: None,
            sbom: None,
            from_report: None,
            offline: None,
            online: None,
            with_dep_stubs: None,
            strict_reachability: None,
            sink: None,
            depth: None,
            max_depth: None,
            max_pdg_functions: None,
            include_jars: None,
            include_node_modules: None,
            run_async: None,
        }
    }

    #[test]
    fn threat_model_rejects_strict_reachability() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = test_repo(tmp.path());
        let mut args = base_args(VulnOp::ThreatModel);
        args.strict_reachability = Some(true);
        let err = build_plan(&VulnConfig::default(), &repo, &args).unwrap_err();
        assert_eq!(err.code(), "INVALID_ARGUMENT");
    }

    #[test]
    fn from_report_bypasses_osv_cache_and_network_for_scan_analyze_and_threat_model() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("trivy.json"), "{}").unwrap();
        let repo = test_repo(tmp.path());
        let cfg = VulnConfig {
            network: false,
            ..Default::default()
        };

        for op in [VulnOp::Scan, VulnOp::Analyze, VulnOp::ThreatModel] {
            let mut args = base_args(op);
            args.from_report = Some("trivy.json".into());
            let plan = build_plan(&cfg, &repo, &args).unwrap();
            assert!(!plan.vuln_info.network_used);
            assert!(plan.vuln_info.osv_source.starts_with("report:"));
            assert!(plan.argv.contains(&"--from-report".to_string()));
            assert!(!plan.argv.contains(&"--osv-api-url".to_string()));
            assert!(!plan.argv.contains(&"--strict-reachability".to_string()));
        }
    }

    #[test]
    fn taint_requires_cfg_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = test_repo(tmp.path());
        let mut args = base_args(VulnOp::Taint);
        args.sink = Some("ObjectMapper.readValue".into());
        let err = build_plan(&VulnConfig::default(), &repo, &args).unwrap_err();
        assert_eq!(err.code(), "CFG_NOT_INDEXED");
    }
}
