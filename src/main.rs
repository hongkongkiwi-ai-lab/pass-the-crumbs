use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};
type Sources = BTreeMap<String, String>;
mod mcp;
mod proxy;
mod store;
mod web;
static PROXY: OnceLock<proxy::ProxyConfig> = OnceLock::new();
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use store::*;
const HELP: &str = include_str!("help.txt");
fn setting(key: &str, default: i64, max: i64) -> Result<i64> {
    let Some(raw) = env::var_os(key) else {
        return Ok(default);
    };
    let n = raw
        .to_string_lossy()
        .parse::<i64>()
        .with_context(|| format!("Invalid {key}"))?;
    ensure!((1..=max).contains(&n), "{key} must be between 1 and {max}");
    Ok(n)
}

fn open_db(scope: &Path, kind: &str) -> Result<Connection> {
    let dir = match env::var_os("CRUMBS_DIR") {
        Some(d) => PathBuf::from(d),
        None => dirs::data_local_dir()
            .context("Set CRUMBS_DIR")?
            .join("pass-the-crumbs"),
    };
    ensure!(
        dir.is_absolute() && !dir.is_symlink(),
        "Use an absolute, dedicated data directory"
    );
    if !dir.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            dir.metadata()?.permissions().mode() & 0o077 == 0,
            "CRUMBS_DIR must be private (mode 700)"
        );
    }
    let file = dir.join(format!(
        "{kind}-{}.sqlite",
        blake3::hash(scope.as_os_str().as_encoded_bytes())
    ));
    ensure!(!file.is_symlink(), "Refusing database symlink");
    let db = Connection::open(file)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA secure_delete=ON;PRAGMA foreign_keys=ON;")?;
    Ok(db)
}
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args);
    if let Some(proxy_cfg) = PROXY.get() {
        proxy_cfg.apply_to_command(&mut cmd);
    }
    let out = cmd.output()?;
    ensure!(
        out.status.success(),
        "Run inside a Git worktree with tracked sources"
    );
    Ok(String::from_utf8(out.stdout)?.trim_end().into())
}
fn fingerprint(root: &Path, file: &Path) -> Result<(String, String)> {
    ensure!(!file.is_symlink(), "Use regular files");
    let full = file.canonicalize()?;
    let key = full.strip_prefix(root)?.to_str().context("non-UTF8 file")?;
    ensure!(
        safe(key)
            && key.len() <= 1024
            && !key.starts_with(".git/")
            && full.is_file()
            && full.metadata()?.len() <= 8_388_608,
        "Use small, tracked files"
    );
    Ok((key.into(), blake3::hash(&fs::read(full)?).to_string()))
}
fn safe(s: &str) -> bool {
    let t = s.to_ascii_lowercase();
    !s.chars().any(char::is_control)
        && ![
            "private key",
            "bearer ",
            "password=",
            "ghp_",
            "github_pat_",
            "api_key=",
            "sk-proj-",
            "access_token=",
        ]
        .iter()
        .any(|k| t.contains(k))
}

