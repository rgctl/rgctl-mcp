//! `add`, `list`, `remove`, `doctor`, `status`, `index`, and `where`.

use std::path::PathBuf;

use anyhow::{Result, bail};
use serde_json::json;

use crate::cli::{AddArgs, Cli, DoctorArgs, IndexCliArgs, ListArgs, RemoveArgs, StatusCliArgs};
use crate::config::{Config, expand_tilde};
use crate::envelope::Envelope;
use crate::error::ToolError;
use crate::registry::{Registry, canonical_or_self};
use crate::runner::Runner;
use crate::state::AppState;
use crate::tools;

pub fn add(cli: &Cli, args: AddArgs) -> Result<()> {
    let mut config = Config::load(cli.config.as_deref())?;
    let path = canonical_or_self(&expand_tilde(&args.path));
    if !path.is_dir() {
        bail!("not a directory: {}", path.display());
    }
    let name = args.name.unwrap_or_else(|| {
        path.file_name()
            .and_then(|value| value.to_str())
            .map(slug)
            .unwrap_or_else(|| "repo".to_string())
    });
    if let Some(existing) = config.repos.get(&name) {
        let existing_path = canonical_or_self(&expand_tilde(&existing.path));
        if existing_path != path {
            bail!(
                "repo '{name}' already points at {}; choose another --name",
                existing_path.display()
            );
        }
    }
    config.upsert_repo(&name, path.clone(), args.aliases.clone());
    if args.default || config.defaults.repo.is_none() {
        config.defaults.repo = Some(name.clone());
    }
    let saved = config.save(cli.config.as_deref())?;
    println!("registered '{name}' → {}", path.display());
    println!("config: {}", saved.display());
    Ok(())
}

