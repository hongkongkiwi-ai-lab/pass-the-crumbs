# Changelog

## [0.2.0] - 2026-12-22

- Preserve stable IDs and expiry across clients. Batch Git tracking checks and release the database read before file validation.
- Add typed facts, protected notes, revision checks, restore, conflict labels and worktree handoffs.
- Rank compact results with FTS5, paginate and inspect details with JSON and byte budgets.
- Add schema migration, local snapshots, usage statistics, diagnostics and six stdio MCP tools.
- Separate citations from findings and add optional Daedra search and conditional HTTPS fetches.

Back up existing databases before opening them. Schema 1 replaces the original notes table.

## [0.1.0] - 2026-12-22

- Share source-backed notes between linked Git worktrees.
- Hide entries when cited files change or disappear.
- Recall short-lived public references by exact query.
- Configure local storage, entry limits and expiration.
- Include a reusable coding agent skill.
