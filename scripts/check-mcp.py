"""Exercise the six MCP tools over stdio using only disposable local data."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as scratch:
    binary = Path(sys.argv[1]).resolve()
    repo = Path(scratch) / "project"
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    (repo / "example").write_text("fixture", encoding="utf-8")
    subprocess.run(["git", "add", "example"], cwd=repo, check=True)
    proc = subprocess.Popen(
        [binary, "mcp"], cwd=repo, text=True,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        env=dict(os.environ, CRUMBS_DIR=str(Path(scratch) / "data")),
    )

    def request(number, method, params):
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if number:
            msg["id"] = number
        print(json.dumps(msg), file=proc.stdin, flush=True)
        if number:
            result = json.loads(proc.stdout.readline())
            assert result["id"] == number, result
            return result["result"]

    try:
        request(1, "initialize", dict(protocolVersion="2025-06-18",
                capabilities={}, clientInfo=dict(name="check", version="1")))
        request(None, "notifications/initialized", {})
        tools = request(2, "tools/list", {})["tools"]
        assert len(tools) == 6
        cases = [
            ("save", dict(fact="verified", files=["example"]), "id"),
            ("find", dict(query="verified"), "verified"),
            ("show", dict(id=1), "verified"),
            ("handoff", dict(task="demo", summary="progress", next="test"), "id"),
            ("resume", dict(task="demo"), "progress"),
            ("web", dict(query="offline"), "[]"),
        ]
        for i, (name, args, expected) in enumerate(cases, 3):
            result = request(i, "tools/call", dict(name="crumbs_" + name, arguments=args))
            assert not result.get("isError") and expected in result["content"][0]["text"], result
    finally:
        proc.stdin.close()
        proc.wait(timeout=5)
