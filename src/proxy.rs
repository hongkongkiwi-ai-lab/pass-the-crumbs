use anyhow::{Result, bail, ensure};
use std::collections::BTreeMap;
use std::process::Command;
use url::Url;

const PROXY_ENV_KEYS: [&str; 5] = [
    "MCP_PROXY",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "SOCKS_PROXY",
];

const ALLOWED_PROXY_SCHEMES: [&str; 7] = [
    "http", "https", "socks", "socks4", "socks4a", "socks5", "socks5h",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub cli_proxy: Option<String>,
    pub cli_no_proxy: Option<String>,
    pub mcp_proxy: Option<String>,
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub socks_proxy: Option<String>,
    pub env_no_proxy: Option<String>,
    pub warnings: Vec<String>,
}

/// Extract global `--proxy` and `--no-proxy` flags from CLI arguments,
/// returning `(cli_proxy, cli_no_proxy, remaining_args)`.
/// Stops scanning flags after `--`.
pub fn extract_global_flags(
    args: Vec<String>,
) -> Result<(Option<String>, Option<String>, Vec<String>)> {
    let mut cli_proxy: Option<String> = None;
    let mut cli_no_proxy: Option<String> = None;
    let mut remaining = Vec::with_capacity(args.len());
    let mut iter = args.into_iter();
    let mut passthrough = false;

    while let Some(arg) = iter.next() {
        if passthrough {
            remaining.push(arg);
            continue;
        }
        if arg == "--" {
            passthrough = true;
            remaining.push(arg);
            continue;
        }
        if arg == "--proxy" {
            let val = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing value for --proxy"))?;
            ensure!(!val.trim().is_empty(), "Empty value for --proxy");
            cli_proxy = Some(val);
            continue;
        }
        if let Some(val) = arg.strip_prefix("--proxy=") {
            ensure!(!val.trim().is_empty(), "Empty value for --proxy");
            cli_proxy = Some(val.to_string());
            continue;
        }
        if arg == "--no-proxy" {
            let val = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing value for --no-proxy"))?;
            cli_no_proxy = Some(val);
            continue;
        }
        if let Some(val) = arg.strip_prefix("--no-proxy=") {
            cli_no_proxy = Some(val.to_string());
            continue;
        }
        remaining.push(arg);
    }

    Ok((cli_proxy, cli_no_proxy, remaining))
}

/// Redact any credentials (`user:pass@` or `user@`) from a proxy URL for safe logging.
pub fn redact_proxy_url(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw) {
        let has_user = !parsed.username().is_empty();
        let has_pass = parsed.password().is_some();
        if has_user || has_pass {
            let _ = parsed.set_username("***");
            if has_pass {
                let _ = parsed.set_password(Some("***"));
            }
            return parsed.to_string();
        }
        return raw.to_string();
    }

    if let Some(scheme_end) = raw.find("://") {
        let after_scheme = &raw[scheme_end + 3..];
        let authority_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            let prefix = &raw[..scheme_end + 3];
            let host_and_rest = &after_scheme[at_pos + 1..];
            return format!("{prefix}***:***@{host_and_rest}");
        }
    }

    raw.to_string()
}

fn validate_proxy_url(raw: &str, source: &str) -> Result<()> {
    let parsed = Url::parse(raw).map_err(|e| {
        anyhow::anyhow!(
            "Invalid proxy URL from {source} ({}): {e}",
            redact_proxy_url(raw)
        )
    })?;
    if !ALLOWED_PROXY_SCHEMES.contains(&parsed.scheme()) {
        bail!(
            "Unsupported proxy scheme '{}' from {source} (expected http, https, or socks*)",
            parsed.scheme()
        );
    }
    ensure!(
        parsed.host_str().is_some(),
        "Proxy URL from {source} is missing a host"
    );
    Ok(())
}

fn lookup_ci(env: &[(String, String)], canonical_upper: &str) -> Option<(String, String)> {
    // Prefer exact uppercase match, then exact lowercase, then any case-insensitive match.
    let lower = canonical_upper.to_ascii_lowercase();
    for target in [canonical_upper, lower.as_str()] {
        if let Some((k, v)) = env
            .iter()
            .find(|(k, v)| k == target && !v.trim().is_empty())
        {
            return Some((k.clone(), v.trim().to_string()));
        }
    }
    env.iter()
        .find(|(k, v)| k.eq_ignore_ascii_case(canonical_upper) && !v.trim().is_empty())
        .map(|(k, v)| (k.clone(), v.trim().to_string()))
}

impl ProxyConfig {
    /// Resolve proxy configuration from CLI flags and the current process environment.
    pub fn from_env(cli_proxy: Option<String>, cli_no_proxy: Option<String>) -> Result<Self> {
        let env: Vec<(String, String)> = std::env::vars().collect();
        Self::resolve(cli_proxy, cli_no_proxy, &env)
    }

