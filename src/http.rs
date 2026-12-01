//! Optional Streamable HTTP transport.
//!
//! Loopback only, bearer token required, `Origin` and `Host` validated against
//! DNS rebinding, CORS preflight supported for allowed local origins, and
//! graceful shutdown on SIGINT / SIGTERM. The default transport remains stdio.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::server::RgctlServer;
use crate::state::AppState;

#[derive(Clone)]
pub(crate) struct AuthState {
    pub(crate) token: Arc<String>,
    pub(crate) allowed_origins: Arc<Vec<String>>,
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
    let auth = AuthState {
        token: Arc::new(token),
        allowed_origins: Arc::new(allowed_origins_for_port(bind.port())),
    };

    let cancellation = CancellationToken::new();
    let app = build_router(state, auth, cancellation.clone());

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind {bind}"))?;
    eprintln!(
        "rgctl-mcp HTTP listening on http://{bind}/mcp (token: {})",
        token_path.display()
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            cancellation.cancel();
        })
        .await
        .context("HTTP server")?;
    Ok(())
}

pub(crate) fn allowed_origins_for_port(port: u16) -> Vec<String> {
    vec![
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        format!("http://[::1]:{port}"),
    ]
}

pub(crate) fn build_router(
    state: Arc<AppState>,
    auth: AuthState,
    cancellation: CancellationToken,
) -> Router {
    let service_state = Arc::clone(&state);
    let service = StreamableHttpService::new(
        move || Ok(RgctlServer::new(Arc::clone(&service_state))),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default().with_cancellation_token(cancellation.child_token()),
    );

    let protected = Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(auth, require_bearer));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(protected)
}

async fn require_bearer(State(state): State<AuthState>, request: Request, next: Next) -> Response {
    if let Some(host) = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    {
        if !is_loopback_host(host) {
            return (StatusCode::FORBIDDEN, "host header not allowed").into_response();
        }
    }

    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);

    if let Some(ref origin) = origin {
        if !state
            .allowed_origins
            .iter()
            .any(|allowed| allowed == origin)
        {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }

    if request.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        if let Some(ref origin) = origin {
            attach_cors_headers(response.headers_mut(), origin);
        }
        return response;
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
        let mut response =
            (StatusCode::UNAUTHORIZED, "missing or invalid bearer token").into_response();
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return response;
    }

    let mut response = next.run(request).await;
    if let Some(ref origin) = origin {
        attach_cors_headers(response.headers_mut(), origin);
    }
    response
}

fn attach_cors_headers(headers: &mut axum::http::HeaderMap, origin: &str) {
    if let Ok(value) = HeaderValue::from_str(origin) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
    }
    headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "Authorization, Content-Type, Accept, Mcp-Session-Id, MCP-Protocol-Version",
        ),
    );
}

/// Accept only loopback `Host` header values (DNS rebinding protection).
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|p| p.parse::<u16>().is_ok());
    }
    let name = match host.rsplit_once(':') {
        Some((h, port)) if port.parse::<u16>().is_ok() => h,
        _ => host,
    };
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1"
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn token_path(config: &Config) -> PathBuf {
    config
        .server
        .token_file
        .clone()
        .unwrap_or_else(|| crate::config::state_dir().join("http-token"))
}

pub(crate) fn load_or_create_token(path: &Path) -> Result<String> {
    if let Some(existing) = try_read_existing_token(path)? {
        return Ok(existing);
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
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
        {
            Ok(mut file) => {
                file.write_all(token.as_bytes())?;
                Ok(token)
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Some(existing) = try_read_existing_token(path)? {
                    return Ok(existing);
                }
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(path)
                    .with_context(|| format!("write token {}", path.display()))?;
                file.write_all(token.as_bytes())?;
                Ok(token)
            }
            Err(err) => Err(err).with_context(|| format!("create token {}", path.display())),
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, token.as_bytes())
            .with_context(|| format!("create token {}", path.display()))?;
        Ok(token)
    }
}

fn try_read_existing_token(path: &Path) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                tracing::warn!(
                    "HTTP token file {} has overly permissive mode {:o} (expected 600)",
                    path.display(),
                    mode
                );
            }
        }
    }
    let token =
        std::fs::read_to_string(path).with_context(|| format!("read token {}", path.display()))?;
    let token = token.trim();
    if token.is_empty() {
        Ok(None)
    } else {
        Ok(Some(token.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    #[test]
    fn validates_loopback_hosts_and_origins() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("localhost:7331"));
        assert!(is_loopback_host("127.0.0.1:7331"));
        assert!(is_loopback_host("[::1]:7331"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("evil.com"));
        assert!(!is_loopback_host("127.0.0.1.evil.com:7331"));
        assert!(!is_loopback_host("localhost.evil.com"));

        let origins = allowed_origins_for_port(7331);
        assert!(origins.contains(&"http://127.0.0.1:7331".to_string()));
        assert!(origins.contains(&"http://localhost:7331".to_string()));
        assert!(origins.contains(&"http://[::1]:7331".to_string()));
    }

    #[test]
    fn token_creation_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("http-token");
        let first = load_or_create_token(&path).unwrap();
        let second = load_or_create_token(&path).unwrap();
        assert_eq!(first, second);
        assert!(first.len() >= 32);
    }

    #[tokio::test]
    async fn http_middleware_enforces_host_origin_cors_and_bearer() {
        let auth = AuthState {
            token: Arc::new("secret-token".to_string()),
            allowed_origins: Arc::new(allowed_origins_for_port(7331)),
        };
        let app = Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .merge(
                Router::new()
                    .route("/mcp", get(|| async { "mcp-ok" }))
                    .layer(middleware::from_fn_with_state(auth, require_bearer)),
            );

        // /healthz does not require auth.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Missing bearer returns 401 + WWW-Authenticate: Bearer.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/mcp")
                    .header(header::HOST, "127.0.0.1:7331")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            res.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );

        // Non-loopback Host is rejected (DNS rebinding protection).
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/mcp")
                    .header(header::HOST, "attacker.example:7331")
                    .header(header::AUTHORIZATION, "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        // Bad Origin is rejected.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/mcp")
                    .header(header::HOST, "localhost:7331")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::AUTHORIZATION, "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        // OPTIONS preflight from allowed IPv6 origin succeeds with CORS headers.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/mcp")
                    .header(header::HOST, "[::1]:7331")
                    .header(header::ORIGIN, "http://[::1]:7331")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            res.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "http://[::1]:7331"
        );

        // Valid bearer token succeeds.
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/mcp")
                    .header(header::HOST, "127.0.0.1:7331")
                    .header(header::ORIGIN, "http://127.0.0.1:7331")
                    .header(header::AUTHORIZATION, "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
}
