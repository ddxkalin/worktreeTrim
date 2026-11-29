"""Bundle a built desktop executable for its native operating system."""

import argparse
import plistlib
import shutil
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("--out", type=Path, default=root / "target/dist")
args = parser.parse_args()
binary = args.binary.resolve(strict=True)
args.out.mkdir(parents=True, exist_ok=True)
version = tomllib.loads((root / "crates/wttrim-desktop/Cargo.toml").read_text())["package"]["version"]
if sys.platform == "darwin":
    bundle = args.out / "worktreeTrim.app"
    contents = bundle / "Contents"
    (contents / "MacOS").mkdir(parents=True, exist_ok=True)
    # Replace the executable atomically, including when an older copy is open.
    with tempfile.TemporaryDirectory(dir=contents) as staging:
        copy = Path(staging) / "worktreeTrim"
        shutil.copy2(binary, copy)
        copy.replace(contents / "MacOS/worktreeTrim")
    (contents / "Resources").mkdir(exist_ok=True)
    shutil.copy2(root / "assets/icon/worktreetrim.icns", contents / "Resources/worktreeTrim.icns")
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleExecutable": "worktreeTrim",
        "CFBundleIconFile": "worktreeTrim",
        "CFBundleIdentifier": "dev.worktreetrim.monitor",
        "CFBundleName": "worktreeTrim",
        "CFBundlePackageType": "APPL",
        "CFBundleVersion": version,
        "CFBundleShortVersionString": version,
        "NSHighResolutionCapable": True,
    }))
elif sys.platform == "win32":
    bundle = args.out / f"wttrim-desktop-{version}-windows.zip"
    with ZipFile(bundle, "w", ZIP_DEFLATED) as archive:
        archive.write(binary, binary.name)
        archive.write(root / "README.md", "README.md")
else:
    bundle = args.out / f"wttrim-desktop-{version}-linux.tar.gz"
    with tarfile.open(bundle, "w:gz") as archive:
        archive.add(binary, binary.name)
        archive.add(root / "README.md", "README.md")
        archive.add(root / "assets/icon/worktreetrim-256.png", "worktreetrim.png")
        archive.add(root / "assets/linux/worktreetrim.desktop", "worktreetrim.desktop")
print(bundle)