pub fn list(cli: &Cli, args: ListArgs) -> Result<()> {
    let config = Config::load(cli.config.as_deref())?;
    let registry = Registry::from_config(&config, None);
    if args.json {
        let rows: Vec<_> = registry
            .repos()
            .iter()
            .map(|repo| {
                json!({
                    "name": repo.name,
                    "path": repo.path.display().to_string(),
                    "aliases": repo.aliases,
                    "tags": repo.tags,
                    "indexed": repo.is_indexed(),
                    "default": registry.default_name() == Some(repo.name.as_str()),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if registry.repos().is_empty() {
        println!("no repositories registered; run `rgctl-mcp add .`");
        return Ok(());
    }
    for repo in registry.repos() {
        let marker = if registry.default_name() == Some(repo.name.as_str()) {
            "*"
        } else {
            " "
        };
        let indexed = if repo.is_indexed() {
            "indexed"
        } else {
            "not indexed"
        };
        println!(
            "{marker} {:<24} {:<10} {}",
            repo.name,
            indexed,
            repo.path.display()
        );
    }
    Ok(())
}

pub fn remove(cli: &Cli, args: RemoveArgs) -> Result<()> {
    let mut config = Config::load(cli.config.as_deref())?;
    if config.repos.remove(&args.name).is_none() {
        bail!("no repo named '{}'", args.name);
    }
    if config.defaults.repo.as_deref() == Some(args.name.as_str()) {
        config.defaults.repo = None;
    }
    let saved = config.save(cli.config.as_deref())?;
    println!("removed '{}'; config: {}", args.name, saved.display());
    Ok(())
}

pub async fn doctor(cli: &Cli, args: DoctorArgs) -> Result<()> {
    let config = Config::load(cli.config.as_deref())?;
    let runner = Runner::discover(&config, cli.rgctl_binary.as_deref()).await?;
    let registry = Registry::from_config(&config, cli.repo.as_deref());
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rgctl-mcp"));

    let mut repos = Vec::new();
    for repo in registry.repos() {
        let indexed = repo.is_indexed();
        let status = if indexed {
            let argv = vec!["status".to_string()];
            match runner.run_json(repo, &argv).await {
                Ok(output) if output.success() => output.payload().cloned(),
                Ok(output) if output.is_missing_status() => output.docs.first().cloned(),
                Ok(output) => Some(
                    output
                        .to_tool_error()
                        .into_result()
                        .structured_content
                        .unwrap_or_default(),
                ),
                Err(error) => Some(json!({ "error": error.to_string() })),
            }
        } else {
            None
        };
        let current = status
            .as_ref()
            .and_then(|value| value.get("index_current"))
            .and_then(serde_json::Value::as_bool);
        let dirty = status
            .as_ref()
            .and_then(|value| value.get("dirty_files"))
            .and_then(serde_json::Value::as_u64);
        repos.push(json!({
            "name": repo.name,
            "path": repo.path.display().to_string(),
            "indexed": indexed,
            "index_current": current,
            "dirty_files": dirty,
        }));
    }

    let clients = detected_clients();
    let report = json!({
        "rgctl": {
            "path": runner.binary().display().to_string(),
            "version": runner.version().to_string(),
        },
        "mcp": {
            "binary": exe.display().to_string(),
            "version": env!("CARGO_PKG_VERSION"),
        },
        "config": crate::config::config_path().display().to_string(),
        "transport": config.server.transport,
        "repos": repos,
        "clients": clients,
        "warnings": registry.warnings,
    });

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!(
        "rgctl       v{}  {}",
        runner.version(),
        runner.binary().display()
    );
    println!(
        "rgctl-mcp   v{}  {}",
        env!("CARGO_PKG_VERSION"),
        exe.display()
    );
    println!("config      {}", crate::config::config_path().display());
    println!("transport   {}", config.server.transport);
    println!(
        "clients     {}",
        if clients.is_empty() {
            "none detected".to_string()
        } else {
            clients.join(", ")
        }
    );
    println!();
    if registry.repos().is_empty() {
        println!("repos       none registered; run `rgctl-mcp add .`");
    } else {
        for row in &repos {
            let name = row["name"].as_str().unwrap_or("?");
            let indexed = row["indexed"].as_bool().unwrap_or(false);
            let current = row["index_current"].as_bool();
            let dirty = row["dirty_files"].as_u64().unwrap_or(0);
            let state = match (indexed, current) {
                (false, _) => "not indexed".to_string(),
                (true, Some(false)) => format!("stale ({dirty} files)"),
                (true, Some(true)) => "current".to_string(),
                (true, None) => "indexed".to_string(),
            };
            println!(
                "  {:<22} {:<20} {}",
                name,
                state,
                row["path"].as_str().unwrap_or("")
            );
        }
    }
    for warning in &registry.warnings {
        println!("warning: {warning}");
    }
    Ok(())
}

pub async fn where_is(cli: &Cli) -> Result<()> {
    let config = Config::load(cli.config.as_deref())?;
    let runner = Runner::discover(&config, cli.rgctl_binary.as_deref()).await?;
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rgctl-mcp"));
    println!("rgctl-mcp  {}", exe.display());
    println!(
        "rgctl      {} (v{})",
        runner.binary().display(),
        runner.version()
    );
    println!("config     {}", crate::config::config_path().display());
    println!("state      {}", crate::config::state_dir().display());
    Ok(())
}

pub async fn status(cli: &Cli, args: StatusCliArgs) -> Result<()> {
    let state = AppState::load(
        cli.config.clone(),
        cli.repo.clone(),
        cli.rgctl_binary.clone(),
    )
    .await?;
    let envelope = tools::status::run(
        &state,
        tools::status::StatusArgs {
            repo: args.repo,
            refresh: Some(true),
        },
    )
    .await
    .map_err(tool_error_to_anyhow)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&envelope.0)?);
    } else {
        print_envelope_summary(&envelope.0);
    }
    Ok(())
}

pub async fn index(cli: &Cli, args: IndexCliArgs) -> Result<()> {
    let state = AppState::load(
        cli.config.clone(),
        cli.repo.clone(),
        cli.rgctl_binary.clone(),
    )
    .await?;
    let mode = parse_mode(&args.mode)?;
    let envelope = tools::index::run(
        &state,
        tools::index::IndexArgs {
            repo: args.repo.clone(),
            mode,
            languages: Some(args.languages.clone()),
            exclude: Some(args.exclude.clone()),
            workspace: args.workspace.clone(),
        },
    )
    .await
    .map_err(tool_error_to_anyhow)?;

    let job_id = envelope
        .0
        .data
        .get("job_id")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);

    if !args.wait {
        println!("{}", serde_json::to_string_pretty(&envelope.0)?);
        return Ok(());
    }

    let Some(job_id) = job_id else {
        bail!("index did not return a job id");
    };
    loop {
        let record = state
            .jobs
            .get(&job_id)
            .ok_or_else(|| anyhow::anyhow!("job {job_id} disappeared"))?;
        if record.status != "running" {
            println!("{}", serde_json::to_string_pretty(&record)?);
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

fn parse_mode(value: &str) -> Result<tools::index::IndexMode> {
    match value {
        "discover" => Ok(tools::index::IndexMode::Discover),
        "full" => Ok(tools::index::IndexMode::Full),
        "update" => Ok(tools::index::IndexMode::Update),
        "semantic_index" | "semantic-index" | "semantic" => {
            Ok(tools::index::IndexMode::SemanticIndex)
        }
        "merge" => Ok(tools::index::IndexMode::Merge),
        other => bail!("unknown index mode '{other}'"),
    }
}

fn print_envelope_summary(envelope: &Envelope) {
    println!("repo: {}", envelope.repo);
    println!("path: {}", envelope.path);
    println!(
        "rgctl: v{}  command: {}  schema: {}",
        envelope.rgctl.version, envelope.rgctl.command, envelope.rgctl.schema_version
    );
    if let Some(index) = &envelope.index {
        let missing = envelope
            .data
            .get("status")
            .and_then(serde_json::Value::as_str)
            == Some("missing");
        println!(
            "index: {} (checked {}, dirty {})",
            if missing {
                "missing"
            } else if index.current {
                "current"
            } else {
                "stale"
            },
            index.checked_at,
            index.dirty_files.unwrap_or(0)
        );
    }
    for warning in &envelope.warnings {
        println!("warning: {warning}");
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&envelope.data).unwrap_or_default()
    );
}

fn tool_error_to_anyhow(error: ToolError) -> anyhow::Error {
    anyhow::anyhow!("{}: {}", error.code, error.message)
}

fn detected_clients() -> Vec<String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut clients = Vec::new();
    if home.join(".cursor").is_dir() {
        clients.push("cursor".to_string());
    }
    if home.join(".codex").is_dir() {
        clients.push("codex".to_string());
    }
    if home.join(".claude").is_dir() {
        clients.push("claude".to_string());
    }
    clients
}

fn slug(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}
