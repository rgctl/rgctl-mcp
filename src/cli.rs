//! Command-line surface for the MCP server and onboarding.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Clone, Parser)]
#[command(
    name = "rgctl-mcp",
    version,
    about = "MCP server for rgctl — multi-repo code graph tools for AI agents",
    long_about = None
)]
pub struct Cli {
    /// Config file (default: $XDG_CONFIG_HOME/rgctl-mcp/config.toml).
    #[arg(long, global = true, env = "RGCTL_MCP_CONFIG")]
    pub config: Option<PathBuf>,

    /// Pin this session to one repository (also enables project-local mode).
    #[arg(long, global = true)]
    pub repo: Option<PathBuf>,

    /// rgctl binary to use (default: `rgctl` on PATH).
    #[arg(long, global = true)]
    pub rgctl_binary: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Run the MCP server (stdio by default).
    Serve(ServeArgs),
    /// Register the current repo, write config, and wire detected agent clients.
    Init(InitArgs),
    /// Register a repository.
    Add(AddArgs),
    /// List registered repositories.
    List(ListArgs),
    /// Remove a repository from the registry.
    Remove(RemoveArgs),
    /// Diagnose rgctl, config, repos, and client wiring.
    Doctor(DoctorArgs),
    /// Start an index job (discover/update/semantic-index/merge).
    Index(IndexCliArgs),
    /// Print rgctl index status for one repo.
    Status(StatusCliArgs),
    /// Print the resolved binaries and versions.
    Where,
}

#[derive(Debug, Clone, clap::Args)]
pub struct ServeArgs {
    /// Use stdio (default).
    #[arg(long, conflicts_with = "http")]
    pub stdio: bool,
    /// Use Streamable HTTP on loopback.
    #[arg(long)]
    pub http: bool,
    /// HTTP port (default from config, 7331).
    #[arg(long)]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, clap::Args)]
pub struct InitArgs {
    /// Stable registry name for the repository (default: slugified directory basename).
    #[arg(long)]
    pub name: Option<String>,
    /// Comma-separated clients: claude,cursor,codex,vscode.
    #[arg(long)]
    pub client: Option<String>,
    /// Print snippets instead of writing client configs.
    #[arg(long)]
    pub no_write: bool,
    /// Write `npx` invocations instead of an absolute binary path.
    #[arg(long)]
    pub via_npx: bool,
    /// Show what would change without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Non-interactive mode (default; accepted for script compatibility).
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, clap::Args)]
pub struct AddArgs {
    /// Repository root (default: current directory).
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Stable registry name (default: directory basename).
    #[arg(long)]
    pub name: Option<String>,
    /// Additional alias; repeatable.
    #[arg(long = "alias")]
    pub aliases: Vec<String>,
    /// Make this the default repo.
    #[arg(long)]
    pub default: bool,
}

#[derive(Debug, Clone, clap::Args)]
pub struct ListArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, clap::Args)]
pub struct RemoveArgs {
    pub name: String,
}

#[derive(Debug, Clone, clap::Args)]
pub struct DoctorArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, clap::Args)]
pub struct IndexCliArgs {
    #[arg(id = "index_repo", value_name = "REPO")]
    pub repo: Option<String>,
    /// discover | full | update | semantic_index | merge (discover and full always use --full)
    #[arg(long, default_value = "discover")]
    pub mode: String,
    /// Wait for the job to finish.
    #[arg(long)]
    pub wait: bool,
    #[arg(long = "language")]
    pub languages: Vec<String>,
    #[arg(long = "exclude")]
    pub exclude: Vec<String>,
    /// Workspace name for --mode merge.
    #[arg(long)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, clap::Args)]
pub struct StatusCliArgs {
    #[arg(id = "status_repo", value_name = "REPO")]
    pub repo: Option<String>,
    #[arg(long)]
    pub json: bool,
}
