"""Writes the workspace's version (the root Cargo.toml) into this package's pyproject.toml, as its
own version and as the exact `rustgis` version it depends on, so a build always matches the
`rustgis` wheels built from the same commit. Cargo's pre-release forms become PEP 440's, as
maturin writes them for `rustgis` (0.2.0-rc.1 becomes 0.2.0rc1)."""

import re
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
PRE = {"alpha": "a", "beta": "b", "rc": "rc"}


def pep440(version: str) -> str:
    m = re.fullmatch(r"(\d+\.\d+\.\d+)(?:-(alpha|beta|rc)\.?(\d+))?", version)
    if not m:
        sys.exit(f"stamp.py: workspace version {version!r} has no PEP 440 form this script knows")
    release, pre, n = m.groups()
    return release + (f"{PRE[pre]}{n}" if pre else "")


def main() -> None:
    cargo = tomllib.loads((HERE.parents[2] / "Cargo.toml").read_text(encoding="utf-8"))
    version = pep440(cargo["workspace"]["package"]["version"])
    path = HERE / "pyproject.toml"
    text = path.read_text(encoding="utf-8")
    for pattern, new in ((r'(?m)^version = "[^"]*"$', f'version = "{version}"'),
                         (r'"rustgis==[^"]*"', f'"rustgis=={version}"')):
        text, count = re.subn(pattern, new, text)
        if count != 1:
            sys.exit(f"stamp.py: expected one match of {pattern} in {path}, found {count}")
    path.write_text(text, encoding="utf-8")
    print(f"rustgis-mcp {version}, depending on rustgis=={version}")


if __name__ == "__main__":
    main()
