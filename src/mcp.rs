use crate::proxy::ProxyConfig;
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION, header::ORIGIN},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const DEFAULT_CHILD_TIMEOUT_SECS: u64 = 30;
const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;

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
    pub allow_unauthenticated: bool,
    pub allowed_hosts: Vec<String>,
    pub allowed_origins: Vec<String>,
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn parse_bool_env(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "1" | "true")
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
        let mut allow_unauthenticated =
            env_get("MCP_ALLOW_UNAUTHENTICATED").is_some_and(|v| parse_bool_env(&v));
        let mut allowed_hosts = env_get("MCP_ALLOWED_HOSTS")
            .map(|v| parse_csv_list(&v))
            .unwrap_or_default();
        let mut allowed_origins = env_get("MCP_ALLOWED_ORIGINS")
            .map(|v| parse_csv_list(&v))
            .unwrap_or_default();
        let mut cli_allowed_hosts: Option<Vec<String>> = None;
        let mut cli_allowed_origins: Option<Vec<String>> = None;
        let mut http_hint = false;

        let mut i = 0usize;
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
                http_hint = true;
            } else if let Some(v) = arg.strip_prefix("--api-key=") {
                ensure!(!v.trim().is_empty(), "Empty value for --api-key");
                api_key = Some(v.to_string());
                http_hint = true;
            } else if arg == "--allow-unauthenticated" {
                allow_unauthenticated = true;
                http_hint = true;
            } else if arg == "--allowed-hosts" {
                let v = next_val(&mut i, "--allowed-hosts")?;
                cli_allowed_hosts
                    .get_or_insert_with(Vec::new)
                    .extend(parse_csv_list(&v));
                http_hint = true;
            } else if let Some(v) = arg.strip_prefix("--allowed-hosts=") {
                cli_allowed_hosts
                    .get_or_insert_with(Vec::new)
                    .extend(parse_csv_list(v));
                http_hint = true;
            } else if arg == "--allowed-origins" {
                let v = next_val(&mut i, "--allowed-origins")?;
                cli_allowed_origins
                    .get_or_insert_with(Vec::new)
                    .extend(parse_csv_list(&v));
                http_hint = true;
            } else if let Some(v) = arg.strip_prefix("--allowed-origins=") {
                cli_allowed_origins
                    .get_or_insert_with(Vec::new)
                    .extend(parse_csv_list(v));
                http_hint = true;
            } else {
                bail!("Unknown mcp option: {arg}");
            }
            i += 1;
        }

        if let Some(hosts) = cli_allowed_hosts {
            allowed_hosts = hosts;
        }
        if let Some(origins) = cli_allowed_origins {
            allowed_origins = origins;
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
            allow_unauthenticated,
            allowed_hosts,
            allowed_origins,
        })
    }
}

fn parse_transport(raw: &str) -> Result<Transport> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stdio" => Ok(Transport::Stdio),
        "http" | "streamable-http" => Ok(Transport::Http),
        other => bail!("Invalid --transport '{other}' (expected 'stdio' or 'http')"),
    }
}

fn validate_bind_options(opts: &McpOptions) -> Result<()> {
    if opts.transport == Transport::Http
        && !is_loopback_host(&opts.host)
        && opts.api_key.is_none()
        && !opts.allow_unauthenticated
    {
        bail!(
            "Refusing to bind MCP HTTP server to non-loopback host '{}' without --api-key / MCP_API_KEY. \
             Set --api-key (or MCP_API_KEY), bind to 127.0.0.1, or pass --allow-unauthenticated / MCP_ALLOW_UNAUTHENTICATED=1 to opt in explicitly.",
            opts.host
        );
    }
    Ok(())
}

fn child_timeout() -> Duration {
    std::env::var("CRUMBS_MCP_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&secs| secs > 0)
        .map_or(
            Duration::from_secs(DEFAULT_CHILD_TIMEOUT_SECS),
            Duration::from_secs,
        )
}

fn has_flag_prefix(inputs: &[&str]) -> bool {
    inputs.iter().any(|s| s.starts_with('-'))
}

fn tool_ok(text: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text)])
}

