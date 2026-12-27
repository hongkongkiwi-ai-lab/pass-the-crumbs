use crate::proxy::ProxyConfig;
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Stdio,
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOptions {
    pub transport: Transport,
    pub host: String,
    pub port: u16,
    pub api_key: Option<String>,
}

impl McpOptions {
    pub fn parse(args: &[String]) -> Result<Self> {
        let env: Vec<(String, String)> = std::env::vars().collect();
        Self::parse_with_env(args, &env)
    }

    fn parse_with_env(args: &[String], env: &[(String, String)]) -> Result<Self> {
        let env_get = |name: &str| {
            env.iter()
                .find(|(k, v)| k == name && !v.trim().is_empty())
                .map(|(_, v)| v.trim().to_string())
        };

        let mut transport: Option<Transport> = None;
        let mut host = env_get("MCP_HOST").unwrap_or_else(|| "127.0.0.1".into());
        let mut port: u16 = match env_get("MCP_PORT") {
            Some(v) => v.parse().context("Invalid MCP_PORT")?,
            None => 8080,
        };
        let mut api_key = env_get("MCP_API_KEY");
        let mut http_hint = false;

        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            let next_val = |idx: &mut usize, flag: &str| -> Result<String> {
                *idx += 1;
                args.get(*idx)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("Missing value for {flag}"))
            };

            if arg == "--http" {
                transport = Some(Transport::Http);
            } else if arg == "--stdio" {
                transport = Some(Transport::Stdio);
            } else if arg == "--transport" {
                let v = next_val(&mut i, "--transport")?;
                transport = Some(parse_transport(&v)?);
            } else if let Some(v) = arg.strip_prefix("--transport=") {
                transport = Some(parse_transport(v)?);
            } else if arg == "--host" {
                host = next_val(&mut i, "--host")?;
                http_hint = true;
            } else if let Some(v) = arg.strip_prefix("--host=") {
                host = v.to_string();
                http_hint = true;
            } else if arg == "--port" {
                let v = next_val(&mut i, "--port")?;
                port = v.parse().context("Invalid --port")?;
                http_hint = true;
            } else if let Some(v) = arg.strip_prefix("--port=") {
                port = v.parse().context("Invalid --port")?;
                http_hint = true;
            } else if arg == "--api-key" {
                let v = next_val(&mut i, "--api-key")?;
                ensure!(!v.trim().is_empty(), "Empty value for --api-key");
                api_key = Some(v);
            } else if let Some(v) = arg.strip_prefix("--api-key=") {
                ensure!(!v.trim().is_empty(), "Empty value for --api-key");
                api_key = Some(v.to_string());
            } else {
                bail!("Unknown mcp option: {arg}");
            }
            i += 1;
        }

        let resolved_transport = match transport {
            Some(t) => t,
            None if http_hint => Transport::Http,
            None => Transport::Stdio,
        };

        Ok(Self {
            transport: resolved_transport,
            host,
            port,
            api_key,
        })
    }
}

fn parse_transport(raw: &str) -> Result<Transport> {
    match raw.to_ascii_lowercase().as_str() {
        "stdio" => Ok(Transport::Stdio),
        "http" | "streamable-http" => Ok(Transport::Http),
        other => bail!("Invalid --transport '{other}' (expected 'stdio' or 'http')"),
    }
}

#[derive(Clone)]
struct Server {
    tool_router: ToolRouter<Self>,
    proxy: Arc<ProxyConfig>,
}

#[derive(Deserialize, JsonSchema)]
struct Find {
    query: String,
}
#[derive(Deserialize, JsonSchema)]
struct Show {
    id: u64,
}
#[derive(Deserialize, JsonSchema)]
struct Save {
    fact: String,
    files: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
struct Handoff {
    task: String,
    summary: String,
    next: String,
}
#[derive(Deserialize, JsonSchema)]
struct Resume {
    task: String,
}

impl Server {
    fn new(proxy: Arc<ProxyConfig>) -> Self {
        Self {
            tool_router: Self::tool_router(),
            proxy,
        }
    }

