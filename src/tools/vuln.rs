//! `rgctl_vuln`: OSV fetch, reachability analysis, triage, deps check,
//! threat modeling, and sink-first taint.

use std::path::{Path, PathBuf};

use rmcp::Json;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::envelope::{Envelope, VulnInfo};
use crate::error::{ToolError, recovery_tool};
use crate::registry::{PathError, Repo, allowed_path};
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
    fn as_str(&self) -> &'static str {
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

    fn is_job(&self) -> bool {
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
    /// Trivy/Grype/OSV-Scanner JSON path.
    pub from_report: Option<String>,
    /// Never contact the network; use the local `.rgctl/osv/` cache.
    pub offline: Option<bool>,
    /// threat_model only: permit live OSV queries when no cache exists.
    pub online: Option<bool>,
    #[serde(default)]
    pub with_dep_stubs: Option<bool>,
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

pub async fn run(state: &AppState, args: VulnArgs) -> Result<Json<Envelope>, ToolError> {
    let repo = state.resolve_repo(args.repo.as_deref())?;
    state.ensure_indexed(&repo)?;

    let mut warnings = Vec::new();
    let network_allowed = state.config.vuln.network;
    let offline = args
        .offline
        .unwrap_or(matches!(args.op, VulnOp::Analyze | VulnOp::ThreatModel));

    let mut network_used = false;
    let mut osv_source = "none".to_string();
    let mut report_age_hours = None;

    let argv = match args.op {
        VulnOp::Fetch => {
            if !network_allowed {
                return Err(network_denied(&repo));
            }
            network_used = true;
            osv_source = "network".into();
            let mut argv = vec!["vuln".to_string(), "fetch".to_string()];
            argv.push("--osv-api-url".into());
            argv.push(state.config.vuln.osv_api_url.clone());
            append_include_args(state, &repo, &args, &mut argv)?;
            if let Some(sbom) = args.sbom.as_deref() {
                argv.push("--sbom".into());
                argv.push(optional_path(state, &repo, sbom)?);
            }
            argv
        }
        VulnOp::Scan => {
            let mut argv = vec!["vuln".to_string(), "scan".to_string()];
            let choice = scan_osv(state, &repo, args.osv.as_deref(), offline)?;
            let osv = choice.path;
            osv_source = choice.source;
            report_age_hours = choice.age_hours;
            if let Some(path) = &osv {
                argv.push("--osv".into());
                argv.push(path.display().to_string());
            } else {
                if !network_allowed {
                    return Err(network_denied(&repo));
                }
                network_used = true;
            }
            if offline {
                argv.push("--offline".into());
            }
            append_common_vuln_args(state, &repo, &args, &mut argv)?;
            if network_used {
                argv.push("--osv-api-url".into());
                argv.push(state.config.vuln.osv_api_url.clone());
            }
            argv
        }
        VulnOp::Analyze => {
            let mut argv = vec!["vuln".to_string(), "analyze".to_string()];
            let choice = scan_osv(state, &repo, args.osv.as_deref(), offline)?;
            let osv = choice.path;
            osv_source = choice.source;
            report_age_hours = choice.age_hours;
            if let Some(path) = &osv {
                argv.push("--osv".into());
                argv.push(path.display().to_string());
            } else if !offline {
                if !network_allowed {
                    return Err(network_denied(&repo));
                }
                network_used = true;
                osv_source = "network".into();
                argv.push("--osv-api-url".into());
                argv.push(state.config.vuln.osv_api_url.clone());
            } else {
                return Err(super::common::missing_osv_error(&repo));
            }
            if offline {
                argv.push("--offline".into());
            }
            append_common_vuln_args(state, &repo, &args, &mut argv)?;
            argv
        }
        VulnOp::Triage | VulnOp::DepsCheck => {
            let Some((path, source, age)) =
                scan_osv(state, &repo, args.osv.as_deref(), true)?.into_path()
            else {
                return Err(super::common::missing_osv_error(&repo));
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
                append_include_args(state, &repo, &args, &mut argv)?;
                argv
            }
        }
        VulnOp::ThreatModel => {
            let mut argv = vec!["vuln".to_string(), "threat-model".to_string()];
            if let Some(explicit) = args.osv.as_deref().filter(|value| !value.is_empty()) {
                let path = if explicit.eq_ignore_ascii_case("latest") {
                    latest_osv(&repo)?
                } else {
                    allowed_path(&repo, explicit, &state.config.vuln.allow_paths)
                        .map_err(|error| path_error(&repo, error))?
                };
                osv_source = format!("cache:{}", path.display());
                report_age_hours = age_hours(&path);
                argv.push("--osv".into());
                argv.push(path.display().to_string());
            }
            if args.online.unwrap_or(false) {
                if !network_allowed {
                    return Err(network_denied(&repo));
                }
                network_used = true;
                argv.push("--online".into());
                argv.push("--osv-api-url".into());
                argv.push(state.config.vuln.osv_api_url.clone());
            } else {
                if osv_source == "none" {
                    let path = latest_osv(&repo)?;
                    osv_source = format!("cache:{}", path.display());
                    report_age_hours = age_hours(&path);
                    argv.push("--osv".into());
                    argv.push(path.display().to_string());
                }
                argv.push("--offline".into());
            }
            if let Some(max_depth) = args.max_depth {
                argv.push("--max-depth".into());
                argv.push(max_depth.clamp(1, 32).to_string());
            }
            if let Some(max_pdg) = args.max_pdg_functions {
                argv.push("--max-pdg-functions".into());
                argv.push(
                    max_pdg
                        .clamp(1, state.config.vuln.max_pdg_functions.max(1))
                        .to_string(),
                );
            }
            append_common_vuln_args(state, &repo, &args, &mut argv)?;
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
                return Err(super::common::cfg_missing_error(&repo));
            }
            let argv = vec![
                "taint".to_string(),
                "--sink".to_string(),
                sink.to_string(),
                "--source".to_string(),
                "external".to_string(),
                "--depth".to_string(),
                args.depth.unwrap_or(8).clamp(1, 32).to_string(),
            ];
            argv
        }
    };

    if report_age_hours.is_some_and(|age| age > state.config.vuln.max_age_hours) {
        warnings.push(format!(
            "OSV cache is {}h old (max_age_hours={}); run rgctl_vuln(op=\"fetch\")",
            report_age_hours.unwrap_or_default(),
            state.config.vuln.max_age_hours
        ));
    }

    let vuln_info = VulnInfo {
        op: args.op.as_str().to_string(),
        osv_source: osv_source.clone(),
        offline,
        network_used,
        report_age_hours,
    };

    if args.op.is_job()
        || (args.run_async.unwrap_or(false)
            && matches!(args.op, VulnOp::Analyze | VulnOp::ThreatModel))
    {
        let record = state.jobs.start(&repo, args.op.as_str(), &argv)?;
        let data = json!({
            "job_id": record.id,
            "status": record.status,
            "op": args.op.as_str(),
            "mode": args.op.as_str(),
            "network_used": network_used,
            "osv_source": osv_source,
        });
        return Ok(Json(state.envelope(
            &repo,
            &format!("vuln {}", args.op.as_str().replace('_', "-")),
            "1",
            0,
            data,
            warnings,
            Some(vuln_info),
        )));
    }

    let executed = super::common::execute(state, &repo, &argv, "vuln").await?;
    Ok(Json(state.envelope(
        &repo,
        &executed.command,
        &executed.schema_version,
        executed.duration_ms,
        executed.data,
        warnings,
        Some(vuln_info),
    )))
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
    state: &AppState,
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
        let path = allowed_path(repo, explicit, &state.config.vuln.allow_paths)
            .map_err(|error| path_error(repo, error))?;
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
    state: &AppState,
    repo: &Repo,
    args: &VulnArgs,
    argv: &mut Vec<String>,
) -> Result<(), ToolError> {
    if let Some(sbom) = args.sbom.as_deref() {
        argv.push("--sbom".into());
        argv.push(optional_path(state, repo, sbom)?);
    }
    if let Some(report) = args.from_report.as_deref() {
        argv.push("--from-report".into());
        argv.push(optional_path(state, repo, report)?);
    }
    if args.with_dep_stubs.unwrap_or(false) {
        argv.push("--with-dep-stubs".into());
    }
    if args.strict_reachability.unwrap_or(false) {
        argv.push("--strict-reachability".into());
    }
    append_include_args(state, repo, args, argv)?;
    Ok(())
}

fn append_include_args(
    state: &AppState,
    repo: &Repo,
    args: &VulnArgs,
    argv: &mut Vec<String>,
) -> Result<(), ToolError> {
    for path in args.include_jars.iter().flatten() {
        argv.push("--include-jars".into());
        argv.push(optional_path(state, repo, path)?);
    }
    for path in args.include_node_modules.iter().flatten() {
        argv.push("--include-node-modules".into());
        argv.push(optional_path(state, repo, path)?);
    }
    Ok(())
}

fn optional_path(state: &AppState, repo: &Repo, input: &str) -> Result<String, ToolError> {
    allowed_path(repo, input, &state.config.vuln.allow_paths)
        .map(|path| path.display().to_string())
        .map_err(|error| path_error(repo, error))
}

fn path_error(repo: &Repo, error: PathError) -> ToolError {
    ToolError::new("PATH_NOT_ALLOWED", error.to_string()).repo(&repo.name)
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

#[allow(dead_code)]
fn data_with_context(data: Value, context: Value) -> Value {
    json!({ "data": data, "context": context })
}