fn tracked(root: &Path) -> Result<BTreeSet<String>> {
    let mut cmd = Command::new("git");
    cmd.args(["ls-files", "-z", "--cached"])
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    if let Some(proxy_cfg) = PROXY.get() {
        proxy_cfg.apply_to_command(&mut cmd);
    }
    let out = cmd.output()?;
    ensure!(out.status.success(), "Cannot list tracked paths");
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter_map(|b| std::str::from_utf8(b).ok())
        .map(|s| s.replace('/', std::path::MAIN_SEPARATOR_STR))
        .collect())
}
fn sources(root: &Path, files: &[String]) -> Result<Sources> {
    if files.is_empty() {
        return Ok(Sources::new());
    }
    let paths = tracked(root)?;
    files
        .iter()
        .map(|path| {
            let pair = fingerprint(root, Path::new(path))?;
            ensure!(paths.contains(&pair.0), "Untracked source");
            Ok(pair)
        })
        .collect()
}
fn opt(a: &mut Vec<String>, key: &str) -> Result<Option<String>> {
    if let Some(i) = a
        .iter()
        .take_while(|s| s.as_str() != "--")
        .position(|s| s == key)
    {
        ensure!(i + 1 < a.len(), "Missing value for {key}");
        a.remove(i);
        return Ok(Some(a.remove(i)));
    }
    Ok(None)
}
fn flag(a: &mut Vec<String>, key: &str) -> bool {
    if let Some(i) = a
        .iter()
        .take_while(|s| s.as_str() != "--")
        .position(|s| s == key)
    {
        a.remove(i);
        true
    } else {
        false
    }
}
fn number(a: &mut Vec<String>, key: &str, d: usize) -> Result<usize> {
    Ok(opt(a, key)?.map(|s| s.parse()).transpose()?.unwrap_or(d))
}
fn expiry(kind: &str, now: i64) -> Result<i64> {
    let life = match kind {
        "web" | "citation" => setting("CRUMBS_WEB_TTL", 3600, 315360000)?,
        "architecture" | "decision" => return Ok(i64::MAX),
        "hypothesis" => 86400,
        "failure" | "discovery" => 2592000,
        "handoff" => 604800,
        _ => setting("CRUMBS_NOTE_TTL", 7776000, 315360000)?,
    };
    Ok(now + life)
}
fn main() -> Result<()> {
    let raw_args: Vec<_> = env::args().skip(1).collect();
    let (cli_proxy, cli_no_proxy, mut a) = proxy::extract_global_flags(raw_args)?;
    if a.is_empty() || matches!(a[0].as_str(), "help" | "-h" | "--help") {
        print!("{HELP}");
        return Ok(());
    }
    if matches!(a[0].as_str(), "-V" | "--version") {
        println!("crumbs {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let proxy_cfg = proxy::ProxyConfig::from_env(cli_proxy, cli_no_proxy)?;
    proxy_cfg.emit_warnings();
    let _ = PROXY.set(proxy_cfg.clone());
    if a[0] == "mcp" {
        return mcp::serve(&a[1..], &proxy_cfg);
    }
    ensure!(
        a.iter().all(|s| s.len() <= 1800 && safe(s)),
        "Only short non-sensitive single lines"
    );
    let cwd = env::current_dir()?.canonicalize()?;
    let (root, common, scope) = if let Ok(r) = git(&cwd, &["rev-parse", "--show-toplevel"]) {
        let root = PathBuf::from(r).canonicalize()?;
        let common = PathBuf::from(git(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?)
        .canonicalize()?;
        (root, common, "git")
    } else {
        (cwd.clone(), cwd, "directory")
    };
    let tree = blake3::hash(root.as_os_str().as_encoded_bytes()).to_string();
    let project = format!(
        "{scope}-{}",
        blake3::hash(common.as_os_str().as_encoded_bytes())
    );
    let mut db = open_db(&common, scope)?;
    initialize(&mut db)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let json_out = flag(&mut a, "--json");
    let apply = flag(&mut a, "--apply");
    let full = flag(&mut a, "--full");
    let online = flag(&mut a, "--online");
    let limit = number(&mut a, "--limit", 5)?.min(100);
    let offset = number(&mut a, "--offset", 0)?;
    let budget = number(&mut a, "--max-bytes", 65536)?;
    ensure!(budget >= 4 && limit > 0, "Invalid output limits");
    let mut kind = opt(&mut a, "--type")?.unwrap_or_default();
    let tag = opt(&mut a, "--tag")?.unwrap_or_default();
    let task = opt(&mut a, "--task")?.unwrap_or_default();
    let evidence = opt(&mut a, "--evidence")?.unwrap_or_default();
    let confidence = opt(&mut a, "--confidence")?.unwrap_or_default();
    let author = opt(&mut a, "--agent")?
        .or_else(|| env::var("CRUMBS_AGENT").ok())
        .unwrap_or_else(|| "cli".into());
    let session = env::var("CRUMBS_SESSION").unwrap_or_default();
    let pickup = opt(&mut a, "--id")?.map(|s| s.parse::<i64>()).transpose()?;
    let subject = opt(&mut a, "--key")?.unwrap_or_default();
    let mut steps = BTreeMap::new();
    let mut handoff = String::new();
    if a.first().is_some_and(|s| s == "handoff") {
        for key in [
            "summary",
            "completed",
            "decision",
            "failed",
            "blocked",
            "next",
        ] {
            if let Some(v) = opt(&mut a, &format!("--{key}"))? {
                steps.insert(key.to_owned(), v.clone());
                handoff.push_str(&format!("{key}: {v} | "))
            }
        }
    }
    flag_end(&mut a);
    let op = a.first().context("Missing operation")?.clone();
    let id = || -> Result<i64> { Ok(a.get(1).context("Missing ID")?.parse()?) };
    match (op.as_str(), a.len()) {
        ("stats" | "doctor", 1) => {
            let total: i64 = db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?;
            let counters = db
                .prepare("SELECT name,n FROM counters")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
            let mut report = json!({
                "retained":total,"usage":counters,"schema":1,
                "mode":db.query_row("PRAGMA journal_mode",[],|r|r.get::<_,String>(0))?,
                "limit":db.query_row("SELECT cap FROM policy",[],|r|r.get::<_,i64>(0))?,
                "bytes":db.query_row("SELECT page_count*page_size FROM pragma_page_count(),pragma_page_size()",[],|r|r.get::<_,i64>(0))?
            });
            report["categories"] = serde_json::to_value(
                db.prepare("SELECT category,count(*) FROM entries GROUP BY category")?
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                    .collect::<rusqlite::Result<BTreeMap<_, _>>>()?,
            )?;
            report["pages"] =
                json!(db.query_row("SELECT count(*) FROM pages", [], |r| r.get::<_, i64>(0))?);
            if op == "doctor" {
                ensure!(
                    db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
                    "Database check failed"
                );
                git(&root, &["--version"])?;
            }
            if json_out {
                println!("{report}")
            } else {
                println!("{total} retained entries (before source checks)\n{report}")
            }
        }
        ("policy", 2) => {
            let cap = id()?;
            ensure!((1..=10000).contains(&cap), "Limit must be 1..10000");
            db.execute("UPDATE policy SET cap=?", [cap])?;
            println!("Limit {cap}")
        }
        ("gc", 1) => {
            let tx = immediate(&mut db)?;
            let n = cleanup(&tx, now)?;
            tx.commit()?;
            println!("Removed {n}")
        }
        ("forget", 2) => {
            let tx = immediate(&mut db)?;
            let n = tx.execute("DELETE FROM entries WHERE id=? AND locked=0", [id()?])?;
            tx.execute(
                "DELETE FROM search WHERE rowid NOT IN (SELECT id FROM entries)",
                [],
            )?;
            tx.commit()?;
            println!("Removed {n}")
        }
        ("protect" | "unprotect", 2) => {
            let mut n = get(&db, id()?)?;
            let v = n.version;
            n.protected = op == "protect";
            change(&mut db, n, v, true)?
        }
        ("history", 2) => {
            let mut out = vec![get(&db, id()?)?];
            for row in db
                .prepare("SELECT data FROM revisions WHERE id=? ORDER BY version DESC")?
                .query_map([id()?], |r| r.get::<_, String>(0))?
            {
                out.push(serde_json::from_str(&row?)?)
            }
            println!("{}", serde_json::to_string(&out)?)
        }
        ("restore", 4) => {
            let mut n: Note = serde_json::from_str(&db.query_row(
                "SELECT data FROM revisions WHERE id=? AND version=?",
                params![id()?, a[3].parse::<i64>()?],
                |r| r.get::<_, String>(0),
            )?)?;
            n.protected = false;
            change(&mut db, n, a[2].parse()?, false)?
        }
        ("migrate", 1) | ("import" | "export", 2) => {
            transfer(&mut db, &a, &project, &common, scope, apply, now)?
        }
        ("web", 3) if matches!(a[1].as_str(), "refresh" | "fetch") => {
            let link = if a[1] == "refresh" {
                get(&db, a[2].parse()?)?.link
            } else {
                a[2].clone()
            };
            web::fetch(
                &db,
                &link,
                a[1] == "refresh",
                now,
                budget,
                json_out,
                &proxy_cfg,
            )?;
        }
        ("save", 3..=10) | ("replace", 5..=12) | ("web", 4) | ("handoff", 2..=10) => {
            let mut n = Note {
                author,
                session,
                evidence,
                confidence,
                subject,
                steps,
                task,
                tag,
                created: now,
                version: 1,
                revision: git(&root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default(),
                ..Default::default()
            };
            match op.as_str() {
                "web" => {
                    n.kind = if kind == "citation" {
                        "citation"
                    } else {
                        "web"
                    }
                    .into();
                    n.body = a[3].clone();
                    n.query = a[1].clone();
                    n.link = web::url(&a[2])?.to_string()
                }
                "handoff" => {
                    ensure!(
                        a[1] == "save" && !handoff.is_empty() && scope == "git",
                        "Specify handoff save in a checkout"
                    );
                    n.kind = "handoff".into();
                    n.body = handoff.trim_end_matches(" | ").into();
                    n.worktree = tree;
                    n.dirty = !git(&root, &["status", "--porcelain"])?.is_empty();
                    n.sources = sources(&root, &a[2..])?;
                }
                _ => {
                    ensure!(scope == "git", "Run in a checkout");
                    let i = if op == "replace" {
                        let old = get(&db, id()?)?;
                        ensure!(old.group() == "fact", "Replace facts only");
                        n.id = old.id;
                        if n.subject.is_empty() {
                            n.subject = old.subject
                        }
                        if n.task.is_empty() {
                            n.task = old.task
                        }
                        if n.tag.is_empty() {
                            n.tag = old.tag
                        }
                        if kind.is_empty() {
                            kind = old.kind
                        }
                        3
                    } else {
                        1
                    };
                    n.kind = if kind.is_empty() { "fact".into() } else { kind };
                    ensure!(n.group() == "fact", "Use web or handoff");
                    if n.kind == "hypothesis" {
                        n.worktree = tree;
                    }
                    n.body = a[i].clone();
                    n.sources = sources(&root, &a[i + 1..])?;
                }
            }
            n.expires = expiry(&n.kind, now)?;
            if op == "replace" {
                return change(&mut db, n, a[2].parse()?, false);
            }
            let tx = immediate(&mut db)?;
            cleanup(&tx, now)?;
            insert(&tx, &mut n, now)?;
            tx.commit()?;
            if json_out {
                println!("{}", json!({"id":n.id,"version":n.version}))
            } else {
                println!("Saved #{}", n.id)
            }
        }
        ("find" | "stale", _) | ("resume", 1..=2) | ("show", 2..) | ("web", 2..=3) => {
            let recall = op == "web" && a.len() == 2;
            let search = op == "web" && a.len() == 3 && a[1] == "search";
            ensure!(
                op != "web" || recall || search || a[1] == "sources",
                "Invalid web command"
            );
            let query = if recall {
                &a[1]
            } else if search {
                &a[2]
            } else {
                ""
            };
            let terms = match op.as_str() {
                "find" | "stale" => a[1..].join(" "),
                "web" if !recall && !search => a.get(2).cloned().unwrap_or_default(),
                _ => String::new(),
            }
            .to_lowercase();
            let ids = if op == "show" {
                a[1..]
                    .iter()
                    .map(|s| s.parse::<i64>())
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                vec![]
            };
            let mut items = list(&db, &terms)?;
            if search
                && online
                && !items
                    .iter()
                    .any(|n| n.query == query && n.expires > now && n.group() == "web")
            {
                web::search(&mut db, query, now, &proxy_cfg)?;
                items = list(&db, "")?;
            }
            let mut related: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
            for item in &items {
                if !item.subject.is_empty() && (item.expires > now || item.protected) {
                    related.entry(&item.subject).or_default().insert(&item.body);
                }
            }
            let conflicts: BTreeSet<String> = related
                .into_iter()
                .filter(|(_, v)| v.len() > 1)
                .map(|(k, _)| k.to_owned())
                .collect();
            let mut paths = None;
            let mut hashes = BTreeMap::new();
            let mut output = vec![];
            let mut skip = offset;
            let mut overflow = false;
            let mut cross = 0;
            let mut avoided = 0;
            for n in items {
                if !subject.is_empty() && n.subject != subject
                    || !kind.is_empty() && n.kind != kind
                    || !tag.is_empty() && n.tag != tag
                    || !task.is_empty() && n.task != task
                {
                    continue;
                }
                let include = match op.as_str() {
                    "resume" => {
                        n.group() == "handoff"
                            && pickup.map_or(n.worktree == tree, |id| id == n.id)
                            && a.get(1).is_none_or(|s| s == &n.task)
                    }
                    "show" => ids.contains(&n.id),
                    "web" => n.group() == "web" && (!(recall || search) || query == n.query),
                    "stale" => true,
                    _ => n.group() == "fact" && (n.worktree.is_empty() || n.worktree == tree),
                };
                if !include {
                    continue;
                }
                let names = n.sources.keys().cloned().collect::<Vec<_>>().join(", ");
                let hay = format!(
                    "{} {names} {} {} {} {} {}",
                    n.body, n.tag, n.task, n.query, n.link, n.subject
                )
                .to_lowercase();
                if !terms.split_whitespace().all(|w| hay.contains(w)) {
                    continue;
                }
                let mut state = if n.expires <= now && !n.protected {
                    "expired"
                } else {
                    "current"
                };
                if state == "current" && !n.sources.is_empty() {
                    if paths.is_none() {
                        paths = Some(tracked(&root).unwrap_or_default())
                    }
                    if !n.sources.iter().all(|(k, v)| {
                        paths.as_ref().unwrap().contains(k)
                            && hashes
                                .entry(k.clone())
                                .or_insert_with(|| fingerprint(&root, &root.join(k)).ok())
                                .as_ref()
                                .is_some_and(|(path, h)| path == k && h == v)
                    }) {
                        state = "changed"
                    }
                }
                if op == "stale" {
                    if state == "current" {
                        continue;
                    }
                } else if op != "show"
                    && state != "current"
                    && !(op == "resume" && state == "changed")
                {
                    continue;
                }
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let detail = full || matches!(op.as_str(), "show" | "resume");
                let preview = if state != "current" && op != "resume" && !full {
                    "[hidden]".into()
                } else if detail || n.body.chars().count() <= 160 {
                    n.body.clone()
                } else {
                    format!("{}…", n.body.chars().take(159).collect::<String>())
                };
                let origin = match n.group() {
                    "web" => format!("cached web, verify freshness: {}", n.link),
                    "handoff" => format!(
                        "task {} base {} dirty={} other_tree={} head_changed={}",
                        n.task,
                        n.revision,
                        n.dirty,
                        n.worktree != tree,
                        git(&root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default()
                            != n.revision
                    ),
                    _ => format!("{} {names}", n.revision),
                };
                let competing = conflicts.contains(&n.subject);
                let warning = if competing { " [competing claims]" } else { "" };
                let line = if json_out {
                    let mut v = if detail && preview == n.body {
                        serde_json::to_value(&n)?
                    } else {
                        json!({"id":n.id,"version":n.version,"preview":preview,"author":n.author,"kind":n.kind,"origin":origin})
                    };
                    v["state"] = json!(state);
                    v["competing"] = json!(competing);
                    v["key"] = json!(n.subject);
                    v["origin"] = json!(origin);
                    v.to_string()
                } else {
                    format!(
                        "#{} v{} [{} {} {state} {}s ago, {origin}]{warning} {preview}",
                        n.id,
                        n.version,
                        n.kind,
                        n.author,
                        now - n.created
                    )
                };
                if output.iter().map(String::len).sum::<usize>() + output.len() + line.len() + 3
                    > budget
                {
                    overflow = true;
                    break;
                }
                if n.author != author
                    && n.author != "legacy"
                    && n.author != "cli"
                    && author != "cli"
                {
                    cross += 1
                }
                avoided += n.body.len().saturating_sub(preview.len());
                output.push(line);
                if output.len() >= limit {
                    break;
                }
            }
            ensure!(!output.is_empty() || !overflow, "Match exceeds --max-bytes");
            let text = if json_out {
                format!("[{}]", output.join(","))
            } else if output.is_empty() {
                "No current match".chars().take(budget - 1).collect()
            } else {
                output.join("\n")
            };
            println!("{text}");
            count(&db, "lookups", 1);
            if !output.is_empty() {
                count(&db, "hits", 1);
            }
            if avoided > 0 {
                count(&db, "body_bytes_omitted", avoided as i64);
            }
            count(&db, "returned", output.len() as i64);
            count(&db, "cross_author", cross);
            count(&db, "output_bytes", text.len() as i64);
        }
        _ => anyhow::bail!("{HELP}"),
    }
    Ok(())
}
fn flag_end(a: &mut Vec<String>) {
    if let Some(i) = a.iter().position(|s| s == "--") {
        a.remove(i);
    }
}
