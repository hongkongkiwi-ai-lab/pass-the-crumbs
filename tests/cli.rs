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
        .next()
        .unwrap()
        .unwrap()
        .path();
    rusqlite::Connection::open(file)
        .unwrap()
        .execute("UPDATE notes SET ts = ts - 3601", [])
        .unwrap();
    assert!(ok(&r, &["web", "rust"]).contains("No current"));
}