    /// Resolve proxy configuration from CLI flags and an explicit environment list.
    pub fn resolve(
        cli_proxy: Option<String>,
        cli_no_proxy: Option<String>,
        env: &[(String, String)],
    ) -> Result<Self> {
        let cli_proxy = cli_proxy
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let cli_no_proxy = cli_no_proxy.map(|s| s.trim().to_string());

        if let Some(ref p) = cli_proxy {
            validate_proxy_url(p, "--proxy")?;
        }

        let mcp_entry = lookup_ci(env, "MCP_PROXY");
        let https_entry = lookup_ci(env, "HTTPS_PROXY");
        let http_entry = lookup_ci(env, "HTTP_PROXY");
        let all_entry = lookup_ci(env, "ALL_PROXY");
        let socks_entry = lookup_ci(env, "SOCKS_PROXY");
        let no_proxy_entry = lookup_ci(env, "NO_PROXY");

        let mut warnings = Vec::new();

        if let Some(ref cli_url) = cli_proxy {
            let mut overridden = Vec::new();
            for key in PROXY_ENV_KEYS {
                if let Some((actual_key, val)) = lookup_ci(env, key) {
                    overridden.push(format!("{actual_key}={}", redact_proxy_url(&val)));
                }
            }
            if !overridden.is_empty() {
                warnings.push(format!(
                    "warning: --proxy ({}) overrides proxy environment variable(s): {}",
                    redact_proxy_url(cli_url),
                    overridden.join(", ")
                ));
            }
        }

        if let (Some(cli_np), Some((actual_key, env_np))) = (&cli_no_proxy, &no_proxy_entry) {
            warnings.push(format!(
                "warning: --no-proxy ({cli_np}) overrides {actual_key} ({env_np})"
            ));
        }

        Ok(Self {
            cli_proxy,
            cli_no_proxy,
            mcp_proxy: mcp_entry.map(|(_, v)| v),
            http_proxy: http_entry.map(|(_, v)| v),
            https_proxy: https_entry.map(|(_, v)| v),
            all_proxy: all_entry.map(|(_, v)| v),
            socks_proxy: socks_entry.map(|(_, v)| v),
            env_no_proxy: no_proxy_entry.map(|(_, v)| v),
            warnings,
        })
    }

    /// Print any override warnings to `stderr` (never `stdout`).
    pub fn emit_warnings(&self) {
        for warning in &self.warnings {
            eprintln!("{warning}");
        }
    }

    /// Return the effective `NO_PROXY` list, preferring CLI `--no-proxy` over environment.
    pub fn effective_no_proxy(&self) -> Option<&str> {
        self.cli_no_proxy
            .as_deref()
            .or(self.env_no_proxy.as_deref())
    }

