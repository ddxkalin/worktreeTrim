"""Validate a packaged x64 Windows candidate as a standard user (psutil, pywinpty)."""

import argparse
import ctypes
import hashlib
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import zipfile


def validate(archive):
    if os.name != "nt" or platform.machine().lower() not in {"amd64", "x86_64"}:
        raise SystemExit("Requires a native Windows x64 host.")
    if ctypes.windll.shell32.IsUserAnAdmin():
        raise SystemExit("Use a non-elevated Windows terminal.")
    checksum = archive.with_name(archive.name + ".sha256")
    expected, filename = checksum.read_text().strip().split(maxsplit=1)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digest != expected.lower() or filename != archive.name:
        raise SystemExit("Archive does not match its SHA-256 sidecar.")
    print(f"Archive: {archive.name}  SHA-256: {digest}", flush=True)
    root = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix="wttrim validation ") as tmp:
        binary = Path(tmp) / "wttrim.exe"
        with zipfile.ZipFile(archive) as package:
            binary.write_bytes(package.read("wttrim.exe"))
        subprocess.run([binary, "--version"], check=True)
        for script in ("tests/platform_inventory.py", "tests/stop_tui.py", "tools/measure_release.py"):
            print(f"\nRunning {script}", flush=True)
            subprocess.run([sys.executable, "-u", root / script, binary], check=True, timeout=120)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="Release ZIP, alongside its .sha256 file")
    validate(parser.parse_args().archive)
