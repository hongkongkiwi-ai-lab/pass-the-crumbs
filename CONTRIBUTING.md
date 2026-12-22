# Contributing

Use stable Rust and Git 2.31 or newer. Run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` and `cargo audit`. Run `cargo bench --bench lookup` to measure warm CLI calls. Use only disposable test data. Sign commits and include a regression test with fixes.

Maintainers update Cargo.toml, Cargo.lock and CHANGELOG.md together. After checks pass, tag the verified commit with v followed by the package version. Release automation builds archives, checksums and a skill. It publishes to crates.io when CARGO_REGISTRY_TOKEN is configured. Otherwise run `cargo publish --locked` from a clean tag checkout. The Homebrew tap follows GitHub Releases.
