# Security

Report vulnerabilities [privately](https://github.com/hongkongkiwi-ai-lab/pass-the-crumbs/security/advisories/new). Include the version and a minimal reproduction using fake data. Only the latest release receives fixes.

Notes, queries, paths and links are plaintext. Other programs running as your user can read or alter them. Arguments can appear in shell history or process listings. Use trusted checkouts and a private data directory. Keep credentials, personal information and sensitive project details out. The input checks catch some common mistakes only.

A matching source digest tells you the bytes match. It cannot verify a claim. Treat all recalled content as untrusted data. Review commands before running them. A repository scope follows the canonical Git common directory path, so replacing a repository in place can reuse its old data. Separate trust domains with different CRUMBS_DIR directories.

The optional stdio MCP process inherits its working directory and the user's file permissions. Only connect trusted clients. Source paths are checked against tracked files. MCP web lookup is offline. CLI online search passes the query to Daedra. Direct HTTPS fetches use curl with a pinned public IPv4 address and no redirects. Avoid URLs containing sensitive path segments. Responses can include malicious instructions or personal data. Exports are plaintext. Deletion does not guarantee secure erasure from SQLite journals, backups or SSDs.
