"""Collect the release graph and shipped license texts from Cargo's locked sources."""
import json
from pathlib import Path
import subprocess

target = "aarch64-apple-darwin"


def cargo(*args):
    return subprocess.check_output(["cargo", *args, "--locked", "--offline"], text=True)


def notices():
    graph = cargo("tree", "-p", "quantloadlyd", "--target", target, "--edges", "normal",
                  "--prefix", "none", "--format", "{p}")
    used = {tuple(line.split()[:2]) for line in graph.splitlines()}
    packages = json.loads(cargo("metadata", "--filter-platform", target, "--format-version", "1"))["packages"]
    texts = {}
    lines = ["Quantloadly — third-party notices", ""]
    for pkg in sorted(packages, key=lambda entry: (entry["name"], entry["version"])):
        name, version = pkg["name"], pkg["version"]
        if not pkg["source"] or (name, "v" + version) not in used:
            continue
        root = Path(pkg["manifest_path"]).parent
        label = f"{name} {version}"
        lines.extend([label + " — " + (pkg["license"] or "see source"),
                      f"https://static.crates.io/crates/{name}/{name}-{version}.crate"])
        files = {f for f in root.iterdir() if f.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "LICENCE", "COPYRIGHT"))}
        if pkg["license_file"]:
            files.add(root / pkg["license_file"])
        for file in sorted(files):
            if file.is_symlink() or not file.is_file() or not file.resolve().is_relative_to(root.resolve()):
                continue
            text = file.read_text(encoding="utf-8", errors="replace").strip()
            if text:
                texts.setdefault(text, []).append(label + " / " + file.name)
        lines.append("")
    if not texts:
        raise RuntimeError("Empty dependency license inventory")
    for text, sources in texts.items():
        lines.extend(["=" * 72, *sources, "", text, ""])
    return "\n".join(lines)


if __name__ == "__main__":
    print(notices())
