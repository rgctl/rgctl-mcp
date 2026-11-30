//! `init`: register a repo, write config, and wire detected agent clients.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::cli::{Cli, InitArgs};
use crate::config::{Config, expand_tilde};
use crate::registry::canonical_or_self;
use crate::runner::Runner;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Client {
    Claude,
    Cursor,
    Codex,
    Vscode,
}

impl Client {
    fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Codex => "codex",
            Self::Vscode => "vscode",
        }
    }
}

pub async fn run(cli: &Cli, args: InitArgs) -> Result<()> {
    let mut config = Config::load(cli.config.as_deref())?;
    let repo_path = cli
        .repo
        .as_ref()
        .cloned()
        .map(expand_tilde)
        .unwrap_or(std::env::current_dir().context("current directory")?);
    let repo_path = canonical_or_self(&repo_path);
    if !repo_path.is_dir() {
        bail!("repository path does not exist: {}", repo_path.display());
    }

    let name = repo_path
        .file_name()
        .and_then(|value| value.to_str())
        .map(slugify)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "repo".to_string());

    if let Some(existing) = config.repos.get(&name) {
        let existing_path = canonical_or_self(&expand_tilde(&existing.path));
        if existing_path != repo_path {
            bail!(
                "repo name '{name}' is already registered at {}; pass --name or remove it first",
                existing_path.display()
            );
        }
    } else {
        config.upsert_repo(&name, repo_path.clone(), Vec::new());
    }
    if config.defaults.repo.is_none() {
        config.defaults.repo = Some(name.clone());
    }

    let runner = Runner::discover(&config, cli.rgctl_binary.as_deref()).await?;
    let entry = if args.via_npx {
        npx_entry()
    } else {
        binary_entry()?
    };

    let clients = select_clients(args.client.as_deref(), &repo_path);

    println!(
        "✔ found rgctl v{} at {}",
        runner.version(),
        runner.binary().display()
    );
    println!("✔ registered {} as \"{}\"", repo_path.display(), name);

    if args.dry_run {
        println!(
            "dry run: config would be written to {}",
            config_path_display(cli)
        );
        for client in &clients {
            println!("dry run: would wire {}", client.as_str());
        }
        print_entry(&entry);
        return Ok(());
    }

    let saved = config.save(cli.config.as_deref())?;
    println!("✔ wrote {}", saved.display());

    if args.no_write {
        println!("\nClient snippets (copy into your MCP config):\n");
        print_entry(&entry);
    } else if clients.is_empty() {
        println!("\nNo agent clients detected. Add this to your MCP config:\n");
        print_entry(&entry);
    } else {
        for client in &clients {
            match write_client(*client, &repo_path, &entry, args.dry_run) {
                Ok(path) => println!("✔ wired {} → {}", client.as_str(), path.display()),
                Err(error) => println!("✖ {}: {error}", client.as_str()),
            }
        }
    }

    println!("\nNext: index with the full profile:");
    println!("  rgctl-mcp index {name} --mode full --wait");
    println!("Then restart your agent and ask \"what calls clearCart?\"");
    println!("Check wiring with: rgctl-mcp doctor");
    Ok(())
}

fn config_path_display(cli: &Cli) -> String {
    cli.config
        .clone()
        .unwrap_or_else(crate::config::config_path)
        .display()
        .to_string()
}

fn binary_entry() -> Result<Value> {
    let exe = std::env::current_exe().context("current executable")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    Ok(json!({
        "command": exe.display().to_string(),
        "args": ["serve", "--stdio"],
    }))
}

fn npx_entry() -> Value {
    json!({
        "command": "npx",
        "args": [
            "-y",
            format!("@rgctl/mcp@{}", env!("CARGO_PKG_VERSION")),
            "serve",
            "--stdio"
        ],
    })
}

fn print_entry(entry: &Value) {
    let payload = json!({ "mcpServers": { "rgctl": entry } });
    println!(
        "{}",
        serde_json::to_string_pretty(&payload).unwrap_or_default()
    );
}

fn select_clients(spec: Option<&str>, repo: &Path) -> Vec<Client> {
    if let Some(spec) = spec {
        let mut clients = Vec::new();
        for raw in spec.split(',') {
            let client = match raw.trim() {
                "claude" => Client::Claude,
                "cursor" => Client::Cursor,
                "codex" => Client::Codex,
                "vscode" => Client::Vscode,
                _ => continue,
            };
            if !clients.contains(&client) {
                clients.push(client);
            }
        }
        return clients;
    }

    // Auto-wire only project-local configs. Global Cursor/Codex configs are
    // written only when the user explicitly passes --client cursor,codex.
    let mut clients = Vec::new();
    if repo.join(".claude").is_dir() || repo.join(".mcp.json").is_file() {
        clients.push(Client::Claude);
    }
    if repo.join(".vscode").is_dir() {
        clients.push(Client::Vscode);
    }
    clients
}

fn write_client(client: Client, repo: &Path, entry: &Value, dry_run: bool) -> Result<PathBuf> {
    match client {
        Client::Claude => {
            let path = repo.join(".mcp.json");
            write_json_mcp(&path, "mcpServers", entry, dry_run)?;
            Ok(path)
        }
        Client::Cursor => {
            let path = home().join(".cursor").join("mcp.json");
            write_json_mcp(&path, "mcpServers", entry, dry_run)?;
            Ok(path)
        }
        Client::Vscode => {
            let path = repo.join(".vscode").join("mcp.json");
            write_json_mcp(&path, "servers", entry, dry_run)?;
            Ok(path)
        }
        Client::Codex => {
            let path = home().join(".codex").join("config.toml");
            write_codex(&path, entry, dry_run)?;
            Ok(path)
        }
    }
}

fn write_json_mcp(path: &Path, servers_key: &str, entry: &Value, dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut root: Value = if path.exists() {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        serde_json::from_str(&text).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };
    let object = root
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{} is not a JSON object", path.display()))?;
    let servers = object
        .entry(servers_key.to_string())
        .or_insert_with(|| json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{} must be a JSON object", servers_key))?;
    servers.insert("rgctl".to_string(), entry.clone());

    backup(path)?;
    let text = serde_json::to_string_pretty(&root)? + "\n";
    atomic_write(path, text.as_bytes())
}

fn write_codex(path: &Path, entry: &Value, dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let text = if path.exists() {
        std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?
    } else {
        String::new()
    };
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parse {}", path.display()))?;

    if !document.contains_key("mcp_servers") {
        document["mcp_servers"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let servers = document["mcp_servers"]
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("mcp_servers must be a table"))?;

    let mut table = toml_edit::Table::new();
    table["command"] = toml_edit::value(
        entry
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("rgctl-mcp"),
    );
    let mut args = toml_edit::Array::new();
    for arg in entry
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(arg) = arg.as_str() {
            args.push(arg);
        }
    }
    table["args"] = toml_edit::value(args);
    servers.insert("rgctl", toml_edit::Item::Table(table));

    backup(path)?;
    atomic_write(path, document.to_string().as_bytes())
}

fn backup(path: &Path) -> Result<()> {
    if path.exists() {
        let backup = path.with_extension(format!(
            "{}bak",
            path.extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| format!("{ext}."))
                .unwrap_or_default()
        ));
        std::fs::copy(path, &backup)
            .with_context(|| format!("backup {} to {}", path.display(), backup.display()))?;
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("rename {}", path.display()))?;
    Ok(())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn slugify(input: &str) -> String {
    let mut output = String::new();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_repo_names() {
        assert_eq!(slugify("My Repo_2"), "my-repo-2");
        assert_eq!(slugify("--"), "");
    }
}
