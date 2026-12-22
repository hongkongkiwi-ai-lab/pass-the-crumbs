check:
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked
    cargo audit

bench:
    cargo bench --locked --bench lookup
