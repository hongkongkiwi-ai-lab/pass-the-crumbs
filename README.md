# Pass the Crumbs

[![CI](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/actions/workflows/ci.yml/badge.svg)](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/actions/workflows/ci.yml)
[![Crate](https://img.shields.io/crates/v/pass-the-crumbs)](https://crates.io/crates/pass-the-crumbs)
[![Release](https://img.shields.io/github/v/release/hongkongkiwi-ai-lab/pass-the-crumbs)](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/releases)

**Leave breadcrumbs for your next coding agent.** Save a fact alongside the files that support it. The next agent can find it while those files still match, even in a different Git worktree.

```sh
# Run from this repository
crumbs save 'The lookup benchmark includes CLI startup' benches/lookup.rs
crumbs find benchmark
# #1 v1 [fact cli current 2s ago, abc1234 benches/lookup.rs] The lookup benchmark includes CLI startup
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

[GitHub Releases](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/releases) provides archives for Apple Silicon and Intel Macs, Linux ARM64 and x86-64 with glibc, and Windows x86-64. Verify the archive against SHA256SUMS, extract it, and put `crumbs` or `crumbs.exe` on PATH. SQLite is bundled. The core CLI needs no service, model call or account.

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
| `crumbs find [words...]` | Show five current previews ranked by FTS5 BM25 with substring fallback. All words must appear in the fact or paths, ignoring case. |
| `crumbs web 'query' https://example.org 'finding'` | Save a public reference. Use HTTPS without credentials, query parameters or fragments. |
| `crumbs web 'query'` | Recall citations by exact query. No network request. |
| `crumbs stats` | Count retained entries including hidden notes. |
| `crumbs forget ID` | Delete an entry from the shared database. |

## Hand work to another agent

```sh
crumbs handoff save --task APP-42 --summary "Investigating a flaky test" \
  --completed "Reproduced with two workers" --failed "A larger timeout hid the race" \
  --next "Check fixture cleanup" tests/cli.rs
crumbs resume APP-42
crumbs resume --id 7 --json
```

Handoffs and hypotheses are local to a worktree by default. Explicit pickup by ID reports changes to the worktree, HEAD or cited sources. The dirty flag records the checkout at save time. Use `--task` with an existing Beads ID to link work. Keep assignment and claims in Beads.

## Retrieval and revision history

```sh
crumbs save --type command --agent codex --key check --tag rust --evidence "CI workflow" --confidence verified 'Run cargo test --locked' .github/workflows/ci.yml
crumbs find cargo --limit 3 --offset 0 --json --max-bytes 1200
crumbs show 1 2 --json
crumbs stale
crumbs history 1
crumbs replace 1 1 'Revised fact' Cargo.toml
crumbs restore 1 2 1
crumbs protect 1
crumbs unprotect 1
```

Only run mutation examples with your own IDs. Replace requires the current version. Restore takes the current version followed by the historical version. Both append a revision. Exact duplicates preserve the original ID, author and lifetime. Distinct texts with the same explicit key are marked as competing claims, even if one belongs to another worktree. Protection prevents replacement, deletion, expiry and quota eviction until explicitly removed. It does not bypass source validation. Anyone with database access can remove it.

Use `--full` for complete results or explicit inspection of stale text. Retrieval pages default to five entries, with up to 100 per page. An insufficient byte budget for the first hit returns an error. Use `--` before positional data starting with flags. Use CRUMBS_AGENT and CRUMBS_SESSION for self-reported labels.

| Type | Lifetime |
| --- | --- |
| fact, command | 90 days by default |
| decision, architecture | Until invalidated or evicted |
| failure, discovery | 30 days |
| handoff | 7 days |
| hypothesis | 24 hours |
| web, citation | 1 hour by default |

## Public research

- `crumbs web search 'rust sqlite'` is offline. Add `--online` to invoke [Daedra](https://github.com/dirmacs/daedra) on a cache miss. Install it separately with `cargo install daedra --locked`. The query goes to external search providers. Daedra has its own configuration and cache.
- `crumbs web --type citation 'query' https://example.org 'Title'` keeps a title separate from researched findings. `crumbs web sources example` lists matching references.
- `crumbs web fetch https://docs.rs/` uses curl to retrieve public UTF-8 text or JSON. Use `crumbs web refresh ID` to revalidate an existing reference's URL. This checks the page, without changing the age or meaning of a finding.
- The page cache keeps up to 64 responses, each at most 1 MiB. It honors max-age up to a day and uses ETag or Last-Modified for revalidation. Private, no-store, Set-Cookie and Vary responses bypass storage. Redirects, proxies, custom ports, IP literals and hosts without public IPv4 are unsupported. This is a conservative subset of HTTP caching. No browsing history or browser cookies are read.

## Optional MCP

Start `crumbs mcp` over stdio from the intended checkout. Configure one process per checkout and verify its working directory. It exposes `crumbs_find`, `crumbs_show`, `crumbs_save`, `crumbs_handoff`, `crumbs_resume` and offline `crumbs_web`. Destructive commands and live retrieval remain CLI-only.

```json
{"mcpServers":{"crumbs":{"command":"crumbs","args":["mcp"],"env":{"CRUMBS_AGENT":"example-client"}}}}
```

## Upgrade and maintenance

Back up databases and stop older writers before upgrading. Opening a v0.1 database migrates it transactionally to schema 1, retaining IDs and assigning original default expirations. Older clients cannot read the new tables. Keep the backup for rollback.

- `crumbs migrate` previews importing the original agent-notes prototype for the current project. Set CRUMBS_LEGACY_DIR for a custom source. Add `--apply` to import.
- `crumbs export snapshot.json` creates a new plaintext snapshot of current records. It omits revision history, counters and fetched pages. `crumbs import snapshot.json` checks the scope and previews a merge. Add `--apply` to commit. Imports skip expired or duplicate entries and assign new IDs. Use a full SQLite backup to preserve history.
- `crumbs gc` removes expired entries and old page bodies. `crumbs doctor` checks the database and Git. `crumbs stats --json` reports counters, including previews returned across different author labels. Bytes omitted from bodies are not token or credit savings. Set CRUMBS_NO_STATS=1 to disable counters.
- Use a local disk. WAL is the default. Set CRUMBS_JOURNAL=delete before first use to initialize a rollback journal instead. Quotas apply separately to facts, handoffs and references. Protected records and revision history can increase disk usage.

## Storage and trust

Local SQLite databases are keyed by the canonical Git common directory. Separate clones stay separate. Outside Git, web references use the current directory. Entries store the text you supply, relative source paths, a revision hint, time and BLAKE3 digests. A fact can still be wrong if an uncited dependency changes. Review all recalled information.

| Environment variable | Default | Meaning |
| --- | --- | --- |
| CRUMBS_DIR | pass-the-crumbs under the local data directory | Dedicated absolute path. Use mode 700 on Unix. |
| CRUMBS_NOTE_TTL | 7776000 | Note lifetime in seconds (90 days) |
| CRUMBS_WEB_TTL | 3600 | Reference lifetime in seconds |
| CRUMBS_LIMIT | 500 | Initial quota per category per project. Use `crumbs policy N` to change it explicitly |

The default parent is ~/Library/Application Support on macOS, XDG_DATA_HOME or ~/.local/share on Linux, and LOCALAPPDATA on Windows. Expiry is fixed when saved. Searches hide expired entries. Cleanup runs on save or explicit garbage collection. TTLs accept 1–315360000 and limits accept 1–10000. Reducing the shared cap can evict older unprotected entries on the next write. Storage is plaintext. See [Security](SECURITY.md) and [Contributing](CONTRIBUTING.md).

## Benchmark

Run `cargo bench --locked --bench lookup` for 50 local exact-query lookups including process startup. The benchmark reports median and p95 time. It measures CLI latency, not model billing.

[MIT license](LICENSE) · [Changelog](CHANGELOG.md)
