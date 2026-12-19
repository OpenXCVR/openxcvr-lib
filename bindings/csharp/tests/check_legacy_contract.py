#!/usr/bin/env python3
"""Structural check for the C# legacy binding contract (Task 21).

The dotnet SDK is not installed on this host, so this script does not execute
the xUnit suite and is not a runtime result. CI (`dotnet test` on
bindings/csharp/tests/OpenXcvr.Transceivers.Tests) owns runtime verification.

It checks Decoder.cs and the xUnit sources for:

* both SFF-8472 aggregate inputs rejected below 128 bytes, before PadPage
* the exact CMIS rejection detail/reason for BOTH rejected revisions — the
  `unsupported_revision` sentence for a known major 3/4/5 with an unsupported
  minor and the `unknown_major_revision` sentence otherwise — each with
  uppercase hex
* no leaked "fboss test corpus" sentence
* removal of the obsolete sub-128 success references
* the new xUnit matrix (both rejection sentences, hex-letter major, admitted
  revisions, and each of a0h/a2h at 0, 1, 127, 128, 255, 256, with 128..255
  compared to an explicit zero-padded 256-byte buffer)
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
DECODER = ROOT / "bindings" / "csharp" / "Decoder.cs"
TEST_DIR = ROOT / "bindings" / "csharp" / "tests" / "OpenXcvr.Transceivers.Tests"
CSHARP_ROOT = ROOT / "bindings" / "csharp"

DETAIL_PREFIX = "Lower memory byte 1 = {hexByte}; "
DETAIL_UNSUPPORTED = "unsupported CMIS revision."
DETAIL_UNKNOWN_MAJOR = "unrecognized CMIS major revision (CMIS 5.3 § 8.2.1)."
REASON_UNSUPPORTED = "unsupported_revision"
REASON_UNKNOWN_MAJOR = "unknown_major_revision"
KNOWN_MAJOR_GUARD = (
    "var knownMajor = cmisMajor == 3 || cmisMajor == 4 || cmisMajor == 5;"
)
LENGTHS = (0, 1, 127, 128, 255, 256)
PAGES = ("a0h", "a2h")
OBSOLETE_NAMES = (
    "python-ref-sff8472-shorta0h-fulla2h.json",
    "python-ref-sff8472-emptya0h.json",
)
OBSOLETE_METHODS = (
    "ShortA0hDecodesOkAndMatchesPython",
    "A0hLengthZeroAnd300MatchPython",
)


class ContractError(Exception):
    pass


def fail(message: str) -> None:
    raise ContractError(message)


def read(path: Path) -> str:
    if not path.is_file():
        fail(f"missing {path.relative_to(ROOT)}")
    return path.read_text(encoding="utf-8")


def normalize_section_sign(text: str) -> str:
    return text.replace("\\u00A7", "§").replace("\\u00a7", "§")


def collapse_csharp_strings(region: str) -> str:
    region = normalize_section_sign(region)
    parts = re.findall(r'\$?"((?:\\.|[^"\\])*)"', region)
    return "".join(parts)


def method_source(src: str, name: str) -> str:
    match = re.search(
        rf"^[ \t]*(?:public |internal |private |protected ).*\b{re.escape(name)}\s*\(",
        src,
        re.MULTILINE,
    )
    if match is None:
        fail(f"method {name} not found")
    brace = src.find("{", match.end())
    if brace < 0:
        fail(f"method {name} has no body")
    depth = 0
    for index in range(brace, len(src)):
        char = src[index]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return src[match.start() : index + 1]
    fail(f"method {name} is unclosed")
    return ""


def inline_data_by_method(src: str) -> dict[str, set[tuple[str, int]]]:
    current: str | None = None
    pending: list[tuple[str, int]] = []
    found: dict[str, set[tuple[str, int]]] = {}
    for line in src.splitlines():
        data = re.search(r'InlineData\(\s*"(a0h|a2h)"\s*,\s*(\d+)\s*\)', line)
        if data:
            pending.append((data.group(1), int(data.group(2))))
            continue
        method = re.search(r"public void (\w+)\s*\(", line)
        if method and pending:
            current = method.group(1)
            found.setdefault(current, set()).update(pending)
            pending = []
    if pending:
        fail(f"InlineData not attached to a method: {pending}")
    return found


def check_decoder(src: str) -> None:
    if "fboss test corpus" in src:
        fail("Decoder.cs still contains the leaked corpus sentence")
    if "defines major revisions" in src:
        fail("Decoder.cs still contains the old major-revision sentence")
    if "no minimum size" in src:
        fail("Decoder.cs still documents SFF-8472 as having no minimum size")

    if KNOWN_MAJOR_GUARD not in src:
        fail("knownMajor is no longer the major-3/4/5 gate")

    # The CMIS rejection detail is one shared prefix plus a knownMajor
    # ternary: known major with an unsupported minor vs unrecognized major.
    detail_region = re.search(
        r'\["detail"\]\s*=(?P<body>.*?)\["reason"\]\s*=', src, re.DOTALL
    )
    if detail_region is None:
        fail("CMIS rejection detail assignment not found")
    detail_body = detail_region.group("body")
    collapsed = collapse_csharp_strings(detail_body)
    shared = DETAIL_PREFIX + DETAIL_UNSUPPORTED + DETAIL_UNKNOWN_MAJOR
    if collapsed != shared:
        fail(
            f"CMIS rejection detail literals are {collapsed!r}, not the shared prefix "
            "plus the unsupported-minor and unknown-major sentences"
        )
    if f'(knownMajor ? "{DETAIL_UNSUPPORTED}"' not in normalize_section_sign(detail_body):
        fail(
            "CMIS rejection detail no longer selects the unsupported-minor sentence "
            "on knownMajor"
        )
    if f': "{DETAIL_UNKNOWN_MAJOR}")' not in normalize_section_sign(detail_body):
        fail(
            "CMIS rejection detail no longer selects the unknown-major sentence "
            "as the knownMajor fallback"
        )

    reason_region = re.search(r'\["reason"\]\s*=(?P<body>[^\n]*)', src)
    if reason_region is None:
        fail("CMIS rejection reason assignment not found")
    reason_body = reason_region.group("body")
    if (
        f'knownMajor ? "{REASON_UNSUPPORTED}" : "{REASON_UNKNOWN_MAJOR}"'
        not in reason_body
    ):
        fail(
            "CMIS rejection reason no longer branches on knownMajor between "
            f"{REASON_UNSUPPORTED} and {REASON_UNKNOWN_MAJOR}"
        )
    if ": {hexByte}" not in reason_body:
        fail("CMIS rejection reason no longer appends the uppercase hex byte")

    if 'var hexByte = $"0x{cmisByte:X2}";' not in src:
        fail("rejected hex byte is not uppercase two-digit 0x{cmisByte:X2}")
    if '["decode_status"] = "rejected"' not in src:
        fail("CMIS rejection path no longer sets decode_status rejected")

    decode = method_source(src, "DecodeSff8472")
    pad = method_source(src, "PadPage")
    if "128" in pad:
        fail("PadPage itself grew a 128-byte floor; the floor belongs in DecodeSff8472")

    for page in PAGES:
        guard = f"if ({page}.Length < 128)"
        message = f"{page} must be at least 128 bytes, got"
        guard_at = decode.find(guard)
        if guard_at < 0:
            fail(f"DecodeSff8472 is missing `{guard}`")
        pad_at = decode.find(f"PadPage({page},")
        if pad_at < 0:
            fail(f"DecodeSff8472 no longer pads {page}")
        if guard_at > pad_at:
            fail(f"{page} length guard runs after PadPage")
        window = decode[guard_at:pad_at]
        if "throw new ArgumentException" not in window or message not in window:
            fail(f"{page} guard does not throw ArgumentException with the existing length message")

    null_a0 = decode.find("a0h is null")
    null_a2 = decode.find("a2h is null")
    len_a0 = decode.find("a0h.Length < 128")
    if not (0 <= null_a0 < null_a2 < len_a0):
        fail("null checks must stay ahead of the SFF-8472 length guards")


def check_obsolete(test_text: str) -> None:
    for name in OBSOLETE_NAMES:
        path = TEST_DIR / name
        if path.exists():
            fail(f"obsolete success reference still present: {name}")
        if name in test_text:
            fail(f"obsolete success reference still named: {name}")
    for name in OBSOLETE_METHODS:
        if name in test_text:
            fail(f"obsolete success test still present: {name}")
    if "InlineData(0," in test_text or 'InlineData(0,' in test_text:
        fail("Sff8472PaddingTests still expects a zero-length success")
    padding = read(TEST_DIR / "Sff8472PaddingTests.cs")
    if "python-ref-sff8472-a0h300.json" not in padding:
        fail("300-byte Python reference control was dropped")
    if "A0h300BytesMatchesPython" not in padding:
        fail("300-byte decode control was dropped")
    if "PadPageKeepsCallerBytesAbove128ThroughGeneratedDecode" not in padding:
        fail("upper-byte PadPage control was dropped")
    kept = TEST_DIR / "python-ref-sff8472-a0h300.json"
    if not kept.is_file():
        fail("300-byte Python reference JSON is missing")
    if "no 128-byte floor" in test_text:
        fail("tests still describe a missing 128-byte floor")


def check_matrix(test_text: str) -> None:
    legacy = read(TEST_DIR / "LegacyContractTests.cs")
    normalized = normalize_section_sign(legacy)
    if DETAIL_UNKNOWN_MAJOR not in normalized:
        fail("xUnit sources do not assert the exact CMIS unknown-major detail sentence")
    if DETAIL_UNSUPPORTED not in normalized:
        fail("xUnit sources do not assert the exact CMIS unsupported-minor detail sentence")
    if f"{REASON_UNKNOWN_MAJOR}:" not in legacy:
        fail(f"xUnit sources do not assert {REASON_UNKNOWN_MAJOR}")
    if f"{REASON_UNSUPPORTED}:" not in legacy:
        fail(f"xUnit sources do not assert {REASON_UNSUPPORTED}")

    unknown_major = method_source(legacy, "UnknownMajorReportsExactDetail")
    if f'Assert.Equal($"{REASON_UNKNOWN_MAJOR}: {{hex}}", rejection["reason"])' not in unknown_major:
        fail("unknown-major test no longer asserts the unknown_major_revision reason")
    if f'Assert.Equal($"{REASON_UNSUPPORTED}: {{hex}}", rejection["reason"])' in unknown_major:
        fail("unknown-major test also expects unsupported_revision")

    unsupported = method_source(legacy, "UnsupportedMinorReportsUnsupportedRevision")
    if f'Assert.Equal($"{REASON_UNSUPPORTED}: {{hex}}", rejection["reason"])' not in unsupported:
        fail("unsupported-minor test no longer asserts the unsupported_revision reason")
    if f"{DETAIL_UNSUPPORTED}" not in normalize_section_sign(unsupported):
        fail("unsupported-minor test no longer asserts the unsupported-minor detail sentence")
    if 'Assert.Equal("rejected", tree["decode_status"])' not in unsupported:
        fail("unsupported-minor test no longer requires decode_status rejected")
    if "Assert.False(tree.ContainsKey(\"lanes\"))" not in unsupported:
        fail("unsupported-minor test no longer requires the rejection to carry no lanes")
    if "0xAA" not in legacy or "0xFE" not in legacy:
        fail("xUnit sources do not cover a hex-letter major (0xAA and 0xFE)")
    for token in ("0x30", "0x40", "0x50", '"ok"', '"rejected"'):
        if token not in legacy:
            fail(f"xUnit sources are missing valid-revision control token {token}")
    admitted = method_source(legacy, "AdmittedMajorIsNotRejected")
    if '"ok"' not in admitted or "cmis_revision" not in admitted:
        fail("admitted-major control does not require decode_status ok and cmis_revision")
    if '"rejected"' in admitted:
        fail("admitted-major control still expects rejection")

    owned = inline_data_by_method(legacy)
    have = {pair for pairs in owned.values() for pair in pairs}
    expected = {(page, length) for page in PAGES for length in LENGTHS}
    missing = expected - have
    if missing:
        fail(f"xUnit SFF-8472 matrix is missing {sorted(missing)}")

    def owner(pair: tuple[str, int]) -> str:
        names = [name for name, pairs in owned.items() if pair in pairs]
        if len(names) != 1:
            fail(f"{pair} is not owned by exactly one test method: {names}")
        return names[0]

    short_name = owner(("a0h", 0))
    pad_name = owner(("a0h", 128))
    full_name = owner(("a0h", 256))
    for page in PAGES:
        if owner((page, 0)) != short_name or owner((page, 1)) != short_name or owner((page, 127)) != short_name:
            fail(f"{page} sub-128 lengths are not in the rejection test")
        if owner((page, 128)) != pad_name or owner((page, 255)) != pad_name:
            fail(f"{page} 128/255 lengths are not in the zero-pad comparison")
        if owner((page, 256)) != full_name:
            fail(f"{page} 256-byte length is not in the existing-handling test")

    short_body = method_source(legacy, short_name)
    if "Assert.Throws<ArgumentException>" not in short_body:
        fail("sub-128 test does not throw ArgumentException")
    if "must be at least 128 bytes, got" not in short_body:
        fail("sub-128 test does not assert the per-input length message")

    pad_body = method_source(legacy, pad_name)
    if "ExplicitZeroPad" not in pad_body or "Array.Copy" not in legacy:
        fail("128..255 test does not build an explicit zero-padded 256-byte buffer")
    if "new byte[256]" not in legacy:
        fail("explicit pad is not a 256-byte buffer")
    if "AssertTreesEqual" not in pad_body and "DeepCompare" not in pad_body:
        fail("128..255 test does not compare the padded decode to the explicit buffer")
    if 'Assert.Equal("ok"' not in pad_body:
        fail("128..255 test does not require a successful decode")

    full_body = method_source(legacy, full_name)
    if 'Assert.Equal("ok"' not in full_body or "Assert.Same" not in full_body:
        fail("256-byte test does not keep the existing pass-through handling")

    if "fboss-cmis-anomalous-qsfpdd-400g-cr8.json" in test_text:
        fail("contract tests depend on the anomalous golden")


def check_corpus_absent() -> None:
    leaks: list[str] = []
    for path in CSHARP_ROOT.rglob("*"):
        if not path.is_file():
            continue
        if path.suffix not in {".cs", ".py", ".json", ".md"}:
            continue
        # The checker names the forbidden sentence in this file's docstring.
        if path.resolve() == Path(__file__).resolve():
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        if "fboss test corpus" in text:
            leaks.append(str(path.relative_to(ROOT)))
    if leaks:
        fail("leaked corpus sentence still in: " + ", ".join(leaks))


def main() -> int:
    try:
        decoder = read(DECODER)
        check_decoder(decoder)
        test_parts = []
        for path in sorted(TEST_DIR.rglob("*")):
            if path.is_file() and path.suffix in {".cs", ".py", ".json"}:
                test_parts.append(path.read_text(encoding="utf-8"))
        test_text = "\n".join(test_parts)
        check_obsolete(test_text)
        check_matrix(test_text)
        check_corpus_absent()
    except ContractError as exc:
        print(f"check_legacy_contract: FAIL: {exc}", file=sys.stderr)
        return 1
    print(
        "check_legacy_contract: ok "
        "(structural only; CI dotnet test owns xUnit runtime verification)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