fn tool_err(text: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

#[derive(Clone)]
struct Server {
    tool_router: ToolRouter<Self>,
    proxy: Arc<ProxyConfig>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct Find {
    query: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct Show {
    id: u64,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct Save {
    fact: String,
    files: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct Handoff {
    task: String,
    summary: String,
    next: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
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

    async fn exec_crumbs(&self, args: Vec<String>) -> CallToolResult {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => return tool_err(format!("Failed to locate crumbs executable: {e}")),
        };
        let mut cmd = tokio::process::Command::new(exe);
        cmd.kill_on_drop(true);
        self.proxy.apply_to_tokio_command(&mut cmd);
        cmd.args(&args).arg("--json");
        let timeout = child_timeout();
        match tokio::time::timeout(timeout, cmd.output()).await {
            Ok(Ok(output)) if output.status.success() => {
                tool_ok(String::from_utf8_lossy(&output.stdout).into_owned())
            }
            Ok(Ok(output)) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let msg = if stderr.is_empty() {
                    format!("crumbs exited with status {}", output.status)
                } else {
                    stderr
                };
                tool_err(msg)
            }
            Ok(Err(e)) => tool_err(format!("Failed to run crumbs: {e}")),
            Err(_) => tool_err(format!("crumbs timed out after {}s", timeout.as_secs())),
        }
    }

    async fn run(&self, args: Vec<String>) -> CallToolResult {
        if args.iter().any(|s| s.starts_with('-')) {
            return tool_err("Flag-like inputs starting with '-' are unsupported");
        }
        self.exec_crumbs(args).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {}

#[tool_router]
impl Server {
    #[tool(
        description = "Look up unexpired project hints matching a query",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn crumbs_find(&self, Parameters(x): Parameters<Find>) -> CallToolResult {
        self.run(vec!["find".into(), x.query]).await
    }

    #[tool(
        description = "Show full text and provenance of one crumb by id",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn crumbs_show(&self, Parameters(x): Parameters<Show>) -> CallToolResult {
        self.run(vec!["show".into(), x.id.to_string()]).await
    }

    #[tool(
        description = "Record a verified fact citing tracked files",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn crumbs_save(&self, Parameters(x): Parameters<Save>) -> CallToolResult {
        let mut args = vec!["save".into(), x.fact];
        args.extend(x.files);
        self.run(args).await
    }

    #[tool(
        description = "Recall recent public citations by exact query, offline",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn crumbs_web(&self, Parameters(x): Parameters<Find>) -> CallToolResult {
        self.run(vec!["web".into(), x.query]).await
    }

    #[tool(
        description = "Save a worktree handoff with the next action",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn crumbs_handoff(&self, Parameters(x): Parameters<Handoff>) -> CallToolResult {
        if has_flag_prefix(&[&x.task, &x.summary, &x.next]) {
            return tool_err("Invalid handoff: flag-like inputs starting with '-' are unsupported");
        }
        self.exec_crumbs(vec![
            "handoff".into(),
            "save".into(),
            "--task".into(),
            x.task,
            "--summary".into(),
            x.summary,
            "--next".into(),
            x.next,
        ])
        .await
    }

    #[tool(
        description = "Resume a handoff in this worktree",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn crumbs_resume(&self, Parameters(x): Parameters<Resume>) -> CallToolResult {
        self.run(vec!["resume".into(), x.task]).await
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let ha = blake3::hash(a);
    let hb = blake3::hash(b);
    let mut diff = 0u8;
    for (&x, &y) in ha.as_bytes().iter().zip(hb.as_bytes().iter()) {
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
                Json(serde_json::json!({ "error": "unauthorized" })),
            )
                .into_response();
        }
    }
    next.run(req).await
}

#[derive(Clone)]
struct OriginPolicy {
    allow_loopback_origins: bool,
    allowed_origins: Vec<String>,
    allowed_hosts: Vec<String>,
}

fn parse_origin(raw: &str) -> Option<(String, String, Option<u16>)> {
    let (scheme, rest) = raw.split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return None;
    }
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| matches!(c, '/' | '?' | '#' | '@') || c.is_whitespace())
    {
        return None;
    }
    let (host, port) = parse_host_port(rest)?;
    Some((scheme_lower, host, port))
}

fn parse_host_port(raw: &str) -> Option<(String, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_bracket) = trimmed.strip_prefix('[') {
        let end = after_bracket.find(']')?;
        let host = &after_bracket[..end];
        if host.is_empty() {
            return None;
        }
        let remainder = &after_bracket[end + 1..];
        let port = if remainder.is_empty() {
            None
        } else {
            let port_str = remainder.strip_prefix(':')?;
            Some(port_str.parse::<u16>().ok()?)
        };
        return Some((host.to_ascii_lowercase(), port));
    }
    if let Some((h, p)) = trimmed.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return None;
        }
        let port = p.parse::<u16>().ok()?;
        Some((h.to_ascii_lowercase(), Some(port)))
    } else {
        Some((trimmed.to_ascii_lowercase(), None))
    }
}

