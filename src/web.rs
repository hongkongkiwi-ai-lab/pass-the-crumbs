use super::*;
pub fn url(s: &str) -> Result<url::Url> {
    let u = url::Url::parse(s)?;
    ensure!(
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && u.port().is_none()
            && u.domain().is_some_and(|d| d.contains('.')
                && !d.ends_with(".local")
                && !d.ends_with(".internal")
                && !d.ends_with('.')),
        "Use public HTTPS without credentials, custom ports, query or fragment"
    );
    Ok(u)
}
pub fn search(
    db: &mut Connection,
    query: &str,
    now: i64,
    proxy: &proxy::ProxyConfig,
) -> Result<()> {
    ensure!(
        !query.starts_with('-') && !query.is_empty(),
        "Missing search query"
    );
    let mut cmd = Command::new("daedra");
    cmd.args(["--format", "json", "search", query, "--num-results", "5"]);
    proxy.apply_to_command(&mut cmd);
    let out = cmd
        .output()
        .context("Install daedra to enable live search")?;
    ensure!(out.status.success(), "Daedra search failed");
    let data: Value = serde_json::from_slice(&out.stdout)?;
    let tx = immediate(db)?;
    cleanup(&tx, now)?;
    for row in data["data"]
        .as_array()
        .context("Unexpected search result")?
        .iter()
        .take(5)
    {
        let Some(link) = row["url"].as_str().and_then(|s| url(s).ok()) else {
            continue;
        };
        let Some(title) = row["title"].as_str().filter(|s| safe(s) && !s.is_empty()) else {
            continue;
        };
        let mut n = Note {
            kind: "citation".into(),
            link: link.to_string(),
            query: query.into(),
            body: title.into(),
            author: "daedra".into(),
            created: now,
            expires: expiry("citation", now)?,
            ..Default::default()
        };
        insert(&tx, &mut n, now)?;
    }
    tx.commit()?;
    Ok(())
}
pub fn fetch(
    db: &Connection,
    link: &str,
    refresh: bool,
    now: i64,
    budget: usize,
    as_json: bool,
    proxy: &proxy::ProxyConfig,
) -> Result<()> {
    use std::net::{IpAddr, ToSocketAddrs};
    let u = url(link)?;
    let host = u.domain().unwrap();
    let old = db
        .query_row(
            "SELECT data,etag,modified,until FROM pages WHERE url=?",
            [u.as_str()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    let emit = |text: &str, status: &str| -> Result<()> {
        let mut result = text
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
            .take(budget)
            .collect::<String>();
        loop {
            let value = if as_json {
                json!({"url":u.as_str(),"cache":status,"content":result}).to_string()
            } else {
                format!("[{status}] {result}")
            };
            if value.len() < budget {
                println!("{value}");
                break;
            }
            ensure!(!result.is_empty(), "Increase --max-bytes");
            result.truncate(
                result
                    .char_indices()
                    .nth(result.chars().count() * 3 / 4)
                    .map_or(0, |(i, _)| i),
            );
        }
        Ok(())
    };
    if let Some((body, _, _, until)) = &old
        && !refresh
        && *until > now
    {
        count(db, "page_hits", 1);
        return emit(body, "cached");
    }
    let mut cmd = Command::new("curl");
    cmd.args([
        "-q",
        "--silent",
        "--show-error",
        "--max-time",
        "15",
        "--max-filesize",
        "1048576",
        "--proto",
        "=https",
        "--include",
    ]);
    if let Some(proxy_url) = proxy.proxy_for_url(u.as_str()) {
        proxy.apply_to_command(&mut cmd);
        cmd.args(["--suppress-connect-headers", "--proxy", &proxy_url]);
    } else {
        let addr = (host, 443)
            .to_socket_addrs()?
            .find_map(|addr| match addr.ip() {
                IpAddr::V4(ip)
                    if !ip.is_private()
                        && !ip.is_loopback()
                        && !ip.is_documentation()
                        && !ip.is_link_local()
                        && !matches!(
                            ip.octets(),
                            [0, ..]
                                | [100, 64..=127, ..]
                                | [192, 0, 0, ..]
                                | [192, 88, 99, ..]
                                | [198, 18..=19, ..]
                                | [224..=255, ..]
                        ) =>
                {
                    Some(ip)
                }
                _ => None,
            })
            .context("No public IPv4 address")?;
        cmd.args(["--noproxy", "*", "--resolve", &format!("{host}:443:{addr}")]);
    }
    if let Some((_, tag, modified, _)) = &old {
        for (name, v) in [("If-None-Match", tag), ("If-Modified-Since", modified)] {
            if !v.is_empty() && safe(v) {
                cmd.args(["-H", &format!("{name}: {v}")]);
            }
        }
    }
    let out = cmd.arg(u.as_str()).output()?;
    ensure!(out.status.success(), "Fetch failed or page too large");
    let text = String::from_utf8(out.stdout)?;
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .context("Invalid HTTP response")?;
    let status = headers
        .split_whitespace()
        .nth(1)
        .context("Missing response status")?;
    let header = |key: &str| {
        headers
            .lines()
            .filter_map(|s| s.split_once(':'))
            .filter(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim())
            .collect::<Vec<_>>()
            .join(",")
    };
    let cc = header("cache-control").to_lowercase();
    let restricted = ["no-store", "private"].iter().any(|s| cc.contains(s))
        || !header("set-cookie").is_empty()
        || !header("vary").is_empty();
    if restricted {
        db.execute("DELETE FROM pages WHERE url=?", [u.as_str()])?;
    }
    if let Some((data, _, _, _)) = &old
        && status == "304"
    {
        return emit(data, "revalidated");
    }
    ensure!(
        status == "200"
            && (header("content-type").starts_with("text/")
                || header("content-type").starts_with("application/json")),
        "Expected HTTP 200 text or JSON, got {status}"
    );
    if !restricted {
        let max = cc
            .split(',')
            .find_map(|s| s.trim().strip_prefix("max-age=")?.parse::<i64>().ok())
            .unwrap_or(0)
            .clamp(0, 86400);
        let age = header("age").parse::<i64>().unwrap_or(0).max(0);
        let stamp = httpdate::parse_http_date(&header("date"))
            .ok()
            .and_then(|d| d.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(now);
        let until = if cc.contains("no-cache") {
            now
        } else {
            stamp
                .min(now)
                .saturating_add(max)
                .min(now.saturating_add(max).saturating_sub(age))
        };
        db.execute(
            "INSERT OR REPLACE INTO pages VALUES(?,?,?,?,?,?)",
            params![
                u.as_str(),
                body,
                header("etag"),
                header("last-modified"),
                until,
                now
            ],
        )?;
        db.execute("DELETE FROM pages WHERE url IN (SELECT url FROM pages ORDER BY ts DESC LIMIT -1 OFFSET 64)",[])?;
    }
    emit(body, "live")
}
