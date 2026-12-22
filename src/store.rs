use super::*;
use rusqlite::{Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Note {
    pub id: i64,
    pub version: i64,
    pub kind: String,
    pub body: String,
    pub sources: Sources,
    pub revision: String,
    pub author: String,
    pub session: String,
    pub evidence: String,
    pub confidence: String,
    pub tag: String,
    pub task: String,
    pub subject: String,
    pub steps: BTreeMap<String, String>,
    pub worktree: String,
    pub dirty: bool,
    pub query: String,
    pub link: String,
    pub created: i64,
    pub expires: i64,
    pub protected: bool,
}
impl Note {
    pub fn group(&self) -> &str {
        match self.kind.as_str() {
            "web" | "citation" => "web",
            "handoff" => "handoff",
            _ => "fact",
        }
    }
    pub fn key(&self) -> Result<String> {
        let parts = json!([
            self.kind,
            self.body,
            self.sources,
            self.task,
            self.worktree,
            self.query,
            self.link,
            self.tag,
            self.subject,
            self.steps,
            self.evidence,
            self.confidence
        ]);
        Ok(blake3::hash(&serde_json::to_vec(&parts)?).to_string())
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            matches!(
                self.kind.as_str(),
                "fact"
                    | "architecture"
                    | "command"
                    | "failure"
                    | "discovery"
                    | "hypothesis"
                    | "decision"
                    | "web"
                    | "citation"
                    | "handoff"
            ),
            "Invalid type"
        );
        ensure!(
            !self.body.trim().is_empty()
                && self.body.len() <= 12000
                && self.sources.len() <= 8
                && self.created > 0
                && self.expires > self.created,
            "Invalid record"
        );
        for v in serde_json::to_value(self)?
            .as_object()
            .unwrap()
            .values()
            .filter_map(Value::as_str)
        {
            ensure!(v.len() <= 12000 && safe(v), "Unsafe record")
        }
        ensure!(
            self.steps.len() <= 6
                && self
                    .steps
                    .iter()
                    .all(|(k, v)| safe(k) && safe(v) && k.len() <= 16 && v.len() <= 1800),
            "Invalid handoff fields"
        );
        for (k, v) in &self.sources {
            ensure!(
                safe(k)
                    && k.len() <= 1024
                    && Path::new(k)
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
                    && blake3::Hash::from_hex(v).is_ok(),
                "Invalid source"
            )
        }
        match self.group() {
            "web" => {
                web::url(&self.link)?;
                ensure!(
                    !self.query.is_empty() && self.sources.is_empty(),
                    "Invalid reference"
                )
            }
            "handoff" => ensure!(
                !self.task.is_empty() && !self.worktree.is_empty(),
                "Missing handoff scope"
            ),
            _ => ensure!(!self.sources.is_empty(), "Cite at least one tracked file"),
        }
        Ok(())
    }
}
pub fn immediate(db: &mut Connection) -> Result<Transaction<'_>> {
    Ok(db.transaction_with_behavior(TransactionBehavior::Immediate)?)
}
pub fn legacy(db: &Connection) -> Result<Vec<Note>> {
    ensure!(
        db.query_row(
            "SELECT group_concat(name,',') FROM pragma_table_info('notes')",
            [],
            |r| r.get::<_, String>(0)
        )? == "id,query,link,body,src,rev,ts",
        "Unknown legacy schema"
    );
    let mut stmt = db.prepare("SELECT id,query,link,body,src,rev,ts FROM notes LIMIT 20001")?;
    let mut rows = stmt.query([])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let link: String = r.get(2)?;
        let created: i64 = r.get(6)?;
        let n = Note {
            id: r.get(0)?,
            query: r.get(1)?,
            kind: if link.is_empty() { "fact" } else { "web" }.into(),
            expires: created
                .checked_add(if link.is_empty() { 7776000 } else { 3600 })
                .context("Invalid date")?,
            link,
            body: r.get(3)?,
            sources: serde_json::from_str(&r.get::<_, String>(4)?)?,
            revision: r.get(5)?,
            created,
            author: "legacy".into(),
            version: 1,
            ..Default::default()
        };
        n.validate()?;
        out.push(n)
    }
    ensure!(out.len() <= 20000, "Too many records");
    Ok(out)
}
pub fn initialize(db: &mut Connection) -> Result<()> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(version <= 1, "Newer database schema");
    if version == 1 {
        return Ok(());
    }
    let limit = setting("CRUMBS_LIMIT", 500, 10000)?;
    if env::var("CRUMBS_JOURNAL").as_deref() != Ok("delete") {
        for attempt in 0..10 {
            match db.execute_batch("PRAGMA journal_mode=WAL;") {
                Ok(()) => break,
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt < 9 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    let tx = immediate(db)?;
    if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 1 {
        return Ok(());
    }
    let old = if tx.table_exists(None, "notes")? {
        legacy(&tx)?
    } else {
        vec![]
    };
    tx.execute_batch("CREATE TABLE policy(cap INTEGER NOT NULL);
 CREATE TABLE entries(id INTEGER PRIMARY KEY AUTOINCREMENT,identity TEXT UNIQUE,category TEXT,expires INTEGER,locked INTEGER,data TEXT);
 CREATE INDEX expiry ON entries(expires);
 CREATE TABLE revisions(id INTEGER REFERENCES entries ON DELETE CASCADE,version INTEGER,data TEXT,PRIMARY KEY(id,version));
 CREATE VIRTUAL TABLE search USING fts5(body,paths,labels);
 CREATE TABLE pages(url TEXT PRIMARY KEY,data TEXT,etag TEXT,modified TEXT,until INTEGER,ts INTEGER);
 CREATE TABLE counters(name TEXT PRIMARY KEY,n INTEGER);
 PRAGMA user_version=1;")?;
    tx.execute("INSERT INTO policy VALUES(?)", [limit])?;
    for mut n in old {
        write(&tx, &mut n)?;
    }
    if tx.table_exists(None, "notes")? {
        tx.execute_batch("DROP TABLE notes;")?
    }
    tx.commit()?;
    Ok(())
}
pub fn count(db: &Connection, name: &str, n: i64) {
    if env::var_os("CRUMBS_NO_STATS").is_none() {
        let _ = db.execute(
            "INSERT INTO counters VALUES(?,?) ON CONFLICT(name) DO UPDATE SET n=n+excluded.n",
            params![name, n],
        );
    }
}
pub fn get(db: &Connection, id: i64) -> Result<Note> {
    Ok(serde_json::from_str(
        &db.query_row("SELECT data FROM entries WHERE id=?", [id], |r| {
            r.get::<_, String>(0)
        })
        .context("Unknown ID")?,
    )?)
}
fn write(tx: &Transaction, n: &mut Note) -> Result<()> {
    n.validate()?;
    if n.id == 0 {
        tx.execute("INSERT INTO entries DEFAULT VALUES", [])?;
        n.id = tx.last_insert_rowid();
    }
    tx.execute("INSERT INTO entries VALUES(?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET identity=excluded.identity,category=excluded.category,expires=excluded.expires,locked=excluded.locked,data=excluded.data",params![n.id,n.key()?,n.group(),n.expires,n.protected,serde_json::to_string(n)?])?;
    tx.execute("DELETE FROM search WHERE rowid=?", [n.id])?;
    tx.execute(
        "INSERT INTO search(rowid,body,paths,labels) VALUES(?,?,?,?)",
        params![
            n.id,
            n.body,
            n.sources.keys().cloned().collect::<Vec<_>>().join(" "),
            format!("{} {} {} {} {}", n.task, n.tag, n.query, n.subject, n.link)
        ],
    )?;
    Ok(())
}
pub fn cleanup(tx: &Transaction, now: i64) -> Result<usize> {
    let n = tx.execute("DELETE FROM entries WHERE locked=0 AND expires<=?", [now])?;
    tx.execute(
        "DELETE FROM search WHERE rowid NOT IN (SELECT id FROM entries)",
        [],
    )?;
    tx.execute("DELETE FROM pages WHERE ts<?", [now - 86400])?;
    Ok(n)
}
pub fn insert(tx: &Transaction, n: &mut Note, now: i64) -> Result<bool> {
    if let Some(id) = tx
        .query_row("SELECT id FROM entries WHERE identity=?", [n.key()?], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
    {
        *n = get(tx, id)?;
        count(tx, "duplicates", 1);
        return Ok(false);
    }
    n.id = 0;
    n.version = 1;
    write(tx, n)?;
    let cap: i64 = tx.query_row("SELECT cap FROM policy", [], |r| r.get(0))?;
    tx.execute("DELETE FROM entries WHERE id IN (SELECT id FROM entries WHERE category=? AND locked=0 ORDER BY id DESC LIMIT -1 OFFSET ?)",params![n.group(),cap])?;
    cleanup(tx, now)?;
    count(tx, "saved", 1);
    Ok(true)
}
pub fn change(db: &mut Connection, mut n: Note, version: i64, allow_lock: bool) -> Result<()> {
    let tx = immediate(db)?;
    let old = get(&tx, n.id)?;
    ensure!(
        old.version == version,
        "Changed by another client. Re-read before editing"
    );
    ensure!(allow_lock || !old.protected, "Protected entry");
    tx.execute(
        "INSERT INTO revisions VALUES(?,?,?)",
        params![old.id, version, serde_json::to_string(&old)?],
    )?;
    n.version = version + 1;
    write(&tx, &mut n)?;
    tx.commit()?;
    println!("Updated #{} v{}", n.id, n.version);
    Ok(())
}
pub fn list(db: &Connection, terms: &str) -> Result<Vec<Note>> {
    let words = terms
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .take(16)
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut st = db.prepare(
        "WITH scores AS (SELECT rowid,rank FROM search WHERE search MATCH ?)
 SELECT data FROM entries LEFT JOIN scores ON entries.id=scores.rowid
 ORDER BY scores.rank IS NULL,scores.rank,id DESC",
    )?;
    let rows = st.query_map([if words.is_empty() { "\"\"" } else { &words }], |r| {
        r.get::<_, String>(0)
    })?;
    rows.map(|v| Ok(serde_json::from_str(&v?)?)).collect()
}

pub fn transfer(
    db: &mut Connection,
    a: &[String],
    scope: &str,
    common: &Path,
    kind: &str,
    apply: bool,
    now: i64,
) -> Result<()> {
    use std::io::Write;
    let legacy_scope = if kind == "git" {
        common.to_owned()
    } else {
        common.join(".agent-notes-nongit")
    };
    let hash = blake3::hash(legacy_scope.as_os_str().as_encoded_bytes());
    let rows: Vec<Note> = match a[0].as_str() {
        "export" => {
            let mut opts = fs::OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(&a[1])?;
            let notes = list(db, "")?;
            serde_json::to_writer(
                &mut file,
                &json!({"schema":1,"scope":scope,"records":notes}),
            )?;
            file.flush()?;
            println!("Exported {}", notes.len());
            return Ok(());
        }
        "import" => {
            let p = Path::new(&a[1]);
            ensure!(
                p.is_file() && p.metadata()?.len() <= 128 * 1024 * 1024,
                "Expected JSON export under 128 MiB"
            );
            let mut v: Value = serde_json::from_slice(&fs::read(p)?)?;
            ensure!(
                v["schema"] == 1 && v["scope"] == scope,
                "Incompatible schema or project"
            );
            serde_json::from_value(v["records"].take())?
        }
        _ => {
            let dir = env::var_os("CRUMBS_LEGACY_DIR")
                .map(PathBuf::from)
                .unwrap_or(
                    dirs::data_local_dir()
                        .context("Unknown data location")?
                        .join("agent-notes"),
                );
            let file = dir.join(format!("{hash}.sqlite"));
            ensure!(
                file.is_file() && !file.is_symlink(),
                "No legacy database for this project"
            );
            let old =
                Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            old.execute_batch("PRAGMA trusted_schema=OFF;")?;
            legacy(&old)?
        }
    };
    ensure!(rows.len() <= 30000, "Too many records");
    let tx = immediate(db)?;
    let mut added = 0;
    let mut skipped = 0;
    for mut n in rows {
        n.validate()?;
        if n.expires <= now && !n.protected {
            skipped += 1;
            continue;
        }
        if tx
            .prepare("SELECT 1 FROM entries WHERE identity=?")?
            .exists([n.key()?])?
        {
            skipped += 1;
            continue;
        }
        n.id = 0;
        n.version = 1;
        write(&tx, &mut n)?;
        added += 1;
    }
    ensure!(!tx.prepare("SELECT 1 FROM entries WHERE locked=0 GROUP BY category HAVING count(*)>(SELECT cap FROM policy)")?.exists([])?,"Would exceed shared limit. Raise it explicitly first");
    if apply {
        tx.commit()?
    }
    println!(
        "{} {added}, skipped {skipped}",
        if apply {
            "Imported"
        } else {
            "Dry run, would import"
        }
    );
    Ok(())
}
