"""Measure an idle release TUI. Requires psutil; on Windows also pywinpty."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import threading
import time

import psutil


def measure(binary):
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as cleanup:
        repo = Path(tmp) / "wttrim-benchmark"
        subprocess.run(["git", "init", "-q", repo], check=True)
        job = cleanup.enter_context(subprocess.Popen(
            [sys.executable, "-c", "import sys; sys.stdin.read()"], cwd=repo, stdin=subprocess.PIPE
        ))
        cleanup.callback(job.terminate)
        args = [str(binary), "--repo", str(repo)]
        if os.name == "nt":
            from winpty import PtyProcess
            start = time.monotonic()
            terminal = PtyProcess.spawn(args, dimensions=(30, 120))
            cleanup.callback(terminal.close, force=True)
            pid = terminal.pid
            read = lambda: terminal.read(65536).encode()
            quit_tui = lambda: terminal.write("q")
        else:
            import fcntl
            import pty
            import struct
            import termios
            start = time.monotonic()
            pid, fd = pty.fork()
            if not pid:
                os.execv(binary, args)
            cleanup.callback(os.waitpid, pid, 0)
            cleanup.callback(os.close, fd)
            fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))
            read = lambda: os.read(fd, 65536)
            quit_tui = lambda: os.write(fd, b"q")

        ready = threading.Event()

        def drain():
            tail = b""
            try:
                while chunk := read():
                    tail = (tail + chunk)[-131072:]
                    if b"wttrim-benchmark" in tail:
                        ready.set()
            except (EOFError, OSError):
                pass

        threading.Thread(target=drain, daemon=True).start()
        if not ready.wait(15):
            raise RuntimeError("checkout did not appear in the TUI")
        startup_ms = (time.monotonic() - start) * 1000
        proc = psutil.Process(pid)
        count = len(psutil.pids())
        proc.cpu_percent()
        rss = []
        for _ in range(10):
            time.sleep(1)
            rss.append(proc.memory_info().rss)
        cpu = proc.cpu_percent()
        quit_tui()
        return dict(os=platform.platform(), arch=platform.machine(), visible_processes=count,
                    first_worktree_ms=round(startup_ms, 1), idle_cpu_percent=cpu,
                    max_sampled_rss_bytes=max(rss), binary_bytes=binary.stat().st_size,
                    idle_window_s=10, process_refresh_s=2)


if __name__ == "__main__":
    print(json.dumps(measure(Path(sys.argv[1]).resolve(strict=True)), indent=2))
