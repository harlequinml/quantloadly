"""Check that crate versions named in THIRD_PARTY_LICENSES.md match Cargo.lock."""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

if __name__ == "__main__":
    lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
    versions: dict[str, set[str]] = {}
    for name, version in re.findall(r'\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"', lock):
        versions.setdefault(name, set()).add(version)
    doc = (ROOT / "THIRD_PARTY_LICENSES.md").read_text(encoding="utf-8")
    named = re.findall(r"`([a-z0-9_-]+) ([0-9][^`]*)`", doc)
    stale = [f"{name} {version}" for name, version in named if version not in versions.get(name, set())]
    if stale:
        print("THIRD_PARTY_LICENSES.md names versions missing from Cargo.lock: " + ", ".join(stale))
        sys.exit(1)
    print(f"OK: {len(named)} documented crate versions match Cargo.lock")
