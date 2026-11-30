"""PTY test: cancel, then partially execute a frozen stop preview. Windows needs pywinpty."""

from contextlib import ExitStack
import os
from pathlib import Path
import queue
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time

from platform_inventory import LISTENER, LISTENER_PYTHON


def start_terminal(binary, main, cleanup):
    args = [str(binary), "--repo", str(main)]
    if os.name == "nt":
        import ctypes
        from winpty import PtyProcess

        if ctypes.windll.shell32.IsUserAnAdmin():
            raise RuntimeError("Run the stop fixture from a non-elevated terminal")
        terminal = PtyProcess.spawn(args, dimensions=(40, 160))
        cleanup.callback(terminal.close, force=True)
        read = lambda: terminal.read(65536).encode()
        write = terminal.write
        resize = terminal.setwinsize
    else:
        import fcntl
        import pty
        import struct
        import termios

        pid, fd = pty.fork()
        if not pid:
            os.execv(binary, args)
        cleanup.callback(os.waitpid, pid, 0)
        cleanup.callback(os.close, fd)
        def resize(height, width):
            fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))

        resize(40, 160)
        read = lambda: os.read(fd, 65536)
        write = lambda text: os.write(fd, text.encode())

    chunks = queue.Queue()

    def drain():
        try:
            while True:
                data = read()
                if data:
                    chunks.put(data)
                elif os.name != "nt":
                    break
        except (OSError, EOFError):
            pass
        finally:
            chunks.put(None)

    threading.Thread(target=drain, daemon=True).start()
    return write, chunks, resize


def screen_until(chunks, expected):
    deadline = time.monotonic() + 8
    output = b""
    while time.monotonic() < deadline:
        try:
            chunk = chunks.get(timeout=max(0, deadline - time.monotonic()))
        except queue.Empty:
            break
        if chunk is None:
            break
        output += chunk
        # Ratatui can move the cursor instead of writing spaces.
        plain = re.sub(rb"\x1b\[[0-9;?]*[a-zA-Z]", b"", output).replace(b" ", b"")
        if expected in plain:
            return plain.decode("utf-8", errors="replace")
    raise AssertionError((expected, output[-800:]))


def check(binary):
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as cleanup:
        base = Path(tmp).resolve()
        main, other = base / "a-main", base / "b-other"
        subprocess.run(["git", "init", "-q", main], check=True)
        git = ["git", "-C", main, "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid"]
        subprocess.run([*git, "commit", "--allow-empty", "-qm", "fixture"], check=True)
        subprocess.run([*git, "worktree", "add", "-q", "--detach", other], check=True)
        listeners = []
        for cwd in (main, main, other):
            proc = cleanup.enter_context(subprocess.Popen(
                [LISTENER_PYTHON, "-c", LISTENER], cwd=cwd, stdout=subprocess.PIPE
            ))
            cleanup.callback(proc.terminate)
            listeners.append((proc, int(proc.stdout.readline())))

        write, chunks, resize = start_terminal(binary, main, cleanup)
        screen_until(chunks, b"a-main")
        write("\r s")  # Monitor must ignore mark and stop.
        screen_until(chunks, b"Monitorisread-only.")
        assert all(proc.poll() is None for proc, _ in listeners)
        write("t js")  # enter Trim, mark first, select second; preview marks only
        screen_until(chunks, b"Reviewstoptargets")
        write("n")
        screen_until(chunks, b"Reviewclosed.Nostopsent.")
        for proc, port in listeners:
            assert proc.poll() is None
            socket.create_connection(("127.0.0.1", port), 1).close()
        write(" s")  # include second listener in the frozen plan
        screen_until(chunks, b"Reviewstoptargets")
        # Sibling rows are sorted by PID; Windows PIDs need not increase
        # with launch order.
        (remaining, _), (departed, _) = sorted(listeners[:2], key=lambda pair: pair[0].pid)
        departed.terminate()
        departed.wait(timeout=3)
        write("y")
        result_screen = screen_until(chunks, b"skipped/failed")
        try:
            code = remaining.wait(timeout=3)
        except subprocess.TimeoutExpired as error:
            raise AssertionError(f"Live target {remaining.pid} remained; TUI: {result_screen}") from error
        assert code == 1 if os.name == "nt" else code < 0, code
        socket.create_connection(("127.0.0.1", listeners[2][1]), 1).close()
        write("\r")
        screen_until(chunks, b"Stopreviewcompleted.")
        resize(24, 76)
        write("1/does-not-match\r")
        screen_until(chunks, b"Noworktreesmatch")
        write("\x1b")
        screen_until(chunks, b"b-other")
        write(f"/:{listeners[2][1]}\r")
        screen_until(chunks, f"TCP:{listeners[2][1]}".encode())
        write("3\r")
        screen_until(chunks, b"MatchedCWDinsidecheckout")
        resize(40, 160)
        screen_until(chunks, b"CPUHISTORY")
        write("q")
        print("Monitor, narrow navigation, port jump, resize and reviewed stop isolation passed.")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve(strict=True))