fn effective_port(scheme: &str, port: Option<u16>) -> u16 {
    port.unwrap_or(if scheme == "https" { 443 } else { 80 })
}

fn is_origin_allowed(origin_raw: &str, policy: &OriginPolicy) -> bool {
    let Some((scheme, host, port)) = parse_origin(origin_raw) else {
        return false;
    };
    if policy.allow_loopback_origins && is_loopback_host(&host) {
        return true;
    }
    for allowed in &policy.allowed_origins {
        if let Some(prefix) = allowed.strip_suffix(":*") {
            if let Some((a_scheme, a_host, None)) = parse_origin(prefix)
                && a_scheme == scheme
                && a_host == host
            {
                return true;
            }
        } else if let Some((a_scheme, a_host, a_port)) = parse_origin(allowed)
            && a_scheme == scheme
            && a_host == host
            && effective_port(&a_scheme, a_port) == effective_port(&scheme, port)
        {
            return true;
        }
    }
    for allowed_host in &policy.allowed_hosts {
        let trimmed = allowed_host.trim();
        if trimmed == "*" || trimmed.is_empty() {
            continue;
        }
        if let Some((a_host, a_port)) = parse_host_port(trimmed)
            && a_host == host
            && a_port.is_none_or(|p| p == effective_port(&scheme, port))
        {
            return true;
        }
    }
    false
}

async fn require_valid_origin(
    State(policy): State<Arc<OriginPolicy>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(origin_header) = req.headers().get(ORIGIN) {
        let allowed = origin_header
            .to_str()
            .ok()
            .is_some_and(|origin| is_origin_allowed(origin, &policy));
        if !allowed {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": "forbidden origin" })),
            )
                .into_response();
        }
    }
    next.run(req).await
}

async fn health() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "ok",
            "service": "pass-the-crumbs",
            "version": env!("CARGO_PKG_VERSION"),
        })),
    )
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn is_wildcard_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified())
}

