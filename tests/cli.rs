use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn run(p: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crumbs"))
        .current_dir(p)
        .env("CRUMBS_DIR", p.parent().unwrap().join("data"))
        .env("CRUMBS_LIMIT", "2")
        .env("CRUMBS_WEB_TTL", "3600")
        .env("CRUMBS_NOTE_TTL", "60")
        .args(args)
        .output()
        .unwrap()
}
fn ok(p: &Path, args: &[&str]) -> String {
    let o = run(p, args);
    assert!(o.status.success(), "{o:?}");
    String::from_utf8(o.stdout).unwrap()
}
fn git(p: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(p)
        .env("GIT_CONFIG_GLOBAL", p.join("empty-config"))
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    fs::create_dir(&r).unwrap();
    git(&r, &["init", "-q"]);
    fs::write(r.join("build plan"), "alpha").unwrap();
    git(&r, &["add", "build plan"]);
    git(&r, &["commit", "-qm", "fixture"]);
    d
}
#[test]
fn worktrees_recheck_sources() {
    let d = fixture();
    let r = d.path().join("repo");
    let other = d.path().join("linked");
    git(&r, &["worktree", "add", "--detach", "../linked"]);
    ok(&r, &["save", "Use cargo", "build plan"]);
    assert!(ok(&other, &["find", "CARGO"]).contains("Use cargo"));
    fs::write(other.join("build plan"), "bravo").unwrap();
    assert!(ok(&other, &["find"]).contains("No current"));
    assert!(ok(&r, &["find"]).contains("Use cargo"));
    fs::remove_file(r.join("build plan")).unwrap();
    assert!(ok(&r, &["find"]).contains("No current"));
}
#[test]
fn separate_repositories_and_eviction() {
    let d = fixture();
    let r = d.path().join("repo");
    let other = d.path().join("other");
    git(d.path(), &["clone", "-q", "repo", "other"]);
    for body in ["first", "second", "third"] {
        ok(&r, &["save", body, "build plan"]);
    }
    assert!(ok(&other, &["find"]).contains("No current"));
    assert!(!ok(&r, &["find"]).contains("first"));
    assert!(ok(&r, &["forget", "2"]).contains("Removed 1"));
    assert!(ok(&r, &["stats"]).starts_with("1 "));
}
#[test]
fn reject_unsafe_inputs() {
    let d = fixture();
    let r = d.path().join("repo");
    fs::write(r.join("local"), "x").unwrap();
    for arg in ["local", "../repo/.git/config", "missing"] {
        assert!(!run(&r, &["save", "fact", arg]).status.success());
    }
    for url in [
        "https://example.org/?key=x",
        "http://example.com",
        "https://user:pw@example.org",
        "https://localhost",
    ] {
        assert!(!run(&r, &["web", "q", url, "ref"]).status.success());
    }
    assert!(
        !run(&r, &["save", "password=demo", "build plan"])
            .status
            .success()
    );
}
#[test]
fn web_exact_and_expiring() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("scratch");
    fs::create_dir(&r).unwrap();
    ok(&r, &["web", "rust", "https://example.org", "guide"]);
    assert!(ok(&r, &["web", "rust"]).contains("guide"));
    assert!(ok(&r, &["web", "Rust"]).contains("No current"));
    let file = fs::read_dir(d.path().join("data"))
        .unwrap()
        .find(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "sqlite")
        })
        .unwrap()
        .unwrap()
        .path();
    rusqlite::Connection::open(file)
        .unwrap()
        .execute(
            "UPDATE entries SET expires = 0, data=json_set(data,'$.expires',0)",
            [],
        )
        .unwrap();
    assert!(ok(&r, &["web", "rust"]).contains("No current"));
}

