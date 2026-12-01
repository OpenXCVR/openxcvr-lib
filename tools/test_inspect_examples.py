#!/usr/bin/env python3
"""Run the five inspect examples against three captures.

Each example is built once, outside the source tree, then run unchanged on
every stem. Identity is compared with the committed unified goldens, not with
another example. Supported names are checked against those goldens, the
generated support matrix, and the other languages.

Missing tools, the native library, json-c, or PHP's Composer autoload fail
the run. Nothing is skipped.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
CASES = (
    {
        "stem": "sff-8472/finisar-ftlx8571d3bcl-mup0wb0",
        "supported": "vendor_name",
        "unsupported": "clei",
    },
    {
        "stem": "sff-8636/finisar-ftlc9551repm-100g-sr4",
        "supported": "part_number",
        "unsupported": "clei",  # This QSFP capture does not advertise a CLEI code.
    },
    {
        "stem": "cmis/fboss-cmis-4-0-osfp-2x400g-dr4",
        "supported": "form_factor",
        "unsupported": None,
    },
)
LANGUAGES = ("rust", "python", "go", "c", "php")


class Failure(Exception):
    pass


def fail(message: str) -> None:
    raise Failure(message)


def run(cmd: list[str], *, cwd: Path | None = None, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(cmd, cwd=cwd, env=env, check=False, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def require_tool(name: str) -> str:
    path = shutil.which(name)
    if path is None:
        fail(f"required tool {name} is not on PATH")
    return path


def cargo_target() -> Path:
    cargo = require_tool("cargo")
    metadata = run([cargo, "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT)
    if metadata.returncode:
        fail("cargo metadata failed:\n" + metadata.stderr.decode())
    return Path(json.loads(metadata.stdout)["target_directory"])


def library_path(target: Path) -> Path:
    configured = os.environ.get("OPENXCVR_UNIFIED_LIBRARY")
    path = Path(configured).resolve() if configured else target / "release" / "libopenxcvr_unified.so"
    if not path.is_file():
        fail(
            f"unified library not found at {path}. "
            "Build it with: cargo build -p openxcvr-unified --release"
        )
    os.environ["OPENXCVR_UNIFIED_LIBRARY"] = str(path)
    return path


def build_rust(target: Path) -> Path:
    cargo = require_tool("cargo")
    binary = target / "release" / "examples" / "inspect"
    result = run([cargo, "build", "-p", "openxcvr", "--release", "--example", "inspect"], cwd=ROOT)
    if result.returncode != 0 or not binary.is_file():
        fail("rust inspect build failed:\n" + result.stderr.decode() + result.stdout.decode())
    return binary


def build_go(scratch: Path) -> Path:
    go = require_tool("go")
    binary = scratch / "inspect-go"
    env = os.environ.copy()
    env["CGO_ENABLED"] = "1"
    result = run(
        [go, "build", "-o", str(binary), "./unified/examples/inspect"],
        cwd=ROOT / "bindings/go",
        env=env,
    )
    if result.returncode != 0 or not binary.is_file():
        fail("go inspect build failed:\n" + result.stderr.decode() + result.stdout.decode())
    return binary


def build_c(scratch: Path, library: Path) -> Path:
    cc = shutil.which("cc") or shutil.which("gcc")
    if cc is None:
        fail("required tool cc is not on PATH")
    require_tool("pkg-config")
    probe = run(["pkg-config", "--exists", "json-c"])
    if probe.returncode != 0:
        fail("json-c is required to build the C inspect example (install libjson-c-dev)")
    cflags = run(["pkg-config", "--cflags", "json-c"]).stdout.decode().split()
    libs = run(["pkg-config", "--libs", "json-c"]).stdout.decode().split()
    binary = scratch / "inspect-c"
    cmd = [
        cc, "-std=c99", "-Wall", "-Wextra", "-Werror",
        "-o", str(binary),
        str(ROOT / "bindings/c/examples/inspect.c"),
        "-I", str(ROOT / "bindings/c/include"),
        *cflags,
        str(library),
        *libs,
    ]
    result = run(cmd, cwd=ROOT)
    if result.returncode != 0 or not binary.is_file():
        fail("C inspect build failed:\n" + result.stderr.decode() + result.stdout.decode())
    return binary


def commands(built: dict[str, Path]) -> dict[str, list[str]]:
    python = require_tool("python3")
    php = require_tool("php")
    autoload = ROOT / "bindings/php/vendor/autoload.php"
    if not autoload.is_file():
        fail(
            "PHP Composer autoload is missing. "
            "Install it with: composer install --no-interaction --no-progress --working-dir=bindings/php"
        )
    os.environ["PYTHONPATH"] = str(ROOT / "bindings/python")
    return {
        "rust": [str(built["rust"])],
        "python": [python, str(ROOT / "bindings/python/examples/inspect_xcvr.py")],
        "go": [str(built["go"])],
        "c": [str(built["c"])],
        "php": [php, "-d", "ffi.enable=true", str(ROOT / "bindings/php/examples/inspect.php")],
    }


def invoke(argv: list[str], *args: str) -> subprocess.CompletedProcess[bytes]:
    return run([*argv, *args], cwd=ROOT, env=os.environ.copy())


def load_matrix(path: Path) -> tuple[set[str], dict[tuple[str, str, str], bool]]:
    headings = {"CMIS": "cmis", "SFF-8636": "sff-8636", "SFF-8472": "sff-8472"}
    family = None
    revisions: list[str] | None = None
    concepts: set[str] = set()
    provided: dict[tuple[str, str, str], bool] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("## "):
            family = headings.get(line[3:].strip())
            revisions = None
            continue
        if not line.startswith("|"):
            revisions = None
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if not cells or family is None:
            continue
        if cells[0] == "Concept" and len(cells) > 1 and cells[1] != "Role":
            revisions = cells[1:]
            continue
        if revisions is None or cells[0].startswith("-") or cells[0] == "Concept":
            continue
        name = cells[0].strip("`")
        if not name:
            continue
        concepts.add(name)
        for revision, cell in zip(revisions, cells[1:]):
            provided[(family, revision, name)] = cell in (
                "yes", "selector-acquired", "yes + selector-acquired",
            )
    if not concepts:
        fail(f"support matrix has no concepts: {path}")
    return concepts, provided


def present_concepts(value: object, prefix: str = "") -> list[str]:
    if isinstance(value, dict) and set(value) == {"name", "unified"}:
        return [prefix]
    if isinstance(value, dict) and set(value) <= {"dbm", "no_power"} and value:
        return [prefix]
    if isinstance(value, dict):
        names = [prefix] if prefix else []
        for key, child in value.items():
            child_name = f"{prefix}.{key}" if prefix else str(key)
            names.extend(present_concepts(child, child_name))
        return names
    if prefix:
        return [prefix]
    fail("identity values contain an empty concept path")
    return []


def parse_success(proc: subprocess.CompletedProcess[bytes], label: str) -> dict:
    stdout = proc.stdout.decode()
    stderr = proc.stderr.decode()
    if proc.returncode != 0:
        fail(f"{label}: exit {proc.returncode}\n{stderr}")
    if stderr.strip():
        fail(f"{label}: unexpected stderr\n{stderr}")
    try:
        document = json.loads(stdout)
    except json.JSONDecodeError as error:
        fail(f"{label}: stdout is not one JSON document ({error})\n{stdout}")
    if not isinstance(document, dict) or set(document) != {"identity", "supported"}:
        fail(f"{label}: document keys are {sorted(document) if isinstance(document, dict) else type(document).__name__}")
    supported = document["supported"]
    if not isinstance(supported, list) or not all(isinstance(name, str) for name in supported):
        fail(f"{label}: supported is not a list of names")
    if len(supported) != len(set(supported)):
        fail(f"{label}: supported names are duplicated: {supported}")
    return document


def assert_failure(proc: subprocess.CompletedProcess[bytes], label: str) -> None:
    stdout = proc.stdout.decode()
    stderr = proc.stderr.decode()
    if proc.returncode == 0:
        fail(f"{label}: expected a nonzero exit")
    if not stderr.strip():
        fail(f"{label}: expected a readable stderr message")
    if "Traceback (most recent call last)" in stderr or "stack backtrace" in stderr or "panic:" in stderr:
        fail(f"{label}: failure was not a readable error\n{stderr}")
    if stdout.strip():
        fail(f"{label}: stdout must be empty on failure\n{stdout}")


def check_case(
    document: dict,
    case: dict[str, str | None],
    golden: dict,
    concepts: set[str],
    provided: dict[tuple[str, str, str], bool],
    label: str,
) -> None:
    if document["identity"] != golden:
        fail(f"{label}: identity does not match the committed golden")
    standard = golden["standard"]
    family = standard["family"]
    revision = standard["decoded_revision"]
    if standard["assumed"] is not False:
        fail(f"{label}: strict open must not assume a revision")
    supported = document["supported"]
    anchor = case["supported"]
    if anchor not in supported:
        fail(f"{label}: expected supported concept {anchor} from the identity golden")
    missing = [name for name in present_concepts(golden["values"]) if name not in supported]
    if missing:
        fail(f"{label}: identity concepts missing from supported: {missing}")
    refused = case["unsupported"]
    if refused is not None and refused in supported:
        fail(f"{label}: {refused} is unsupported for this module")
    for name in supported:
        if name not in concepts:
            fail(f"{label}: {name} is not a vocabulary name")
        cell = (family, revision, name)
        if cell not in provided:
            fail(f"{label}: support matrix has no cell for {cell}")
        if not provided[cell]:
            fail(f"{label}: {name} is not provided by {family} {revision}")


def main() -> int:
    target = cargo_target()
    library = library_path(target)
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="inspect-examples-", dir=target) as tmp:
        return check_examples(Path(tmp), target, library)


def check_examples(scratch: Path, target: Path, library: Path) -> int:
    concepts, provided = load_matrix(ROOT / "docs/reference/unified/support-matrix.md")
    built = {
        "rust": build_rust(target),
        "go": build_go(scratch),
        "c": build_c(scratch, library),
    }
    argv = commands(built)
    errors: list[str] = []
    for case in CASES:
        stem = str(case["stem"])
        golden_path = ROOT / "tests/golden/unified" / Path(stem).parent / f"{Path(stem).name}.identity.json"
        golden = json.loads(golden_path.read_text(encoding="utf-8"))
        capture = os.path.abspath(ROOT / "tests/fixtures" / stem)
        lists: dict[str, list[str]] = {}
        for language in LANGUAGES:
            label = f"{language} {stem}"
            try:
                document = parse_success(invoke(argv[language], capture), label)
                check_case(document, case, golden, concepts, provided, label)
                lists[language] = document["supported"]
                standard = document["identity"]["standard"]
                print(
                    f"ok {language} {stem} "
                    f"{standard['family']} {standard['decoded_revision']} "
                    f"supported={len(lists[language])}"
                )
            except Failure as error:
                errors.append(str(error))
                print(f"FAIL {label}: {error}", file=sys.stderr)
        if len(lists) == len(LANGUAGES):
            reference = lists["rust"]
            for language, names in lists.items():
                if names != reference:
                    message = f"{stem}: {language} supported list differs from rust"
                    errors.append(message)
                    print(f"FAIL {message}\n  {language}={names}\n  rust={reference}", file=sys.stderr)
    valid = str(ROOT / "tests/fixtures" / CASES[0]["stem"])
    missing = str(scratch / "missing-capture")
    for language, command in argv.items():
        try:
            assert_failure(invoke(command), f"{language} missing-argument")
            assert_failure(invoke(command, valid, valid), f"{language} extra-argument")
            assert_failure(invoke(command, missing), f"{language} bad-path")
        except Failure as error:
            errors.append(str(error))
            print(f"FAIL {error}", file=sys.stderr)
    if errors:
        print(f"{len(errors)} inspect check(s) failed", file=sys.stderr)
        return 1
    print(f"{len(LANGUAGES)} languages x {len(CASES)} fixtures passed")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failure as error:
        print(f"FAIL {error}", file=sys.stderr)
        sys.exit(1)
