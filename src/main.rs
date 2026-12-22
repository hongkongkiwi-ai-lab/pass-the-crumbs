use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
type Sources = BTreeMap<String, String>;
const HELP: &str = "Pass the Crumbs — shared notes for coding agents
  crumbs save 'verified fact' FILE...   Cite 1–8 tracked files
  crumbs find [words...]                Show up to five current matches
  crumbs web 'query' URL 'finding'      Remember a public HTTPS reference
  crumbs web 'query'                    Recall exact-query references
  crumbs forget ID                      Delete a note or reference
  crumbs stats                          Count retained entries
  crumbs --version                      Print version

Defaults per project: 90 days for facts, one hour for references, 500 of each.
Configure CRUMBS_DIR, CRUMBS_NOTE_TTL, CRUMBS_WEB_TTL (seconds), CRUMBS_LIMIT.
Local plaintext. Never store secrets. This command does not fetch URLs.";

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
    db.execute_batch(
        "PRAGMA trusted_schema=OFF;
         PRAGMA secure_delete=ON;
         CREATE TABLE IF NOT EXISTS notes(
            id INTEGER PRIMARY KEY AUTOINCREMENT, query TEXT NOT NULL, link TEXT NOT NULL,
            body TEXT NOT NULL, src TEXT NOT NULL, rev TEXT NOT NULL, ts INTEGER NOT NULL,
            UNIQUE(query,link,body,src)
         );",
    )?;
    Ok(db)
}
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .output()?;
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
    git(
        root,
        &[
            "--literal-pathspecs",
            "ls-files",
            "--error-unmatch",
            "--",
            key,
        ],
    )?;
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
fn main() -> Result<()> {
    let a: Vec<_> = env::args().skip(1).collect();
    let op = a.first().map(String::as_str).unwrap_or("help");
    if matches!(op, "-V" | "--version") {
        println!("crumbs {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if matches!(op, "help" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(());
    }
    ensure!(
        a.iter().all(|v| v.len() <= 1800 && safe(v)),
        "Only short, non-sensitive single lines"
    );
    let cwd = env::current_dir()?.canonicalize()?;
    let (root, common, kind) = match git(&cwd, &["rev-parse", "--show-toplevel"]) {
        Ok(r) => {
            let root = PathBuf::from(r).canonicalize()?;
            let common = PathBuf::from(git(
                &root,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )?)
            .canonicalize()?;
            (root, common, "git")
        }
        Err(_) => {
            ensure!(
                op != "save",
                "Saving source-backed facts requires a Git checkout"
            );
            (cwd.clone(), cwd.clone(), "directory")
        }
    };
    let ttl = setting("CRUMBS_NOTE_TTL", 7_776_000, 315_360_000)?;
    let web_ttl = setting("CRUMBS_WEB_TTL", 3600, 315_360_000)?;
    let limit = setting("CRUMBS_LIMIT", 500, 10000)?;
    let mut db = open_db(&common, kind)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    db.execute(
        "DELETE FROM notes WHERE ts<=?1-CASE WHEN link='' THEN ?2 ELSE ?3 END",
        [now, ttl, web_ttl],
    )?;
    match (op, a.len()) {
        ("forget", 2) => println!(
            "Removed {}",
            db.execute("DELETE FROM notes WHERE id=?", [a[1].parse::<i64>()?])?
        ),
        ("stats", 1) => println!(
            "{} retained entries (before source checks)",
            db.query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))?
        ),
        ("save", 3..=10) | ("web", 4) => {
            let mut src = Sources::new();
            let (query, link, body) = if op == "save" {
                for f in &a[2..] {
                    let p = if Path::new(f).is_absolute() {
                        PathBuf::from(f)
                    } else {
                        env::current_dir()?.join(f)
                    };
                    ensure!(!p.is_symlink(), "Use the actual source");
                    let (k, v) = fingerprint(&root, &p)?;
                    src.insert(k, v);
                }
                ("", "", a[1].as_str())
            } else {
                let u = url::Url::parse(&a[2])?;
                ensure!(
                    u.scheme() == "https"
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none()
                        && u.domain()
                            .is_some_and(|d| d.contains('.') && !d.ends_with(".local"))
                        && !a[1].trim().is_empty(),
                    "Use a public HTTPS source without credentials, query or fragment"
                );
                (a[1].as_str(), a[2].as_str(), a[3].as_str())
            };
            ensure!(!body.trim().is_empty(), "Empty note");
            let rev = git(&root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
            let tx = db.transaction()?;
            if op == "web" {
                tx.execute(
                    "DELETE FROM notes WHERE query=? AND link=?",
                    params![query, link],
                )?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO notes(query,link,body,src,rev,ts) VALUES(?,?,?,?,?,?)",
                params![query, link, body, serde_json::to_string(&src)?, rev, now],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute("DELETE FROM notes WHERE id IN (SELECT id FROM notes WHERE (link='')=? ORDER BY id DESC LIMIT -1 OFFSET ?)",params![op=="save",limit])?;
            tx.commit()?;
            println!("Saved #{id}");
        }
        ("find", _) | ("web", 2) => {
            let q = if op == "web" { &a[1] } else { "" };
            let terms = a[1..].join(" ").to_lowercase();
            let mut stmt = db.prepare(
                "SELECT id,body,src,rev,link,?1-ts FROM notes
                WHERE query=?2 AND (link!='')=?3 ORDER BY id DESC",
            )?;
            let mut rows = stmt.query(params![now, q, op == "web"])?;
            let mut count = 0;
            let mut hashes = BTreeMap::new();
            while let Some(row) = rows.next()? {
                let (id, body, raw, rev, link, age): (i64, String, String, String, String, i64) = (
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                );
                let src: Sources = serde_json::from_str(&raw)?;
                let names = src.keys().cloned().collect::<Vec<_>>().join(", ");
                if op == "find" {
                    let hay = format!("{body} {names}").to_lowercase();
                    if !terms.split_whitespace().all(|t| hay.contains(t)) {
                        continue;
                    }
                    if src.is_empty()
                        || !src.iter().all(|(k, v)| {
                            hashes
                                .entry(k.clone())
                                .or_insert_with(|| fingerprint(&root, &root.join(k)).ok())
                                .as_ref()
                                .is_some_and(|(path, h)| path == k && h == v)
                        })
                    {
                        continue;
                    }
                }
                let source = if link.is_empty() {
                    format!("{rev} {names}")
                } else {
                    format!("cached web, verify freshness: {link}")
                };
                println!("#{id} [{age}s ago, {source}] {body}");
                count += 1;
                if count >= 5 {
                    break;
                }
            }
            if count == 0 {
                println!("No current match")
            }
        }
        _ => anyhow::bail!("{HELP}"),
    }
    Ok(())
}