#[test]
fn stable_ids_optimistic_versions_and_protection() {
    let d = fixture();
    let p = d.path().join("repo");
    for _ in 0..2 {
        assert_eq!(ok(&p, &["save", "verify", "build plan"]).trim(), "Saved #1");
    }
    ok(&p, &["replace", "1", "1", "revised", "build plan"]);
    assert!(
        !run(&p, &["replace", "1", "1", "clobber", "build plan"])
            .status
            .success()
    );
    assert!(ok(&p, &["history", "1"]).contains("verify"));
    ok(&p, &["restore", "1", "2", "1"]);
    assert!(ok(&p, &["show", "1"]).contains("verify"));
    ok(&p, &["protect", "1"]);
    assert!(ok(&p, &["forget", "1"]).contains("Removed 0"));
    ok(&p, &["unprotect", "1"]);
    assert!(ok(&p, &["forget", "1"]).contains("Removed 1"));
}
#[test]
fn exact_web_and_title_coexist() {
    let d = fixture();
    let p = d.path().join("repo");
    ok(&p, &["web", "rust", "https://example.org", "researched"]);
    ok(
        &p,
        &[
            "web",
            "--type",
            "citation",
            "rust",
            "https://example.org",
            "title",
        ],
    );
    let s = ok(&p, &["web", "rust"]);
    assert!(s.contains("title") && s.contains("researched"));
}
#[test]
fn isolation_and_handoff() {
    let d = fixture();
    let p = d.path().join("repo");
    let q = d.path().join("linked");
    git(&p, &["worktree", "add", "--detach", "../linked"]);
    ok(
        &p,
        &[
            "handoff",
            "save",
            "--task",
            "TASK-1",
            "--summary",
            "working",
            "--next",
            "verify",
            "build plan",
        ],
    );
    assert!(ok(&p, &["resume", "TASK-1"]).contains("verify"));
    assert!(ok(&q, &["resume", "TASK-1"]).contains("No current"));
    fs::write(q.join("build plan"), "drift").unwrap();
    let h = ok(&q, &["resume", "--id", "1"]);
    assert!(h.contains("other_tree=true") && h.contains("changed"));
}
#[test]
fn pagination_stale_and_budget() {
    let d = fixture();
    let p = d.path().join("repo");
    for s in ["one", "two"] {
        ok(&p, &["save", s, "build plan"]);
    }
    let result = ok(
        &p,
        &[
            "find",
            "--json",
            "--limit",
            "1",
            "--offset",
            "1",
            "--max-bytes",
            "300",
        ],
    );
    assert!(result.len() <= 300 && result.contains("one"));
    assert!(!run(&p, &["find", "--max-bytes", "10"]).status.success());
    fs::write(p.join("build plan"), "change").unwrap();
    assert!(ok(&p, &["stale"]).contains("changed"));
    assert!(!ok(&p, &["show", "1"]).contains("one"));
}
#[test]
fn different_ttls_and_concurrent_clients() {
    let d = fixture();
    let p = d.path().join("repo");
    ok(&p, &["policy", "20"]);
    ok(&p, &["save", "durable", "build plan"]);
    let writers: Vec<_> = (0..8)
        .map(|i| {
            let path = p.clone();
            std::thread::spawn(move || ok(&path, &["save", &format!("writer-{i}"), "build plan"]))
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let o = Command::new(env!("CARGO_BIN_EXE_crumbs"))
        .current_dir(&p)
        .env("CRUMBS_DIR", d.path().join("data"))
        .env("CRUMBS_NOTE_TTL", "1")
        .env("CRUMBS_LIMIT", "1")
        .args(["find", "durable"])
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(ok(&p, &["find", "durable"]).contains("durable"));
    assert!(ok(&p, &["stats"]).starts_with("9 "));
}
#[test]
fn export_import_preview_and_idempotence() {
    let d = fixture();
    let p = d.path().join("repo");
    ok(&p, &["save", "transfer", "build plan"]);
    ok(&p, &["export", "out.json"]);
    ok(&p, &["forget", "1"]);
    ok(&p, &["import", "out.json"]);
    assert!(ok(&p, &["stats"]).starts_with("0 "));
    for _ in 0..2 {
        ok(&p, &["import", "out.json", "--apply"]);
    }
    assert!(ok(&p, &["stats"]).starts_with("1 "));
    fs::write(p.join("out.json"), "{}").unwrap();
    assert!(!run(&p, &["import", "out.json", "--apply"]).status.success());
    assert!(ok(&p, &["find"]).contains("transfer"));
}
#[test]
fn legacy_migration_with_original_ids() {
    let d = fixture();
    let p = d.path().join("repo");
    let data = d.path().join("data");
    fs::create_dir(&data).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let hash = blake3::hash(
        p.join(".git")
            .canonicalize()
            .unwrap()
            .as_os_str()
            .as_encoded_bytes(),
    );
    let file = data.join(format!("git-{hash}.sqlite"));
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE notes(id INTEGER PRIMARY KEY,query TEXT,link TEXT,body TEXT,src TEXT,rev TEXT,ts INTEGER);
 INSERT INTO notes VALUES(37,'q','https://example.org','legacy','{}','',unixepoch())").unwrap();
    drop(db);
    assert!(ok(&p, &["web", "q"]).contains("#37"));
    assert!(ok(&p, &["show", "37"]).contains("legacy"));
}
#[test]
fn explicit_keys_flag_alternatives() {
    let d = fixture();
    let p = d.path().join("repo");
    for s in ["alpha", "beta"] {
        ok(&p, &["save", "--key", "build", s, "build plan"]);
    }
    let raw = ok(&p, &["find", "--key", "build", "--json"]);
    let entries: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["competing"], true);
}
#[test]
fn offline_by_default() {
    let d = fixture();
    let p = d.path().join("repo");
    assert!(ok(&p, &["web", "search", "local-only"]).contains("No current"));
    for u in [
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://example.org:1111/",
        "https://example.org/?token=x",
    ] {
        assert!(!run(&p, &["web", "fetch", u]).status.success());
    }
}

#[cfg(unix)]
#[test]
fn public_cache_reuses_fresh_pages_offline() {
    let d = fixture();
    let p = d.path().join("repo");
    ok(&p, &["doctor"]);
    let file = fs::read_dir(d.path().join("data"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "sqlite"))
        .unwrap();
    let db = rusqlite::Connection::open(file).unwrap();
    db.execute("INSERT INTO pages VALUES('https://example.org/','fixture','','',unixepoch()+300,unixepoch())",[]).unwrap();
    assert_eq!(
        ok(&p, &["web", "fetch", "https://example.org"]).trim(),
        "[cached] fixture"
    );
}

#[test]
fn cli_proxy_override_warns_redacted_on_stderr_only() {
    let d = fixture();
    let p = d.path().join("repo");
    let out = Command::new(env!("CARGO_BIN_EXE_crumbs"))
        .current_dir(&p)
        .env("CRUMBS_DIR", d.path().join("data"))
        .env("HTTPS_PROXY", "http://envuser:envsecret@env.proxy:3128")
        .env("NO_PROXY", "env.local")
        .args([
            "--proxy",
            "http://cliuser:clisecret@cli.proxy:8080",
            "--no-proxy",
            "cli.local",
            "doctor",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    // stdout must remain valid JSON with no warning text
    let _: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(!stdout.contains("warning:"));
    // stderr must contain redacted warnings and never leak credentials
    assert!(stderr.contains("warning: --proxy"));
    assert!(stderr.contains("warning: --no-proxy"));
    assert!(stderr.contains("***:***@cli.proxy:8080"));
    assert!(stderr.contains("***:***@env.proxy:3128"));
    assert!(!stderr.contains("clisecret"));
    assert!(!stderr.contains("envsecret"));
    assert!(!stderr.contains("cliuser"));
    assert!(!stderr.contains("envuser"));

    // No warning when only CLI flag is set and proxy env vars are absent
    let out_no_warn = Command::new(env!("CARGO_BIN_EXE_crumbs"))
        .current_dir(&p)
        .env("CRUMBS_DIR", d.path().join("data"))
        .env_remove("MCP_PROXY")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("SOCKS_PROXY")
        .env_remove("socks_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .args(["--proxy", "http://cli.proxy:8080", "doctor"])
        .output()
        .unwrap();
    assert!(out_no_warn.status.success());
    assert!(String::from_utf8(out_no_warn.stderr).unwrap().is_empty());
}
