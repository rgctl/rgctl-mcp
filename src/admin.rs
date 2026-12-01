//! `add`, `list`, `remove`, `doctor`, `status`, `index`, and `where`.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::cli::{AddArgs, Cli, DoctorArgs, IndexCliArgs, ListArgs, RemoveArgs, StatusCliArgs};
use crate::config::{Config, effective_config_path, expand_tilde, home_dir, slugify};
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
            .map(slugify)
            .filter(|value| !value.is_empty())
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
    let registry = Registry::from_config(&config, cli.repo.as_deref());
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
                    "workspace": repo.workspace,
                    "pinned": repo.pinned,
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
    let cfg_path = effective_config_path(cli.config.as_deref());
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
            .and_then(Value::as_bool);
        let dirty = status
            .as_ref()
            .and_then(|value| value.get("dirty_files"))
            .and_then(Value::as_u64);
        repos.push(json!({
            "name": repo.name,
            "path": repo.path.display().to_string(),
            "workspace": repo.workspace,
            "indexed": indexed,
            "index_current": current,
            "dirty_files": dirty,
        }));
    }

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let client_wiring = inspect_client_wiring(&cwd);
    let detected: Vec<String> = client_wiring
        .iter()
        .filter(|entry| entry.detected)
        .map(|entry| entry.name.to_string())
        .collect();
    let wired: Vec<String> = client_wiring
        .iter()
        .filter(|entry| entry.wired)
        .map(|entry| format!("{} ({})", entry.name, entry.config_path.display()))
        .collect();

    let report = json!({
        "rgctl": {
            "path": runner.binary().display().to_string(),
            "version": runner.version().to_string(),
        },
        "mcp": {
            "binary": exe.display().to_string(),
            "version": env!("CARGO_PKG_VERSION"),
        },
        "config": cfg_path.display().to_string(),
        "transport": config.server.transport,
        "repos": repos,
        "clients": detected,
        "client_wiring": client_wiring.iter().map(|entry| json!({
            "client": entry.name,
            "detected": entry.detected,
            "wired": entry.wired,
            "config_path": entry.config_path.display().to_string(),
        })).collect::<Vec<_>>(),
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
    println!("config      {}", cfg_path.display());
    println!("transport   {}", config.server.transport);
    println!(
        "clients     {}",
        if detected.is_empty() {
            "none detected".to_string()
        } else {
            detected.join(", ")
        }
    );
    println!(
        "wired       {}",
        if wired.is_empty() {
            "none (run `rgctl-mcp init`)".to_string()
        } else {
            wired.join(", ")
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
    let cfg_path = effective_config_path(cli.config.as_deref());
    let config = Config::load(cli.config.as_deref())?;
    let runner = Runner::discover(&config, cli.rgctl_binary.as_deref()).await?;
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rgctl-mcp"));
    println!("rgctl-mcp  {}", exe.display());
    println!(
        "rgctl      {} (v{})",
        runner.binary().display(),
        runner.version()
    );
    println!("config     {}", cfg_path.display());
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
        None,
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
    let detached = !args.wait;
    let envelope = tools::index::run_with_detach(
        &state,
        tools::index::IndexArgs {
            repo: args.repo.clone(),
            mode,
            languages: Some(args.languages.clone()),
            exclude: Some(args.exclude.clone()),
            workspace: args.workspace.clone(),
        },
        detached,
    )
    .await
    .map_err(tool_error_to_anyhow)?;

    let job_id = envelope
        .0
        .data
        .get("job_id")
        .and_then(Value::as_str)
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
            if record.status != "succeeded" {
                bail!(
                    "index job {} ended with status '{}': {}",
                    job_id,
                    record.status,
                    record.error.as_deref().unwrap_or("see job log")
                );
            }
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
        let missing = envelope.data.get("status").and_then(Value::as_str) == Some("missing");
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
    anyhow::anyhow!("{}: {}", error.code(), error.message())
}

struct ClientWiring {
    name: &'static str,
    detected: bool,
    wired: bool,
    config_path: PathBuf,
}

fn inspect_client_wiring(cwd: &Path) -> Vec<ClientWiring> {
    let home = home_dir();
    let claude_path = cwd.join(".mcp.json");
    let vscode_path = cwd.join(".vscode").join("mcp.json");
    let cursor_path = home.join(".cursor").join("mcp.json");
    let codex_path = home.join(".codex").join("config.toml");

    vec![
        ClientWiring {
            name: "claude",
            detected: home.join(".claude").is_dir()
                || cwd.join(".claude").is_dir()
                || claude_path.is_file(),
            wired: json_has_rgctl_server(&claude_path, "mcpServers"),
            config_path: claude_path,
        },
        ClientWiring {
            name: "vscode",
            detected: cwd.join(".vscode").is_dir() || vscode_path.is_file(),
            wired: json_has_rgctl_server(&vscode_path, "servers"),
            config_path: vscode_path,
        },
        ClientWiring {
            name: "cursor",
            detected: home.join(".cursor").is_dir(),
            wired: json_has_rgctl_server(&cursor_path, "mcpServers"),
            config_path: cursor_path,
        },
        ClientWiring {
            name: "codex",
            detected: home.join(".codex").is_dir(),
            wired: toml_has_rgctl_server(&codex_path),
            config_path: codex_path,
        },
    ]
}

fn json_has_rgctl_server(path: &Path, servers_key: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    value
        .get(servers_key)
        .and_then(Value::as_object)
        .is_some_and(|servers| servers.contains_key("rgctl"))
}

fn toml_has_rgctl_server(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    doc.get("mcp_servers")
        .and_then(|item| item.as_table())
        .is_some_and(|table| table.contains_key("rgctl"))
}
