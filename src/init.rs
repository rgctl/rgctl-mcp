//! `init`: register a repo, write config, and wire detected agent clients.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::cli::{Cli, InitArgs};
use crate::config::{
    Config, effective_config_path, expand_tilde, home_dir, slugify, stable_binary_path,
};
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

    let name = match args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        None => repo_path
            .file_name()
            .and_then(|value| value.to_str())
            .map(slugify)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "repo".to_string()),
    };

    if let Some(existing) = config.repos.get(&name) {
        let existing_path = canonical_or_self(&expand_tilde(&existing.path));
        if existing_path != repo_path {
            bail!(
                "repo name '{name}' is already registered at {}; pass --name <other> or remove it first",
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

    let clients = select_clients(args.client.as_deref(), &repo_path)?;

    println!(
        "✔ found rgctl v{} at {}",
        runner.version(),
        runner.binary().display()
    );
    println!("✔ registered {} as \"{}\"", repo_path.display(), name);

    if args.dry_run {
        println!(
            "dry run: config would be written to {}",
            effective_config_path(cli.config.as_deref()).display()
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
            match write_client(*client, &repo_path, &entry) {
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

/// Resolve the launcher path to embed in client MCP configs.
///
/// Crucially, this must **not** `canonicalize()` the managed stable symlink
/// (`~/.local/share/rgctl-mcp/bin/rgctl-mcp` → `../versions/<ver>/rgctl-mcp`),
/// otherwise future `npx @rgctl/mcp@latest update` swaps are bypassed.
pub(crate) fn resolve_launcher_path(current_exe: PathBuf, stable_path: PathBuf) -> PathBuf {
    if stable_path.is_file() {
        if let (Ok(cur_real), Ok(stable_real)) =
            (current_exe.canonicalize(), stable_path.canonicalize())
        {
            if cur_real == stable_real {
                return stable_path;
            }
        }
    }
    if current_exe.is_absolute() {
        current_exe
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&current_exe))
            .unwrap_or(current_exe)
    }
}

fn binary_entry() -> Result<Value> {
    let exe = std::env::current_exe().context("current executable")?;
    let launcher = resolve_launcher_path(exe, stable_binary_path());
    Ok(json!({
        "command": launcher.display().to_string(),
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

fn select_clients(spec: Option<&str>, repo: &Path) -> Result<Vec<Client>> {
    if let Some(spec) = spec {
        let mut clients = Vec::new();
        for raw in spec.split(',') {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let client = match trimmed {
                "claude" => Client::Claude,
                "cursor" => Client::Cursor,
                "codex" => Client::Codex,
                "vscode" => Client::Vscode,
                other => {
                    bail!("unknown client '{other}' (expected: claude, cursor, codex, vscode)")
                }
            };
            if !clients.contains(&client) {
                clients.push(client);
            }
        }
        return Ok(clients);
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
    Ok(clients)
}

fn write_client(client: Client, repo: &Path, entry: &Value) -> Result<PathBuf> {
    match client {
        Client::Claude => {
            let path = repo.join(".mcp.json");
            write_json_mcp(&path, "mcpServers", entry)?;
            Ok(path)
        }
        Client::Cursor => {
            let path = home_dir().join(".cursor").join("mcp.json");
            write_json_mcp(&path, "mcpServers", entry)?;
            Ok(path)
        }
        Client::Vscode => {
            let path = repo.join(".vscode").join("mcp.json");
            let mut vscode_entry = entry.clone();
            if let Some(obj) = vscode_entry.as_object_mut() {
                obj.insert("type".to_string(), Value::String("stdio".to_string()));
            }
            write_json_mcp(&path, "servers", &vscode_entry)?;
            Ok(path)
        }
        Client::Codex => {
            let path = home_dir().join(".codex").join("config.toml");
            write_codex(&path, entry)?;
            Ok(path)
        }
    }
}

pub(crate) fn write_json_mcp(path: &Path, servers_key: &str, entry: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut root: Value = if path.exists() {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        if text.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&text).with_context(|| {
                format!(
                    "parse {} as strict JSON (refusing to overwrite existing config; remove comments/trailing commas or edit manually)",
                    path.display()
                )
            })?
        }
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

pub(crate) fn write_codex(path: &Path, entry: &Value) -> Result<()> {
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
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!("{e}.tmp.{}", std::process::id()))
        .unwrap_or_else(|| format!("tmp.{}", std::process::id()));
    let tmp = path.with_extension(ext);
    std::fs::write(&tmp, bytes).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("rename {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_json_mcp_preserves_existing_servers_and_rejects_malformed_json() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("mcp.json");
        std::fs::write(
            &cfg,
            r#"{"mcpServers":{"other":{"command":"other-mcp","args":[]}}}"#,
        )
        .unwrap();

        let entry = json!({ "command": "/bin/rgctl-mcp", "args": ["serve", "--stdio"] });
        write_json_mcp(&cfg, "mcpServers", &entry).unwrap();

        let written: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert!(written["mcpServers"]["other"].is_object());
        assert_eq!(written["mcpServers"]["rgctl"]["command"], "/bin/rgctl-mcp");

        // Malformed JSONC must fail cleanly without wiping existing contents.
        let jsonc = "// comment\n{ \"mcpServers\": { \"keep\": {} } }";
        std::fs::write(&cfg, jsonc).unwrap();
        assert!(write_json_mcp(&cfg, "mcpServers", &entry).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), jsonc);
    }

    #[test]
    fn write_codex_upserts_toml_table() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("config.toml");
        std::fs::write(&cfg, "model = \"o3\"\n").unwrap();
        let entry = json!({ "command": "/bin/rgctl-mcp", "args": ["serve", "--stdio"] });
        write_codex(&cfg, &entry).unwrap();
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("model = \"o3\""));
        assert!(text.contains("[mcp_servers.rgctl]"));
        assert!(text.contains("/bin/rgctl-mcp"));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_launcher_preserves_stable_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let versioned = tmp.path().join("versions/0.1.0/rgctl-mcp");
        let stable = tmp.path().join("bin/rgctl-mcp");
        std::fs::create_dir_all(versioned.parent().unwrap()).unwrap();
        std::fs::create_dir_all(stable.parent().unwrap()).unwrap();
        std::fs::write(&versioned, "bin").unwrap();
        std::os::unix::fs::symlink(&versioned, &stable).unwrap();

        let chosen = resolve_launcher_path(versioned.clone(), stable.clone());
        assert_eq!(chosen, stable);
    }
}
