"""Resource integration test. Requires a local Docker daemon and cached fixture image."""

from contextlib import ExitStack
from pathlib import Path
import os
import subprocess
import sys
import tempfile


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def main(binary):
    with tempfile.TemporaryDirectory() as temp, ExitStack() as cleanup:
        base = Path(temp).resolve()
        repo, linked, remote = (base / n for n in ("main", "linked tree", "origin.git"))
        run("git", "init", "--bare", "-q", remote)
        run("git", "init", "-qb", "main", repo)
        git = ["git", "-C", repo]
        (repo / ".gitignore").write_text("target/\n.env\n")
        run(*git, "add", ".gitignore")
        run(*git, "-c", "user.name=Fixture", "-c", "user.email=f@example.invalid", "commit", "-qm", "base")
        run(*git, "remote", "add", "origin", remote)
        run(*git, "push", "-qu", "origin", "main")
        run(*git, "worktree", "add", "-qb", "fixture", linked, "origin/main")
        cli = [binary, "--repo", repo]
        run(*cli, "changes", "--save")
        main_preview = subprocess.run([*cli, "remove", repo], capture_output=True, text=True)
        assert main_preview.returncode != 0 and "linked checkout" in main_preview.stderr, main_preview
        ids = []
        windows_engine = run("docker", "info", "--format", "{{.OSType}}") == "windows"
        workload = (["mcr.microsoft.com/windows/servercore:ltsc2025", "ping", "-t", "127.0.0.1"]
                    if windows_engine else ["redis:latest", "sleep", "240"])
        for path in (repo, linked):
            cid = run("docker", "run", "--pull=never", "-d",
                      *([] if windows_engine else ["--network=none"]),
                      "--label", f"com.docker.compose.project.working_dir={path}",
                      "--label", "com.docker.compose.service=cache",
                      *workload)
            ids.append(cid)
            cleanup.callback(subprocess.run, ["docker", "rm", "-f", "-v", cid], stdout=subprocess.DEVNULL)
        a, b = ids
        listed = run(*cli, "containers")
        for checkout, cid in zip((repo, linked), ids):
            # Rust debug output escapes Windows path separators.
            groups = listed.replace("\\\\", "\\").split("Worktree ")
            assert any(os.path.normcase(str(checkout)) in os.path.normcase(group.splitlines()[0]) and cid[:12] in group
                       for group in groups if group), listed
        assert "unavailable" not in listed, listed
        assert f"docker:{b}  new" in run(*cli, "changes")
        assert "Blocked: running container" in run(*cli, "remove", linked)
        run(*cli, "changes", "--save")

        def confirm(args, phrase):
            if os.name == "nt":
                from winpty import PtyProcess
                from concurrent.futures import ThreadPoolExecutor

                terminal = PtyProcess.spawn(list(map(str, [*cli, *args])))
                def interact():
                    output = ""
                    while "anything else cancels):" not in output:
                        output += terminal.read()
                    terminal.write(phrase + "\r")
                    try:
                        while terminal.isalive():
                            terminal.read()
                    except EOFError:
                        pass
                with ThreadPoolExecutor(1) as pool:
                    try:
                        pool.submit(interact).result(timeout=60)
                    finally:
                        terminal.close(force=True)
                return
            import pexpect
            child = pexpect.spawn(str(binary), list(map(str, ["--repo", repo, *args])), encoding="utf-8", timeout=45)
            child.expect_exact("anything else cancels): ")
            child.sendline(phrase)
            child.expect(pexpect.EOF)
            child.close()
            assert child.exitstatus == 0, child.before

        confirm(["containers", "--stop", b[:12]], "cancel")
        assert run("docker", "inspect", "-f", "{{.State.Running}}", b) == "true"
        confirm(["containers", "--stop", b[:12]], "stop " + b[:12])
        assert run("docker", "inspect", "-f", "{{.State.Running}}", b) == "false"
        assert run("docker", "inspect", "-f", "{{.State.Running}}", a) == "true"
        assert f"docker:{b}  no longer observed" in run(*cli, "changes")
        (linked / ".env").write_text("fixture")
        assert "ignored local data" in run(*cli, "remove", linked)
        (linked / ".env").unlink()
        (linked / "scratch").write_text("untracked fixture")
        assert "uncommitted or untracked" in run(*cli, "remove", linked)
        (linked / "scratch").unlink()
        (linked / "target").mkdir()
        (linked / "target/build").write_bytes(bytes(1400000))
        preview = run(*cli, "remove", linked)
        assert "Blocked:" not in preview and "1.3 MiB" in preview, preview
        confirm(["remove", linked, "--apply"], "cancel")
        assert linked.exists()
        confirm(["remove", linked, "--apply"], "remove " + str(linked))
        assert not linked.exists() and repo.exists()
        run(*git, "show-ref", "--verify", "refs/heads/fixture")
        print("Container attribution, memory, stop isolation, saved changes and guarded checkout removal passed.")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
