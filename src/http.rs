//! Optional Streamable HTTP transport.
//!
//! Loopback only, bearer token required, Origin checked. The default transport
//! remains stdio.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use subtle::ConstantTimeEq;

use crate::config::Config;
use crate::server::RgctlServer;
use crate::state::AppState;

#[derive(Clone)]
struct AuthState {
    token: Arc<String>,
    allowed_origins: Arc<Vec<String>>,
}

pub async fn serve(state: Arc<AppState>, port_override: Option<u16>) -> Result<()> {
    let mut bind: SocketAddr = state
        .config
        .server
        .bind
        .parse()
        .with_context(|| format!("invalid bind address '{}'", state.config.server.bind))?;
    if let Some(port) = port_override {
        bind.set_port(port);
    }
    if !bind.ip().is_loopback() {
        bail!("refusing to bind {bind}: HTTP mode must listen on loopback (127.0.0.1 / ::1)");
    }

    let token_path = token_path(&state.config);
    let token = load_or_create_token(&token_path)?;
    let allowed_origins = vec![
        format!("http://127.0.0.1:{}", bind.port()),
        format!("http://localhost:{}", bind.port()),
    ];

    let auth = AuthState {
        token: Arc::new(token),
        allowed_origins: Arc::new(allowed_origins),
    };

    let cancellation = tokio_util::sync::CancellationToken::new();
    let service_state = Arc::clone(&state);
    let service = StreamableHttpService::new(
        move || Ok(RgctlServer::new(Arc::clone(&service_state))),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default().with_cancellation_token(cancellation.child_token()),
    );

    let protected = Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(auth, require_bearer));
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(protected);

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind {bind}"))?;
    eprintln!(
        "rgctl-mcp HTTP listening on http://{bind}/mcp (token: {})",
        token_path.display()
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancellation.cancel();
        })
        .await
        .context("HTTP server")?;
    Ok(())
}

async fn require_bearer(State(state): State<AuthState>, request: Request, next: Next) -> Response {
    if let Some(origin) = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    {
        if !state
            .allowed_origins
            .iter()
            .any(|allowed| allowed == origin)
        {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }

    let supplied = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let expected = state.token.as_bytes();
    let supplied = supplied.as_bytes();
    let matches = supplied.len() == expected.len() && bool::from(supplied.ct_eq(expected));
    if !matches {
        return (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response();
    }

    next.run(request).await
}

fn token_path(config: &Config) -> PathBuf {
    config
        .server
        .token_file
        .clone()
        .unwrap_or_else(|| crate::config::state_dir().join("http-token"))
}

fn load_or_create_token(path: &Path) -> Result<String> {
    if path.exists() {
        let token = std::fs::read_to_string(path)
            .with_context(|| format!("read token {}", path.display()))?;
        let token = token.trim();
        if !token.is_empty() {
            return Ok(token.to_string());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("create token {}", path.display()))?;
        file.write_all(token.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, token.as_bytes())
            .with_context(|| format!("create token {}", path.display()))?;
    }

    Ok(token)
}