    async fn run(&self, args: Vec<String>) -> Result<String, String> {
        if args.iter().any(|s| s.starts_with("--")) {
            return Err("Flag-like inputs are unsupported".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = tokio::process::Command::new(exe);
        self.proxy.apply_to_tokio_command(&mut cmd);
        let output = cmd
            .args(args)
            .arg("--json")
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {}

#[tool_router(router = tool_router)]
impl Server {
    #[tool(description = "Look up untrusted source-backed project hints")]
    async fn crumbs_find(&self, Parameters(x): Parameters<Find>) -> Result<String, String> {
        self.run(vec!["find".into(), x.query]).await
    }
    #[tool(description = "Inspect one memory by ID")]
    async fn crumbs_show(&self, Parameters(x): Parameters<Show>) -> Result<String, String> {
        self.run(vec!["show".into(), x.id.to_string()]).await
    }
    #[tool(description = "Record a verified fact citing tracked files")]
    async fn crumbs_save(&self, Parameters(x): Parameters<Save>) -> Result<String, String> {
        let mut args = vec!["save".into(), x.fact];
        args.extend(x.files);
        self.run(args).await
    }
    #[tool(description = "Recall recent public citations by exact query, offline")]
    async fn crumbs_web(&self, Parameters(x): Parameters<Find>) -> Result<String, String> {
        self.run(vec!["web".into(), x.query]).await
    }
    #[tool(description = "Save a worktree handoff with the next action")]
    async fn crumbs_handoff(&self, Parameters(x): Parameters<Handoff>) -> Result<String, String> {
        if [&x.task, &x.summary, &x.next]
            .iter()
            .any(|s| s.starts_with("--"))
        {
            return Err("Invalid handoff".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = tokio::process::Command::new(exe);
        self.proxy.apply_to_tokio_command(&mut cmd);
        let out = cmd
            .args([
                "handoff",
                "save",
                "--task",
                &x.task,
                "--summary",
                &x.summary,
                "--next",
                &x.next,
                "--json",
            ])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }
    #[tool(description = "Resume a handoff in this worktree")]
    async fn crumbs_resume(&self, Parameters(x): Parameters<Resume>) -> Result<String, String> {
        self.run(vec!["resume".into(), x.task]).await
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_api_key(headers: &HeaderMap) -> Option<&str> {
    if let Some(auth) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
    {
        return Some(token.trim());
    }
    headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
}

async fn require_api_key(
    State(expected): State<Option<Arc<String>>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(expected_key) = expected {
        let provided = extract_api_key(req.headers());
        let authorized =
            provided.is_some_and(|k| constant_time_eq(k.as_bytes(), expected_key.as_bytes()));
        if !authorized {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    }
    next.run(req).await
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "service": "pass-the-crumbs",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn build_http_router(
    proxy: Arc<ProxyConfig>,
    api_key: Option<String>,
    allow_any_host: bool,
    ct: CancellationToken,
) -> Router {
    let mut cfg = StreamableHttpServerConfig::default().with_cancellation_token(ct);
    if allow_any_host {
        cfg = cfg.disable_allowed_hosts();
    }
    let mcp_service = StreamableHttpService::new(
        move || Ok(Server::new(Arc::clone(&proxy))),
        Arc::new(LocalSessionManager::default()),
        cfg,
    );

    let protected_mcp =
        Router::new()
            .nest_service("/mcp", mcp_service)
            .layer(middleware::from_fn_with_state(
                api_key.map(Arc::new),
                require_api_key,
            ));

    Router::new()
        .route("/health", get(health))
        .merge(protected_mcp)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

pub fn serve(args: &[String], proxy: &ProxyConfig) -> Result<()> {
    let opts = McpOptions::parse(args)?;
    let proxy = Arc::new(proxy.clone());

    match opts.transport {
        Transport::Stdio => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let service = Server::new(proxy).serve(rmcp::transport::stdio()).await?;
                service.waiting().await?;
                Ok(())
            }),
        Transport::Http => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
            .block_on(async move {
                let addr: SocketAddr = format!("{}:{}", opts.host, opts.port)
                    .parse()
                    .with_context(|| format!("Invalid bind address {}:{}", opts.host, opts.port))?;
                let ct = CancellationToken::new();
                let router = build_http_router(
                    proxy,
                    opts.api_key.clone(),
                    !is_loopback_host(&opts.host),
                    ct.child_token(),
                );
                let listener = tokio::net::TcpListener::bind(addr)
                    .await
                    .with_context(|| format!("Failed to bind {addr}"))?;
                eprintln!(
                    "pass-the-crumbs MCP HTTP server listening on http://{addr}/mcp (health: http://{addr}/health, auth: {})",
                    if opts.api_key.is_some() {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        shutdown_signal().await;
                        ct.cancel();
                    })
                    .await?;
                Ok(())
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn parses_mcp_options_for_stdio_and_http() {
        let default_opts = McpOptions::parse_with_env(&[], &[]).unwrap();
        assert_eq!(default_opts.transport, Transport::Stdio);
        assert_eq!(default_opts.host, "127.0.0.1");
        assert_eq!(default_opts.port, 8080);
        assert_eq!(default_opts.api_key, None);

        let args: Vec<String> = [
            "--transport",
            "http",
            "--host",
            "0.0.0.0",
            "--port",
            "9090",
            "--api-key",
            "secret-key",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let http_opts = McpOptions::parse_with_env(&args, &[]).unwrap();
        assert_eq!(http_opts.transport, Transport::Http);
        assert_eq!(http_opts.host, "0.0.0.0");
        assert_eq!(http_opts.port, 9090);
        assert_eq!(http_opts.api_key.as_deref(), Some("secret-key"));

        // Passing --port implies HTTP transport and picks up MCP_API_KEY from env.
        let env = vec![("MCP_API_KEY".into(), "env-key".into())];
        let implied = McpOptions::parse_with_env(&["--port=3001".into()], &env).unwrap();
        assert_eq!(implied.transport, Transport::Http);
        assert_eq!(implied.port, 3001);
        assert_eq!(implied.api_key.as_deref(), Some("env-key"));
    }

    #[test]
    fn extracts_bearer_and_x_api_key_headers() {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer tok123"));
        assert_eq!(extract_api_key(&h), Some("tok123"));

        let mut h2 = HeaderMap::new();
        h2.insert("x-api-key", HeaderValue::from_static("key456"));
        assert_eq!(extract_api_key(&h2), Some("key456"));
    }

    #[test]
    fn http_health_and_mcp_auth_and_initialize_work() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let ct = CancellationToken::new();
            let router = build_http_router(
                Arc::new(ProxyConfig::default()),
                Some("top-secret".into()),
                true,
                ct.child_token(),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server_ct = ct.clone();
            let handle = tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move { server_ct.cancelled().await })
                    .await;
            });

            async fn raw_http(addr: SocketAddr, req: &str) -> String {
                let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
                stream.write_all(req.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
                let mut buf = Vec::new();
                stream.read_to_end(&mut buf).await.unwrap();
                String::from_utf8_lossy(&buf).into_owned()
            }

            // 1. /health succeeds without auth.
            let health_resp = raw_http(
                addr,
                &format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
            )
            .await;
            assert!(health_resp.starts_with("HTTP/1.1 200 OK"), "{health_resp}");
            assert!(health_resp.contains("\"status\":\"ok\""), "{health_resp}");

            // 2. /mcp without API key returns 401.
            let init_body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
            let unauth_resp = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
                    init_body.len()
                ),
            )
            .await;
            assert!(
                unauth_resp.starts_with("HTTP/1.1 401 Unauthorized"),
                "{unauth_resp}"
            );

            // 3. /mcp with valid Bearer API key succeeds with MCP initialize response.
            let auth_resp = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer top-secret\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
                    init_body.len()
                ),
            )
            .await;
            assert!(auth_resp.starts_with("HTTP/1.1 200 OK"), "{auth_resp}");
            assert!(auth_resp.contains("\"protocolVersion\""), "{auth_resp}");

            ct.cancel();
            let _ = handle.await;
        });
    }
}
