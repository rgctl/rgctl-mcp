#![allow(clippy::result_large_err)]

mod admin;
mod cli;
mod config;
mod envelope;
mod error;
mod http;
mod init;
mod jobs;
mod registry;
mod runner;
mod server;
mod state;
mod tools;

use std::sync::Arc;

use clap::Parser;
use rmcp::ServiceExt;
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command};
use crate::server::RgctlServer;
use crate::state::AppState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_ansi(false)
        .init();

    let cli = Cli::parse();
    if let Err(error) = run(cli).await {
        eprintln!("rgctl-mcp: {error:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command.clone() {
        Command::Serve(args) => {
            let state = AppState::load(
                cli.config.clone(),
                cli.repo.clone(),
                cli.rgctl_binary.clone(),
            )
            .await?;
            let use_http = args.http || (state.config.server.transport == "http" && !args.stdio);
            let state = Arc::new(state);
            if use_http {
                http::serve(state, args.port).await
            } else {
                let server = RgctlServer::new(state);
                let service = server.serve(rmcp::transport::stdio()).await?;
                service.waiting().await?;
                Ok(())
            }
        }
        Command::Init(args) => init::run(&cli, args).await,
        Command::Add(args) => admin::add(&cli, args),
        Command::List(args) => admin::list(&cli, args),
        Command::Remove(args) => admin::remove(&cli, args),
        Command::Doctor(args) => admin::doctor(&cli, args).await,
        Command::Index(args) => admin::index(&cli, args).await,
        Command::Status(args) => admin::status(&cli, args).await,
        Command::Where => admin::where_is(&cli).await,
    }
}
