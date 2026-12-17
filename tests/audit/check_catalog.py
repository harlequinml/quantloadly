"""Reject untranslated or empty Russian entries, including plural variants."""
import json
from pathlib import Path


def units(node):
    if "stringUnit" in node:
        yield node["stringUnit"]
    for value in node.values():
        if isinstance(value, dict):
            yield from units(value)


def check_catalog(strings):
    checked = 0
    for key, entry in strings.items():
        if not entry.get("shouldTranslate", True):
            continue
        translations = list(units(entry.get("localizations", {}).get("ru", {})))
        if not translations or any(
            item.get("state") != "translated" or not item.get("value", "").strip()
            for item in translations
        ):
            raise ValueError(f"Missing Russian translation for {key!r}")
        checked += 1
    if not checked:
        raise ValueError("No translatable strings in catalog")
    return checked


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[2]
    catalog = root / "macos/Quantloadly/Resources/Localizable.xcstrings"
    count = check_catalog(json.loads(catalog.read_text(encoding="utf-8"))["strings"])
    print(f"OK: {count} Russian catalog entries")
