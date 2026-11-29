"""Archive a built wttrim executable and emit a sha256sum-compatible checksum."""

import argparse
import hashlib
from pathlib import Path
import tarfile
import tomllib
import zipfile


def package(binary, target, output):
    root = Path(__file__).resolve().parents[1]
    version = tomllib.loads((root / "crates/wttrim-cli/Cargo.toml").read_text())["package"]["version"]
    windows = "windows" in target
    if binary.name != ("wttrim.exe" if windows else "wttrim"):
        raise ValueError("binary name does not match target platform")
    output.mkdir(parents=True, exist_ok=True)
    archive = output / (f"wttrim-{version}-{target}" + (".zip" if windows else ".tar.gz"))
    files = [binary, root / "README.md"]
    if windows:
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
            for file in files:
                bundle.write(file, file.name)
    else:
        with tarfile.open(archive, "w:gz") as bundle:
            for file in files:
                bundle.add(file, arcname=file.name)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_name(archive.name + ".sha256").write_text(f"{digest}  {archive.name}\n")
    print(archive)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("target")
    parser.add_argument("--out", type=Path, default=Path("target/dist"))
    args = parser.parse_args()
    package(args.binary.resolve(strict=True), args.target, args.out)
