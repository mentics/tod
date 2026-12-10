#!/usr/bin/env python3
"""Register the current manager or its specifically named live worker."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess


def has_owner(path, owner):
    marker = "Shepherd owner: " + owner
    with path.open() as transcript:
        for index, line in enumerate(transcript):
            if index == 25:
                break
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                continue
            if record.get("type") != "user":
                continue
            content = record.get("message", {}).get("content", "")
            elements = content if isinstance(content, list) else [{"text": content}]
            for part in elements:
                if not isinstance(part, dict):
                    continue
                if marker in str(part.get("text", "")).splitlines():
                    return True
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root")
    parser.add_argument("--role", choices=("manager", "cli", "ui"), required=True)
    parser.add_argument("--owner")
    args = parser.parse_args()
    session = os.environ.get("CLAUDE_CODE_SESSION_ID", "")
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", session):
        parser.error("the current Claude session ID is unavailable")
    config = Path(os.environ.get("CLAUDE_CONFIG_DIR", Path.home() / ".claude")).expanduser()
    parents = list((config / "projects").glob(f"*/{session}.jsonl"))
    if len(parents) != 1:
        parser.error("could not identify the current manager transcript")
    parent = parents[0]
    if args.role == "manager":
        path = parent
        owner = args.owner or f"manager-{session}"
    else:
        if not args.owner:
            parser.error("the manager must supply the worker's ledger owner")
        owner = args.owner
        matching = [path for path in (parent.with_suffix("") / "subagents").glob("agent-*.jsonl")
                    if has_owner(path, owner)]
        if not matching:
            parser.error("could not identify the transcript for this worker's owner")
        path = max(matching, key=lambda candidate: candidate.stat().st_mtime_ns)
    subprocess.run(
        ["tod-cli", "--data-root", args.root, "improve", "session", "register", "--kind", "shepherd",
         "--path", str(path), "--role", args.role, "--owner", owner],
        check=True,
    )


if __name__ == "__main__":
    main()
