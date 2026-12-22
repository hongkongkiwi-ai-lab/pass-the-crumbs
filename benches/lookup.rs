use std::{process::Command, time::Instant};
fn main() {
    let d = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_crumbs"))
            .current_dir(d.path())
            .env("CRUMBS_DIR", d.path().join("notes"))
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        o.stdout
    };
    run(&[
        "web",
        "rust",
        "https://doc.rust-lang.org",
        "Rust documentation",
    ]);
    let mut us = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let out = run(&["web", "rust"]);
        us.push(t.elapsed().as_micros());
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("Rust documentation")
        );
    }
    us.sort();
    println!(
        "50 CLI reference lookups including startup: median {} µs, p95 {} µs",
        us[25], us[47]
    );
}
