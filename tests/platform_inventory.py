"""Run with Python 3 and a built wttrim executable. Requires Git on PATH."""

import ctypes
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile
from contextlib import ExitStack


LISTENER = """
import socket, time
with socket.socket() as server:
    server.bind(('127.0.0.1', 0))
    server.listen()
    print(server.getsockname()[1], flush=True)
    time.sleep(60)
"""

# A Windows venv python.exe launches a second interpreter. Spawn the base
# interpreter for these stdlib-only listeners so Popen.pid owns the socket.
LISTENER_PYTHON = getattr(sys, "_base_executable", sys.executable)

def check(binary):
    elevated = (
        ctypes.windll.shell32.IsUserAnAdmin() if os.name == "nt" else os.geteuid() == 0
    )
    if elevated:
        raise RuntimeError("Run the inventory fixture as a non-elevated user")
    print(f"{platform.platform()} / {platform.machine()} / non-elevated", flush=True)
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as children:
        base = Path(tmp).resolve()
        main, linked, idle = (base / name for name in ("main", "linked tree", "idle"))
        subprocess.run(["git", "init", "-q", main], check=True)
        git = ["git", "-C", main, "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid"]
        subprocess.run([*git, "commit", "--allow-empty", "-qm", "fixture"], check=True)
        for path in (linked, idle):
            subprocess.run([*git, "worktree", "add", "-q", "--detach", path], check=True)

        pids = {}
        ports = {}
        for cwd in (main, linked, base):
            child = children.enter_context(subprocess.Popen(
                [LISTENER_PYTHON, "-c", LISTENER], cwd=cwd, stdout=subprocess.PIPE
            ))
            children.callback(child.terminate)
            port = int(child.stdout.readline())
            pids[cwd] = child.pid
            ports[cwd] = port
            print(f"Listener {child.pid} in {cwd.name} ready on port {port}")

        text = subprocess.check_output([binary, "list", "--repo", linked], encoding="utf-8")
        print(text)
        groups = {}
        for line in text.splitlines():
            if line.startswith('"'):
                path, count = line.rsplit('" — ', 1)
                # wttrim prints Debug paths. Our fixture uses plain components,
                # but Windows escapes its backslash separators.
                current = Path(path[1:].replace("\\\\", "\\"))
                groups[current] = []
                assert count.endswith(" observed")
            elif line.startswith("  "):
                groups[current].append(int(line.split()[0]))
        assert set(groups) == {main, linked, idle}, groups
        assert groups[main] == [pids[main]], groups
        assert groups[linked] == [pids[linked]], groups
        assert not groups[idle], groups
        for cwd, port in ports.items():
            match = subprocess.check_output([binary, "port", str(port), "--repo", linked], encoding="utf-8")
            if cwd == base:
                assert "No visible listener" in match, match
            else:
                assert f"pid={pids[cwd]} " in match and "worktree=" in match, match
        assert re.search(r"^Unknown ownership \(working directory unavailable\): \d+$", text, re.M)


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve(strict=True))
