"""Check that every daemon error code has localized text in the app."""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def rust_codes(source: str) -> list[str]:
    body = source[source.index("pub enum ErrorCode {") :]
    body = body[: body.index("}")]
    names = re.findall(r"^\s+([A-Z][A-Za-z0-9]+),", body, re.MULTILINE)
    return [re.sub(r"(?<!^)(?=[A-Z])", "_", name).upper() for name in names]


def swift_codes(source: str) -> set[str]:
    return set(re.findall(r'^\s+"([A-Z_]+)":', source, re.MULTILINE))


if __name__ == "__main__":
    rust = rust_codes((ROOT / "crates/ql-types/src/lib.rs").read_text(encoding="utf-8"))
    swift = swift_codes(
        (ROOT / "macos/Quantloadly/Sources/IPCClient/QLErrorText.swift").read_text(encoding="utf-8")
    )
    missing = [code for code in rust if code not in swift]
    unknown = sorted(swift - set(rust))
    if missing or unknown:
        print(f"Missing in QLErrorText: {missing}; unknown to the daemon: {unknown}")
        sys.exit(1)
    print(f"OK: {len(rust)} error codes have localized text")
