"""Check that user-facing Swift string literals exist in the string catalog.

SwiftUI looks up literals passed to localizable initializers (Text("..."),
Button("..."), String(localized: "...") and similar) in Localizable.xcstrings.
A literal that is missing from the catalog shows in English in every language,
so this check fails for it. Interpolations are compared by position only:
`\\(count)` in code matches `%lld`, `%@` or a positional specifier in the key.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCES = [ROOT / "macos/Quantloadly/Sources", ROOT / "macos/Quantloadly/DaemonSources"]
CATALOG = ROOT / "macos/Quantloadly/Resources/Localizable.xcstrings"

# Calls whose first string literal argument is a LocalizedStringKey or
# LocalizedStringResource.
LOCALIZED_CALLS = (
    r"String\(localized:\s*",
    r"LocalizedStringKey\(",
    r"LocalizedStringResource\(",
    r"(?<![\w.])Text\(",
    r"(?<![\w.])Button\(",
    r"(?<![\w.])Label\(",
    r"(?<![\w.])Toggle\(",
    r"(?<![\w.])Picker\(",
    r"(?<![\w.])Section\(",
    r"(?<![\w.])Menu\(",
    r"(?<![\w.])TextField\(",
    r"(?<![\w.])SecureField\(",
    r"(?<![\w.])Stepper\(",
    r"(?<![\w.])LabeledContent\(",
    r"(?<![\w.])GroupBox\(",
    r"(?<![\w.])DisclosureGroup\(",
    r"\.help\(",
    r"\.navigationTitle\(",
    r"\.accessibilityLabel\(",
    r"\.accessibilityHint\(",
    r"\.accessibilityValue\(",
    r"\.alert\(",
    r"\.confirmationDialog\(",
    r"(?<![\w.])ProgressView\(",
    r"(?<![\w.])Link\(",
    r"NSLocalizedString\(",
    # Project components that look their text up at render time.
    r"QLSettingsSection\(",
    r"QLDisclosureRow\(",
    r"footer:\s*",
)
# Project components and properties that show a String as is. A literal here
# is never translated, so it must be wrapped in String(localized:).
VERBATIM_CALLS = (
    r"QLSpecBadge\(",
    r"QLKeycap\(",
    r"QLSettingsRow\(",
    r"addButton\(withTitle:\s*",
    r"sectionSubheader\(",
    r"(?<![\w.])(?:title|subtitle|message|checkLabel|inactiveLabel|detail):\s*",
    r"(?:errorBanner|authError|feedback|agentFeedback|deviceDiscoveryError|informativeText|messageText)\s*=\s*",
)
VERBATIM = re.compile("(?:" + "|".join(VERBATIM_CALLS) + r")")
CALL = re.compile("(?:" + "|".join(LOCALIZED_CALLS) + r")")
# Proper names, identifiers and examples that read the same in every language.
SAME_IN_EVERY_LANGUAGE = {
    "Anisette",
    "Bundle ID",
    "name@example.com",
    "http://127.0.0.1:6969",
    "pairing.mobiledevicepairing",
}
SPECIFIER = re.compile(r"%(?:\d+\$)?(?:lld|ld|d|@|lf|f|u|llu|lu)")


def read_literal(text: str, start: int) -> tuple[str, int]:
    """Reads the Swift string literal at `text[start] == '"'`.

    Returns its contents with each interpolation replaced by NUL, and the
    index after the closing quote. Interpolations may nest parentheses and
    string literals.
    """
    out = []
    index = start + 1
    while index < len(text):
        char = text[index]
        if char == '"':
            return "".join(out), index + 1
        if char == "\\" and index + 1 < len(text):
            following = text[index + 1]
            if following == "(":
                depth, index = 1, index + 2
                while index < len(text) and depth:
                    if text[index] == '"':
                        _, index = read_literal(text, index)
                        continue
                    depth += {"(": 1, ")": -1}.get(text[index], 0)
                    index += 1
                out.append("\u0000")
                continue
            out.append({"n": "\n", "t": "\t", '"': '"', "\\": "\\"}.get(following, following))
            index += 2
            continue
        out.append(char)
        index += 1
    raise ValueError("unterminated string literal")


def normalize_key(key: str) -> str:
    return SPECIFIER.sub("\u0000", key.replace("%%", "%"))


def first_argument_literals(text: str, start: int) -> list[str]:
    """Collects the string literals of the argument expression at `start`.

    Only literals at the top level of the expression count: both branches of
    `flag ? "A" : "B"` and the parts of `"A" + "B"` (joined into one key).
    Literals inside nested calls are left to their own checks.
    """
    found: list[str] = []
    depth, index, joining = 0, start, False
    while index < len(text):
        char = text[index]
        if char == '"' and text.startswith('"""', index):
            return found  # Multi-line literals are not used for UI text.
        if char == '"':
            literal, index = read_literal(text, index)
            if depth == 0:
                if joining and found:
                    found[-1] += literal
                else:
                    found.append(literal)
            joining = False
            continue
        if char in "([{":
            depth += 1
        elif char in ")]}":
            if depth == 0:
                break
            depth -= 1
        elif depth == 0 and char == ",":
            break
        elif depth == 0 and char == "\n":
            following = text[index + 1 :].lstrip()
            if not following or following[0] not in "+?:":
                break
        elif depth == 0 and char == "+":
            joining = True
        elif depth == 0 and not char.isspace():
            joining = False
        index += 1
    return found


def line_of(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


def without_comments(text: str) -> str:
    return re.sub(r"^\s*//.*$", "", text, flags=re.MULTILINE)


def literals(path: Path):
    text = without_comments(path.read_text(encoding="utf-8"))
    for match in CALL.finditer(text):
        for literal in first_argument_literals(text, match.end()):
            yield line_of(text, match.start()), literal


def verbatim_literals(path: Path):
    text = without_comments(path.read_text(encoding="utf-8"))
    for match in VERBATIM.finditer(text):
        for literal in first_argument_literals(text, match.end()):
            if re.search(r"[A-Za-z]{2}", literal) and literal not in SAME_IN_EVERY_LANGUAGE:
                yield line_of(text, match.start()), literal


def check(sources: list[Path], catalog: dict) -> list[str]:
    files = sorted(path for root in sources for path in root.rglob("*.swift"))
    keys = {normalize_key(key) for key in catalog["strings"]}
    missing = []
    for path in files:
        for number, literal in literals(path):
            text = literal
            # Symbols, numbers and empty strings need no translation.
            if not re.search(r"[A-Za-z]{2}", text) or text in SAME_IN_EVERY_LANGUAGE:
                continue
            if text not in keys:
                shown = literal.replace("\u0000", "\\(…)")
                missing.append(f"{path.relative_to(ROOT)}:{number}: {shown}")
    for path in files:
        for number, literal in verbatim_literals(path):
            shown = literal.replace("\u0000", "\\(…)")
            missing.append(f"{path.relative_to(ROOT)}:{number}: shown untranslated: {shown}")
    return missing


if __name__ == "__main__":
    data = json.loads(CATALOG.read_text(encoding="utf-8"))
    problems = check(SOURCES, data)
    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} user-facing literals are missing from the catalog", file=sys.stderr)
        sys.exit(1)
    print("OK: every localizable Swift literal is in the catalog")
