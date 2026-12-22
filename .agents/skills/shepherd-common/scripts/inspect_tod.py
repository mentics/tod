#!/usr/bin/env python3
"""Send one command to the window of the tod that has <root> open, and print its reply.

Usage:
  python3 -I inspect_tod.py <root> CMD [key=value ...] [--json] [--hidden] [--timeout SECONDS]
  python3 -I inspect_tod.py <root> pid

CMD and its fields are the inspection socket's (`help` lists them), e.g.
  … tree target='#work-item-inspector' depth=6
  … click target='role:button "Resume"'
  … wait target='"Saved"' timeout_ms=8000
A field whose name ends in `:json` is sent as JSON (`value:json=true`); numbers and
true/false need nothing, except in `target`, `text`, `keys`, `name` and `id`, which are always text.

`tree` leaves out what does not show (closed menus, other pages) unless --hidden, and
prints the whole of the rest unless you give a `budget`.

tod must run with ZGX_INSPECT_SOCKET=1 (macOS and Linux). `pid` prints the process
serving <root>, for stopping it. Exits 1 on an error reply, 3 when no tod serves <root>.
"""
import json
import os
import re
import socket
import subprocess
import sys
import tempfile

TEXT = {"target", "to", "text", "keys", "name", "id", "window", "query", "action", "key"}


def fail(message, code=2):
    print(message, file=sys.stderr)
    sys.exit(code)


def socket_dirs():
    if named := os.environ.get("ZGX_INSPECT_DIR"):
        return [named]
    return [f"{base}/zgx-inspect-{os.getuid()}" for base in (tempfile.gettempdir(), "/tmp")]


def command_line(pid):
    out = subprocess.run(["ps", "-ww", "-o", "command=", "-p", str(pid)], capture_output=True, text=True)
    return out.stdout.strip()


def serving(root):
    """(pid, socket path) of every tod window whose --data-root is `root`."""
    found, others = {}, []
    want = os.path.realpath(os.path.expanduser(root))
    for directory in socket_dirs():
        try:
            names = os.listdir(directory)
        except FileNotFoundError:
            continue
        for name in names:
            if not (m := re.fullmatch(r"(\d+)\.sock", name)):
                continue
            pid = int(m.group(1))
            line = command_line(pid)
            if os.path.basename(line.split(" ")[0]) != "tod":
                continue  # Left by a process that was killed; its pid is free or reused.
            given = re.search(r"--data-root[ =](.+?)(?= --|$)", line)
            if given and os.path.realpath(given.group(1)) == want:
                found[pid] = os.path.join(directory, name)
            else:
                others.append(f"{pid}: {line}")
    return sorted(found.items()), others


def field(arg):
    if "=" not in arg:
        fail(f"`{arg}` is not key=value")
    key, value = arg.split("=", 1)
    if key.endswith(":json"):
        return key[: -len(":json")], json.loads(value)
    if key not in TEXT:
        if value in ("true", "false"):
            return key, value == "true"
        if re.fullmatch(r"-?\d+(\.\d+)?", value):
            return key, float(value) if "." in value else int(value)
    return key, value


def main():
    args, timeout, raw = sys.argv[1:], 90.0, False
    if "--timeout" in args:
        i = args.index("--timeout")
        timeout = float(args[i + 1])
        del args[i : i + 2]
    if "--json" in args:
        args.remove("--json")
        raw = True
    hidden = "--hidden" in args
    if hidden:
        args.remove("--hidden")
    if len(args) < 2:
        fail(__doc__)
    root, cmd, rest = args[0], args[1], args[2:]
    windows, others = serving(root)
    if not windows:
        seen = "".join(f"\n  {o}" for o in others)
        fail(f"no tod serves {root} with ZGX_INSPECT_SOCKET=1" + (f"; serving something else:{seen}" if seen else ""), 3)
    if len(windows) > 1:
        fail(f"more than one tod serves {root}: pids {', '.join(str(p) for p, _ in windows)}")
    pid, path = windows[0]
    if cmd == "pid":
        print(pid)
        return
    request = {"cmd": cmd, **dict(field(a) for a in rest)}
    if cmd == "tree":
        request.setdefault("budget", 5000)
    # An input command waits up to 60 s while the user has the window.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(timeout)
        s.connect(path)
        s.sendall((json.dumps(request) + "\n").encode())
        line = s.makefile(encoding="utf-8").readline()
    if not line:
        fail("tod closed the connection without a reply", 1)
    reply = json.loads(line)
    if raw:
        print(line.rstrip("\n"))
    elif reply["ok"]:
        text = reply["text"]
        if cmd == "tree" and not hidden:
            text = "\n".join(l for l in text.split("\n") if not re.search(r" \S+,\S+ \S+x\S+( \w+)* hidden\b", l))
        print(text)
    else:
        print(f"error: {reply['error']}")
    sys.exit(0 if reply["ok"] else 1)


main()