    /// Return true if `host` matches the effective `NO_PROXY` list.
    pub fn should_bypass(&self, host: &str) -> bool {
        let Some(list) = self.effective_no_proxy() else {
            return false;
        };
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() {
            return false;
        }
        for raw_entry in list.split(',') {
            let entry = raw_entry.trim();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                return true;
            }
            // Strip optional :port suffix (ignoring bracketed IPv6).
            let pattern = if let Some(rest) = entry.strip_prefix('[') {
                rest.split(']').next().unwrap_or(entry)
            } else {
                entry.split(':').next().unwrap_or(entry)
            };
            let pattern = pattern.trim_end_matches('.').to_ascii_lowercase();
            let bare = pattern.trim_start_matches('.');
            if bare.is_empty() {
                continue;
            }
            if host == bare || host.ends_with(&format!(".{bare}")) {
                return true;
            }
        }
        false
    }

    /// Resolve the proxy URL to use for a specific target URL, respecting `NO_PROXY`.
    pub fn proxy_for_url(&self, target_url: &str) -> Option<String> {
        let parsed = Url::parse(target_url).ok()?;
        if let Some(host) = parsed.host_str()
            && self.should_bypass(host)
        {
            return None;
        }

        if let Some(ref p) = self.cli_proxy {
            return Some(p.clone());
        }
        if let Some(ref p) = self.mcp_proxy {
            return Some(p.clone());
        }

        match parsed.scheme() {
            "https" => self
                .https_proxy
                .clone()
                .or_else(|| self.all_proxy.clone())
                .or_else(|| self.socks_proxy.clone()),
            "http" => self
                .http_proxy
                .clone()
                .or_else(|| self.all_proxy.clone())
                .or_else(|| self.socks_proxy.clone()),
            _ => self.all_proxy.clone().or_else(|| self.socks_proxy.clone()),
        }
    }

    /// Build the resolved proxy environment map to propagate to child subprocesses
    /// (`git`, `daedra`, child `crumbs` invocations).
    pub fn child_env(&self) -> (BTreeMap<&'static str, String>, Vec<&'static str>) {
        let mut set = BTreeMap::new();
        let mut remove = Vec::new();

        if let Some(unified) = self.cli_proxy.as_ref().or(self.mcp_proxy.as_ref()) {
            set.insert("HTTP_PROXY", unified.clone());
            set.insert("http_proxy", unified.clone());
            set.insert("HTTPS_PROXY", unified.clone());
            set.insert("https_proxy", unified.clone());
            set.insert("ALL_PROXY", unified.clone());
            set.insert("all_proxy", unified.clone());
            if unified.starts_with("socks") {
                set.insert("SOCKS_PROXY", unified.clone());
                set.insert("socks_proxy", unified.clone());
            } else {
                remove.push("SOCKS_PROXY");
                remove.push("socks_proxy");
            }
        } else {
            if let Some(ref p) = self.http_proxy {
                set.insert("HTTP_PROXY", p.clone());
                set.insert("http_proxy", p.clone());
            }
            if let Some(ref p) = self.https_proxy {
                set.insert("HTTPS_PROXY", p.clone());
                set.insert("https_proxy", p.clone());
            }
            if let Some(ref p) = self.all_proxy {
                set.insert("ALL_PROXY", p.clone());
                set.insert("all_proxy", p.clone());
            } else if let Some(ref p) = self.socks_proxy {
                set.insert("ALL_PROXY", p.clone());
                set.insert("all_proxy", p.clone());
            }
            if let Some(ref p) = self.socks_proxy {
                set.insert("SOCKS_PROXY", p.clone());
                set.insert("socks_proxy", p.clone());
            }
        }

        if let Some(np) = self.effective_no_proxy() {
            set.insert("NO_PROXY", np.to_string());
            set.insert("no_proxy", np.to_string());
        }

        (set, remove)
    }

    /// Apply resolved proxy environment variables to a `std::process::Command`.
    pub fn apply_to_command(&self, cmd: &mut Command) {
        let (set, remove) = self.child_env();
        for key in remove {
            cmd.env_remove(key);
        }
        for (key, val) in set {
            cmd.env(key, val);
        }
    }

    /// Apply resolved proxy environment variables to a `tokio::process::Command`.
    pub fn apply_to_tokio_command(&self, cmd: &mut tokio::process::Command) {
        let (set, remove) = self.child_env();
        for key in remove {
            cmd.env_remove(key);
        }
        for (key, val) in set {
            cmd.env(key, val);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn redacts_credentials_from_proxy_urls() {
        assert_eq!(
            redact_proxy_url("http://alice:s3cr3t@proxy.example.com:8080"),
            "http://***:***@proxy.example.com:8080/"
        );
        assert_eq!(
            redact_proxy_url("socks5://token@proxy.example.com:1080"),
            "socks5://***@proxy.example.com:1080"
        );
        assert_eq!(
            redact_proxy_url("http://proxy.example.com:8080"),
            "http://proxy.example.com:8080"
        );
        // Fallback for non-URL strings that still contain credentials
        let redacted = redact_proxy_url("http://user:pa ss@bad host:8080/path");
        assert!(!redacted.contains("user"));
        assert!(!redacted.contains("pa ss"));
        assert!(redacted.contains("***:***@bad host:8080/path"));
    }

    #[test]
    fn cli_proxy_overrides_env_and_emits_redacted_warning() {
        let env = env_pairs(&[
            ("HTTP_PROXY", "http://envuser:envpass@env-proxy:3128"),
            ("HTTPS_PROXY", "http://envuser2:envpass2@env-https:3128"),
            ("MCP_PROXY", "socks5://mcpuser:mcppass@mcp-proxy:1080"),
        ]);
        let cfg = ProxyConfig::resolve(
            Some("http://cliuser:clipass@cli-proxy:8080".into()),
            None,
            &env,
        )
        .unwrap();

        assert_eq!(
            cfg.proxy_for_url("https://docs.rs/pass-the-crumbs")
                .as_deref(),
            Some("http://cliuser:clipass@cli-proxy:8080")
        );
        assert_eq!(cfg.warnings.len(), 1);
        let w = &cfg.warnings[0];
        assert!(w.contains("--proxy"));
        assert!(w.contains("cli-proxy:8080"));
        assert!(w.contains("HTTP_PROXY"));
        assert!(w.contains("HTTPS_PROXY"));
        assert!(w.contains("MCP_PROXY"));
        for secret in [
            "cliuser", "clipass", "envuser", "envpass", "envuser2", "envpass2", "mcpuser",
            "mcppass",
        ] {
            assert!(!w.contains(secret), "warning leaked secret '{secret}': {w}");
        }
    }

    #[test]
    fn cli_no_proxy_overrides_env_and_warns() {
        let env = env_pairs(&[("no_proxy", "localhost,127.0.0.1")]);
        let cfg = ProxyConfig::resolve(None, Some("internal.corp,*.local".into()), &env).unwrap();

        assert_eq!(cfg.effective_no_proxy(), Some("internal.corp,*.local"));
        assert_eq!(cfg.warnings.len(), 1);
        assert!(cfg.warnings[0].contains("--no-proxy"));
        assert!(cfg.warnings[0].contains("no_proxy"));
    }

    #[test]
    fn no_warning_when_only_cli_or_only_env_is_set() {
        let only_cli = ProxyConfig::resolve(
            Some("http://proxy.local:8080".into()),
            Some("localhost".into()),
            &[],
        )
        .unwrap();
        assert!(only_cli.warnings.is_empty());

        let env = env_pairs(&[
            ("HTTPS_PROXY", "http://proxy.local:8080"),
            ("NO_PROXY", "localhost"),
        ]);
        let only_env = ProxyConfig::resolve(None, None, &env).unwrap();
        assert!(only_env.warnings.is_empty());

        let neither = ProxyConfig::resolve(None, None, &[]).unwrap();
        assert!(neither.warnings.is_empty());
    }

    #[test]
    fn supports_socks_proxy_and_case_insensitive_env_vars() {
        let env = env_pairs(&[
            ("socks_proxy", "socks5h://127.0.0.1:1080"),
            ("No_Proxy", ".internal.test,localhost:8080"),
        ]);
        let cfg = ProxyConfig::resolve(None, None, &env).unwrap();
        assert!(cfg.warnings.is_empty());
        assert_eq!(
            cfg.proxy_for_url("https://docs.rs/").as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(
            cfg.proxy_for_url("http://example.com/").as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(cfg.proxy_for_url("https://api.internal.test/"), None);
        assert_eq!(cfg.proxy_for_url("http://localhost/health"), None);

        // Mixed-case MCP_PROXY takes precedence over scheme-specific env vars.
        let env2 = env_pairs(&[
            ("https_proxy", "http://https-only:8080"),
            ("Mcp_Proxy", "http://mcp-proxy:9090"),
        ]);
        let cfg2 = ProxyConfig::resolve(None, None, &env2).unwrap();
        assert_eq!(
            cfg2.proxy_for_url("https://docs.rs/").as_deref(),
            Some("http://mcp-proxy:9090")
        );
    }

    #[test]
    fn propagates_resolved_proxy_env_to_child_commands() {
        let env = env_pairs(&[
            ("HTTP_PROXY", "http://old-http:3128"),
            ("SOCKS_PROXY", "socks5://old-socks:1080"),
        ]);
        let cfg = ProxyConfig::resolve(
            Some("http://override.local:8080".into()),
            Some("localhost,127.0.0.1".into()),
            &env,
        )
        .unwrap();

        let (set, remove) = cfg.child_env();
        assert_eq!(
            set.get("HTTP_PROXY").map(String::as_str),
            Some("http://override.local:8080")
        );
        assert_eq!(
            set.get("HTTPS_PROXY").map(String::as_str),
            Some("http://override.local:8080")
        );
        assert_eq!(
            set.get("ALL_PROXY").map(String::as_str),
            Some("http://override.local:8080")
        );
        assert_eq!(
            set.get("NO_PROXY").map(String::as_str),
            Some("localhost,127.0.0.1")
        );
        assert!(remove.contains(&"SOCKS_PROXY"));

        // Verify Command::apply_to_command wires the env into a real Command.
        let mut cmd = Command::new("git");
        cfg.apply_to_command(&mut cmd);
        let envs: BTreeMap<_, _> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|s| s.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(
            envs.get("HTTPS_PROXY").and_then(|v| v.as_deref()),
            Some("http://override.local:8080")
        );
        assert_eq!(
            envs.get("NO_PROXY").and_then(|v| v.as_deref()),
            Some("localhost,127.0.0.1")
        );
        assert_eq!(envs.get("SOCKS_PROXY"), Some(&None));
    }

    #[test]
    fn extracts_global_flags_before_double_dash() {
        let args: Vec<String> = [
            "--proxy",
            "http://p:8080",
            "web",
            "fetch",
            "--no-proxy=localhost",
            "--",
            "--proxy",
            "literal",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let (proxy, no_proxy, rest) = extract_global_flags(args).unwrap();
        assert_eq!(proxy.as_deref(), Some("http://p:8080"));
        assert_eq!(no_proxy.as_deref(), Some("localhost"));
        assert_eq!(rest, vec!["web", "fetch", "--", "--proxy", "literal"]);
    }
}
