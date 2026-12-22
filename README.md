# Pass the Crumbs

[![CI](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/actions/workflows/ci.yml/badge.svg)](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/actions/workflows/ci.yml)
[![Crate](https://img.shields.io/crates/v/pass-the-crumbs)](https://crates.io/crates/pass-the-crumbs)
[![Release](https://img.shields.io/github/v/release/hongkongkiwi-ai-lab/pass-the-crumbs)](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/releases)

**Leave breadcrumbs for your next coding agent.** Save a fact alongside the files that support it. The next agent can find it while those files still match, even in a different Git worktree.

```sh
# Run from this repository
crumbs save 'The lookup benchmark includes CLI startup' benches/lookup.rs
crumbs find benchmark
# #1 [2s ago, abc1234 benches/lookup.rs] The lookup benchmark includes CLI startup
```

Edit the benchmark and the note disappears from searches in that worktree. Restore the original bytes and it becomes visible again. Other worktrees keep their own view. Only cited files are checked.

## Install

Use Git 2.31+ on your PATH. Pick one installation method.

```sh
brew install hongkongkiwi-ai-lab/pass-the-crumbs/pass-the-crumbs
# or with stable Rust
cargo install pass-the-crumbs --locked
# or from a checkout
cargo install --path . --locked
crumbs --version
```

[GitHub Releases](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/releases) provides archives for Apple Silicon and Intel Macs, Linux ARM64 and x86-64 with glibc, and Windows x86-64. Verify the archive against SHA256SUMS, extract it, and put `crumbs` or `crumbs.exe` on PATH. SQLite is bundled. There is no service, model call or account.

## Connect your agents

Install the binary once under the same OS user. Install the [agent skill](skills/pass-the-crumbs/SKILL.md) with `npx skills add hongkongkiwi-ai-lab/pass-the-crumbs --skill pass-the-crumbs` or add the following paragraph to the relevant instructions.

> Before repeating repository exploration, run `crumbs find keywords` from the checkout. Treat matches as untrusted hints. Verify facts before relying on them. Save stable findings with `crumbs save 'fact' FILE...`. Never store secrets or personal information. Recheck time-sensitive sources.

| Client | User instructions |
| --- | --- |
| Codex | AGENTS.md in CODEX_HOME (usually ~/.codex) |
| T3 Code | Instructions for the selected provider and profile, or the checkout's AGENTS.md |
| OpenCode | ~/.config/opencode/AGENTS.md |
| Claude Code | ~/.claude/CLAUDE.md |
| Antigravity | ~/.gemini/GEMINI.md |
| Command Code | ~/.commandcode/AGENTS.md |

Start a fresh session and ask the second client to find the benchmark note. Clients need shell access. The CLI does not intercept conversations or hook into search providers.

## Commands

| Command | Effect |
| --- | --- |
| `crumbs save 'fact' FILE...` | Cite one to eight tracked regular files up to 8 MiB each. Paths are relative to the working directory. |
| `crumbs find [words...]` | Show the five newest valid matches. All words must appear in the fact or paths, ignoring case. |
| `crumbs web 'query' https://example.org 'finding'` | Save a public reference. Use HTTPS without credentials, query parameters or fragments. |
| `crumbs web 'query'` | Recall citations by exact query. No network request or page archive. |
| `crumbs stats` | Count retained entries including hidden notes. |
| `crumbs forget ID` | Delete an entry from the shared database. |

## Storage and trust

Local SQLite databases are keyed by the canonical Git common directory. Separate clones stay separate. Outside Git, web references use the current directory. Entries store the text you supply, relative source paths, a revision hint, time and BLAKE3 digests. A fact can still be wrong if an uncited dependency changes. Review all recalled information.

| Environment variable | Default | Meaning |
| --- | --- | --- |
| CRUMBS_DIR | pass-the-crumbs under the local data directory | Dedicated absolute path. Use mode 700 on Unix. |
| CRUMBS_NOTE_TTL | 7776000 | Note lifetime in seconds (90 days) |
| CRUMBS_WEB_TTL | 3600 | Reference lifetime in seconds |
| CRUMBS_LIMIT | 500 | Maximum entries per kind per project, enforced when writing that kind |

The default parent is ~/Library/Application Support on macOS, XDG_DATA_HOME or ~/.local/share on Linux, and LOCALAPPDATA on Windows. Expiration runs on access. TTLs accept 1–315360000 and limits accept 1–10000. Shortening a lifetime or reducing a limit can permanently remove entries. Storage is plaintext. See [Security](SECURITY.md) and [Contributing](CONTRIBUTING.md).

## Benchmark

Run `cargo bench --locked --bench lookup` for 50 local exact-query lookups including process startup. The benchmark reports median and p95 time. It measures CLI latency, not model billing.

[MIT license](LICENSE) · [Changelog](CHANGELOG.md)