fn build_http_router(proxy: Arc<ProxyConfig>, opts: &McpOptions, ct: CancellationToken) -> Router {
    let mut cfg = StreamableHttpServerConfig::default().with_cancellation_token(ct);
    cfg.max_request_body_bytes = MAX_HTTP_BODY_BYTES;

    let allow_wildcard_host = opts.allowed_hosts.iter().any(|h| h.trim() == "*");
    if allow_wildcard_host {
        cfg = cfg.disable_allowed_hosts();
    } else if !opts.allowed_hosts.is_empty() {
        cfg = cfg.with_allowed_hosts(opts.allowed_hosts.iter().cloned());
    } else if !is_loopback_host(&opts.host) && !is_wildcard_host(&opts.host) {
        let mut hosts = vec!["localhost".into(), "127.0.0.1".into(), "::1".into()];
        hosts.push(opts.host.clone());
        cfg = cfg.with_allowed_hosts(hosts);
    }

    let mcp_service = StreamableHttpService::new(
        move || Ok(Server::new(Arc::clone(&proxy))),
        Arc::new(LocalSessionManager::default()),
        cfg,
    );

    let api_key_state = opts.api_key.as_ref().map(|k| Arc::new(k.clone()));
    let origin_policy = Arc::new(OriginPolicy {
        allow_loopback_origins: is_loopback_host(&opts.host),
        allowed_origins: opts.allowed_origins.clone(),
        allowed_hosts: opts.allowed_hosts.clone(),
    });

    let protected_mcp = Router::new()
        .nest_service("/mcp", mcp_service)
        .layer(middleware::from_fn_with_state(
            api_key_state,
            require_api_key,
        ))
        .layer(middleware::from_fn_with_state(
            origin_policy,
            require_valid_origin,
        ));

    Router::new()
        .route("/health", get(health))
        .merge(protected_mcp)
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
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
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

pub fn serve(args: &[String], proxy: &ProxyConfig) -> Result<()> {
    let opts = McpOptions::parse(args)?;
    validate_bind_options(&opts)?;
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
            .block_on(async {
                let addr: std::net::SocketAddr = format!("{}:{}", opts.host, opts.port)
                    .parse()
                    .with_context(|| format!("Invalid listen address {}:{}", opts.host, opts.port))?;
                let ct = CancellationToken::new();
                let router = build_http_router(proxy, &opts, ct.child_token());
                let listener = tokio::net::TcpListener::bind(addr)
                    .await
                    .with_context(|| format!("Failed to bind {addr}"))?;
                eprintln!(
                    "pass-the-crumbs MCP HTTP server listening on http://{addr}/mcp (health: http://{addr}/health, auth: {})",
                    if opts.api_key.is_some() { "enabled" } else { "disabled" }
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
        assert!(!default_opts.allow_unauthenticated);
        assert!(default_opts.allowed_hosts.is_empty());
        assert!(default_opts.allowed_origins.is_empty());

        let args: Vec<String> = [
            "--transport",
            "http",
            "--host",
            "0.0.0.0",
            "--port",
            "9090",
            "--api-key",
            "secret-key",
            "--allow-unauthenticated",
            "--allowed-hosts",
            "mcp.example.com,10.0.0.5:9090",
            "--allowed-origins",
            "https://app.example.com",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let http_opts = McpOptions::parse_with_env(&args, &[]).unwrap();
        assert_eq!(http_opts.transport, Transport::Http);
        assert_eq!(http_opts.host, "0.0.0.0");
        assert_eq!(http_opts.port, 9090);
        assert_eq!(http_opts.api_key.as_deref(), Some("secret-key"));
        assert!(http_opts.allow_unauthenticated);
        assert_eq!(
            http_opts.allowed_hosts,
            vec!["mcp.example.com", "10.0.0.5:9090"]
        );
        assert_eq!(http_opts.allowed_origins, vec!["https://app.example.com"]);

        // Passing --port implies HTTP transport and picks up MCP_* from env.
        let env = vec![
            ("MCP_API_KEY".into(), "env-key".into()),
            ("MCP_ALLOW_UNAUTHENTICATED".into(), "1".into()),
            ("MCP_ALLOWED_HOSTS".into(), "a.example, b.example".into()),
            ("MCP_ALLOWED_ORIGINS".into(), "https://ui.example".into()),
        ];
        let implied = McpOptions::parse_with_env(&["--port=3001".into()], &env).unwrap();
        assert_eq!(implied.transport, Transport::Http);
        assert_eq!(implied.port, 3001);
        assert_eq!(implied.api_key.as_deref(), Some("env-key"));
        assert!(implied.allow_unauthenticated);
        assert_eq!(implied.allowed_hosts, vec!["a.example", "b.example"]);
        assert_eq!(implied.allowed_origins, vec!["https://ui.example"]);
    }

    #[test]
    fn non_loopback_bind_requires_auth_or_explicit_opt_in() {
        let mut opts = McpOptions::parse_with_env(
            &[
                "--transport".into(),
                "http".into(),
                "--host".into(),
                "0.0.0.0".into(),
            ],
            &[],
        )
        .unwrap();
        assert!(validate_bind_options(&opts).is_err());

        opts.api_key = Some("secret".into());
        assert!(validate_bind_options(&opts).is_ok());

        opts.api_key = None;
        opts.allow_unauthenticated = true;
        assert!(validate_bind_options(&opts).is_ok());

        let loopback_opts = McpOptions::parse_with_env(
            &[
                "--transport".into(),
                "http".into(),
                "--host".into(),
                "127.0.0.1".into(),
            ],
            &[],
        )
        .unwrap();
        assert!(validate_bind_options(&loopback_opts).is_ok());

        let env_opt_in = McpOptions::parse_with_env(
            &["--transport=http".into(), "--host=0.0.0.0".into()],
            &[("MCP_ALLOW_UNAUTHENTICATED".into(), "1".into())],
        )
        .unwrap();
        assert!(validate_bind_options(&env_opt_in).is_ok());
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
    fn origin_policy_validates_loopback_and_allowlists() {
        let loopback_policy = OriginPolicy {
            allow_loopback_origins: true,
            allowed_origins: vec![],
            allowed_hosts: vec![],
        };
        assert!(is_origin_allowed("http://localhost:3000", &loopback_policy));
        assert!(is_origin_allowed("http://127.0.0.1:8080", &loopback_policy));
        assert!(is_origin_allowed("http://[::1]:5173", &loopback_policy));
        assert!(!is_origin_allowed("https://evil.example", &loopback_policy));
        assert!(!is_origin_allowed("null", &loopback_policy));
        assert!(!is_origin_allowed(
            "http://localhost@evil.example",
            &loopback_policy
        ));
        assert!(!is_origin_allowed(
            "http://localhost/path",
            &loopback_policy
        ));

        let non_loopback_policy = OriginPolicy {
            allow_loopback_origins: false,
            allowed_origins: vec![
                "https://app.example.com".into(),
                "https://dev.example.com:*".into(),
            ],
            allowed_hosts: vec!["api.example.com".into()],
        };
        assert!(!is_origin_allowed(
            "http://localhost:3000",
            &non_loopback_policy
        ));
        assert!(is_origin_allowed(
            "https://app.example.com",
            &non_loopback_policy
        ));
        assert!(!is_origin_allowed(
            "https://app.example.com:8443",
            &non_loopback_policy
        ));
        assert!(is_origin_allowed(
            "https://dev.example.com:9000",
            &non_loopback_policy
        ));
        assert!(is_origin_allowed(
            "https://api.example.com",
            &non_loopback_policy
        ));
        assert!(!is_origin_allowed(
            "https://evil.example",
            &non_loopback_policy
        ));
    }

    #[test]
    fn rejects_dash_prefixed_positional_arguments() {
        assert!(has_flag_prefix(&["-h"]));
        assert!(has_flag_prefix(&["ok", "--help"]));
        assert!(has_flag_prefix(&["-"]));
        assert!(!has_flag_prefix(&["demo", "a-b", "foo--bar"]));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let server = Server::new(Arc::new(ProxyConfig::default()));
            let find_err = server
                .crumbs_find(Parameters(Find { query: "-v".into() }))
                .await;
            assert_eq!(find_err.is_error, Some(true));

            let handoff_err = server
                .crumbs_handoff(Parameters(Handoff {
                    task: "demo".into(),
                    summary: "-s".into(),
                    next: "ship".into(),
                }))
                .await;
            assert_eq!(handoff_err.is_error, Some(true));
        });
    }

    #[test]
    fn all_six_tools_declare_annotations() {
        let server = Server::new(Arc::new(ProxyConfig::default()));
        let tools = server.tool_router.list_all();
        assert_eq!(tools.len(), 6);
        for tool in &tools {
            let ann = tool
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("missing annotations for {}", tool.name));
            assert_eq!(ann.destructive_hint, Some(false), "{}", tool.name);
            assert_eq!(ann.open_world_hint, Some(false), "{}", tool.name);
            match tool.name.as_ref() {
                "crumbs_find" | "crumbs_show" | "crumbs_web" | "crumbs_resume" => {
                    assert_eq!(ann.read_only_hint, Some(true), "{}", tool.name);
                    assert_eq!(ann.idempotent_hint, Some(true), "{}", tool.name);
                }
                "crumbs_save" | "crumbs_handoff" => {
                    assert_eq!(ann.read_only_hint, Some(false), "{}", tool.name);
                    assert_eq!(ann.idempotent_hint, Some(false), "{}", tool.name);
                }
                other => panic!("unexpected tool {other}"),
            }
        }
    }

    async fn raw_http(addr: std::net::SocketAddr, req: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn http_transport_enforces_auth_origin_host_health_and_mcp_initialize() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let ct = CancellationToken::new();
            let opts = McpOptions {
                transport: Transport::Http,
                host: "127.0.0.1".into(),
                port: 0,
                api_key: Some("top-secret".into()),
                allow_unauthenticated: false,
                allowed_hosts: vec![],
                allowed_origins: vec![],
            };
            let router = build_http_router(Arc::new(ProxyConfig::default()), &opts, ct.child_token());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server_ct = ct.clone();
            let handle = tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move { server_ct.cancelled().await })
                    .await;
            });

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
            assert!(unauth_resp.starts_with("HTTP/1.1 401"), "{unauth_resp}");

            // 3. /mcp with foreign Origin returns 403.
            let bad_origin_resp = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer top-secret\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
                    init_body.len()
                ),
            )
            .await;
            assert!(
                bad_origin_resp.starts_with("HTTP/1.1 403"),
                "{bad_origin_resp}"
            );

            // 4. /mcp with disallowed Host returns 403.
            let bad_host_resp = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: evil.example\r\nAuthorization: Bearer top-secret\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
                    init_body.len()
                ),
            )
            .await;
            assert!(
                bad_host_resp.starts_with("HTTP/1.1 403"),
                "{bad_host_resp}"
            );

            // 5. /mcp with Bearer token and loopback Origin returns 200 with MCP initialize response.
            let auth_resp = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://localhost:3000\r\nAuthorization: Bearer top-secret\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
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

    #[test]
    fn non_loopback_router_enforces_explicit_allowed_hosts() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let ct = CancellationToken::new();
            let opts = McpOptions {
                transport: Transport::Http,
                host: "0.0.0.0".into(),
                port: 0,
                api_key: Some("k".into()),
                allow_unauthenticated: false,
                allowed_hosts: vec!["mcp.internal.test".into()],
                allowed_origins: vec![],
            };
            let router = build_http_router(Arc::new(ProxyConfig::default()), &opts, ct.child_token());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server_ct = ct.clone();
            let handle = tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move { server_ct.cancelled().await })
                    .await;
            });

            let init_body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
            let rejected = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: evil.example\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
                    init_body.len()
                ),
            )
            .await;
            assert!(rejected.starts_with("HTTP/1.1 403"), "{rejected}");

            let allowed = raw_http(
                addr,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: mcp.internal.test\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{init_body}",
                    init_body.len()
                ),
            )
            .await;
            assert!(allowed.starts_with("HTTP/1.1 200 OK"), "{allowed}");

            ct.cancel();
            let _ = handle.await;
        });
    }
}
