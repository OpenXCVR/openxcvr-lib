#!/usr/bin/env python3
"""Focused CLI wrapper and end-to-end smoke tests for tools/validate-schemas.py.

All structural, hygiene, import-cycle, checksum, bank-limit, offset/gap/unit,
read_effect_provenance, unified vocabulary/area, cross-family revision, and
volatility validator unit tests live in Rust (`crates/openxcvr-codegen/tests/`).

Run: ``python3 tools/test_validate_schemas.py`` (no third-party dependencies).
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
REPO_ROOT = TOOLS.parent
WRAPPER = TOOLS / "validate-schemas.py"

_CLI_PAGE = """schema: openxcvr.page.v2
kind: page
id: Test
page_address: lower
title: Test
size_bytes: 2
fields:
  - name: value
    offset: 0
    size_bytes: 1
    type: u8
    since: "5.2"
"""


def _ensure_codegen_bin() -> Path:
    """Build `openxcvr-codegen` once so smoke tests stay fast."""
    env_bin = os.environ.get("OPENXCVR_CODEGEN_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    target_dir = (
        Path(os.environ["CARGO_TARGET_DIR"]).resolve()
        if os.environ.get("CARGO_TARGET_DIR")
        else REPO_ROOT / "target"
    )
    exe = "openxcvr-codegen.exe" if os.name == "nt" else "openxcvr-codegen"
    proc = subprocess.run(
        [
            "cargo",
            "build",
            "-q",
            "--manifest-path",
            str(REPO_ROOT / "Cargo.toml"),
            "-p",
            "openxcvr-codegen",
            "--bin",
            "openxcvr-codegen",
        ],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    assert proc.returncode == 0, proc.stderr or proc.stdout
    binary = target_dir / "debug" / exe
    assert binary.is_file(), f"missing compiled binary at {binary}"
    return binary


def _run_wrapper(root: Path | str, *flags: str, codegen_bin: Path | None = None) -> tuple[int, str]:
    env = dict(os.environ)
    if codegen_bin is not None:
        env["OPENXCVR_CODEGEN_BIN"] = str(codegen_bin)
    proc = subprocess.run(
        [sys.executable, str(WRAPPER), str(root), *flags],
        cwd=REPO_ROOT,
        env=env,
        capture_output=True,
        text=True,
    )
    return proc.returncode, proc.stdout + proc.stderr


def _run_rust_cli(codegen_bin: Path, root: Path | str, *flags: str) -> tuple[int, str]:
    proc = subprocess.run(
        [str(codegen_bin), "validate", f"--schemas={root}", *flags],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    return proc.returncode, proc.stdout + proc.stderr


def _load_volatility_helpers():
    tool_path = TOOLS / "check-volatility-conformance.py"
    spec = importlib.util.spec_from_file_location("check_volatility_conformance_smoke", tool_path)
    cvc = importlib.util.module_from_spec(spec)
    sys.modules["check_volatility_conformance_smoke"] = cvc
    spec.loader.exec_module(cvc)

    test_path = TOOLS / "test_check_volatility_conformance.py"
    tspec = importlib.util.spec_from_file_location("test_volatility_fixtures_smoke", test_path)
    tmod = importlib.util.module_from_spec(tspec)
    sys.modules["test_volatility_fixtures_smoke"] = tmod
    tspec.loader.exec_module(tmod)
    return cvc, tmod.SyntheticFixtures


def check_wrapper_is_thin_and_retired_checks_gone(codegen_bin: Path) -> None:
    assert not (TOOLS / "maintainer_tools" / "schema_checks").exists(), (
        "retired Python schema_checks directory should not exist"
    )
    src = WRAPPER.read_text(encoding="utf-8")
    assert "import yaml" not in src
    assert "schema_checks" not in src
    # Multiple positional roots rejected with exit code 2.
    proc = subprocess.run(
        [sys.executable, str(WRAPPER), "schemas", "schemas"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    assert proc.returncode == 2 and "usage:" in proc.stderr, proc.stderr


def check_real_schemas_and_cli_flags(codegen_bin: Path) -> None:
    expected_files = sum(
        1
        for p in (REPO_ROOT / "schemas").rglob("*")
        if p.is_file() and p.suffix in (".yaml", ".yml")
    )
    for runner in (
        lambda r, *f: _run_rust_cli(codegen_bin, r, *f),
        lambda r, *f: _run_wrapper(r, *f, codegen_bin=codegen_bin),
    ):
        rc, out = runner("schemas")
        assert rc == 0 and f"{expected_files} file(s), 86 enum(s)" in out, out

        rc, out = runner("schemas", "--help")
        assert rc == 0 and "union their families" in out, out

        rc, out = runner("schemas", "--volatility=")
        assert rc != 0 and "names no family" in out, out

    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        page = root / "page.yaml"

        for source, diagnostic in [
            ("schema: openxcvr.page.v2\nfields: [\n", "failed to parse"),
            (_CLI_PAGE.replace("    since:", "    sincs:"), "sincs"),
            (
                _CLI_PAGE.replace("    since:", "    enum_ref: Missing\n    since:"),
                "unknown enum_ref Missing",
            ),
            (_CLI_PAGE + "# TODO\n", "draft marker remains: TODO"),
        ]:
            page.write_text(source, encoding="utf-8")
            rc, out = _run_wrapper(root, codegen_bin=codegen_bin)
            assert rc == 1 and diagnostic in out, out

        page.write_text(_CLI_PAGE, encoding="utf-8")
        rc, out = _run_wrapper(root, "--units", "--strict", codegen_bin=codegen_bin)
        assert rc == 0 and "unit advisory(ies)" in out, out
        rc, out = _run_wrapper(root, "--gaps", codegen_bin=codegen_bin)
        assert rc == 0 and "warning(s) (non-fatal" in out, out
        rc, out = _run_wrapper(root, "--gaps", "--strict", codegen_bin=codegen_bin)
        assert rc == 1 and "FAIL" in out and "byte(s) with no covering field" in out, out

        # Upper 128-byte pages must report absolute offsets through byte 255.
        page.write_text("""schema: openxcvr.page.v2
kind: page
id: UpperGap
title: Upper gap
page_address: 01h
size_bytes: 128
fields:
  - {name: covered, offset: 128, size_bytes: 127, type: bytes}
""", encoding="utf-8")
        rc, out = _run_wrapper(root, "--gaps", codegen_bin=codegen_bin)
        assert rc == 0 and "1 byte(s) with no covering field (first: 255)" in out, out

        # Non-UTF-8 input fails closed cleanly with exit code 1.
        page.write_bytes(b"\xff\xfe\x00invalid-utf8")
        rc, out = _run_wrapper(root, codegen_bin=codegen_bin)
        assert rc == 1, out


def check_schema_v2_validation_fixtures(codegen_bin: Path) -> None:
    fixtures = REPO_ROOT / "tests" / "schema-v2-validation"
    for name in ("ok", "ok-comments-flow"):
        rc, out = _run_wrapper(fixtures / name, codegen_bin=codegen_bin)
        assert rc == 0, f"{name} unexpectedly failed (rc={rc}):\n{out}"
    for name in ("bad-rev", "bad-aliased-rev", "bad-enum-ref", "bad-rename", "bad-flow-rev"):
        rc, out = _run_wrapper(fixtures / name, codegen_bin=codegen_bin)
        assert rc == 1, f"{name} expected exit 1, got {rc}:\n{out}"


def check_volatility_receipt_wiring(codegen_bin: Path) -> None:
    """Verify decoupled `--volatility` receipt check fires only when a receipt exists."""
    cvc, sf = _load_volatility_helpers()

    def _write(path: Path, text: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def _write_receipt(root: Path, standards_dir: Path) -> int:
        buf_out, buf_err = io.StringIO(), io.StringIO()
        prev = os.environ.get("OPENXCVR_CODEGEN_BIN")
        os.environ["OPENXCVR_CODEGEN_BIN"] = str(codegen_bin)
        try:
            with contextlib.redirect_stdout(buf_out), contextlib.redirect_stderr(buf_err):
                return cvc.main([
                    "--write",
                    "--family", "sff-8472",
                    "--schemas-dir", str(root / "schemas"),
                    "--standards-dir", str(standards_dir),
                    "--receipts-dir", str(root / "tests" / "volatility-conformance"),
                    "--authority-dir", str(root / "authority"),
                    "--repo-root", str(root),
                ])
        finally:
            if prev is None:
                os.environ.pop("OPENXCVR_CODEGEN_BIN", None)
            else:
                os.environ["OPENXCVR_CODEGEN_BIN"] = prev

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        sf.sff8472_schema(root)
        # Ensure full Rust schema headers, explicit types, and full 128-byte coverage
        # so Rust `validate --volatility=sff-8472` passes and reaches receipt verification.
        page = root / "schemas" / "sff-8472" / "page-a2h-diagnostics-base.yaml"
        page.write_text(
            page.read_text(encoding="utf-8")
            .replace("kind: page\n", "kind: page\ntitle: SFF-8472 A2h\n", 1)
            .replace("size_bytes: 128\n", "size_bytes: 256\n", 1),
            encoding="utf-8",
        )
        fields_file = (
            root / "schemas" / "sff-8472" / "fields" / "page-a2h-diagnostics-base-part-01.yaml"
        )
        lines = fields_file.read_text(encoding="utf-8").splitlines()
        patched: list[str] = []
        for i, line in enumerate(lines):
            patched.append(line)
            if line.startswith("  - name: "):
                block = "\n".join(lines[i : i + 6])
                if "    type:" not in block:
                    patched.append("    type: bool" if "bit_width: 1" in block else "    type: u8")
        patched.extend([
            "  - name: reserved_a2h_0_109",
            "    offset: 0",
            "    size_bytes: 110",
            "    type: bytes",
            "    template: reserved_templ",
            "  - name: reserved_a2h_114_115",
            "    offset: 114",
            "    size_bytes: 2",
            "    type: bytes",
            "    template: reserved_templ",
            "  - name: reserved_a2h_118_255",
            "    offset: 118",
            "    size_bytes: 138",
            "    type: bytes",
            "    template: reserved_templ",
        ])
        fields_file.write_text("\n".join(patched) + "\n", encoding="utf-8")

        extra_rows = (
            "| 0-109 | 7-0 | Reserved | Reserved. |\n"
            "| 114-115 | 7-0 | Reserved | Reserved. |\n"
            "| 118-255 | 7-0 | Reserved | Reserved. |\n"
        )
        for rev in ("12.3", "12.4", "12.5a"):
            std_txt = sf.sff8472_standard(rev).replace(
                "| 111 | 7-0 | Reserved | Reserved (was assigned to SFF-8079). |\n",
                "| 111 | 7-0 | Reserved | Reserved (was assigned to SFF-8079). |\n" + extra_rows,
                1,
            )
            _write(
                root / "standards" / cvc.STANDARD_FILENAMES[("sff-8472", rev)],
                std_txt,
            )
        _write(
            root / "authority" / cvc.AUTHORITY_REPORT_FILES["sff-8472"],
            json.dumps(sf.sff8472_authority_report()),
        )

        # 1. Fresh conformant receipt -> passes `--volatility=sff-8472`.
        rc_w = _write_receipt(root, root / "standards")
        assert rc_w == 0, f"expected conformant receipt write, got {rc_w}"
        rc, out = _run_wrapper(root / "schemas", "--volatility=sff-8472", codegen_bin=codegen_bin)
        assert rc == 0, f"fresh conformant receipt should pass:\n{out}"

        # 2. Mutate only a read_effect -> receipt becomes stale -> fails closed.
        txt = fields_file.read_text(encoding="utf-8")
        needle = "  - name: tx_disable_state\n"
        assert needle in txt
        fields_file.write_text(
            txt.replace(
                needle,
                needle + "    read_effect: unknown\n    read_effect_scope: field\n",
                1,
            ),
            encoding="utf-8",
        )
        rc, out = _run_wrapper(root / "schemas", "--volatility=sff-8472", codegen_bin=codegen_bin)
        assert rc == 1 and "stale" in out and "receipt" in out, out

        # 3. Receipt recording mismatches (written without standards) -> fails closed.
        _write_receipt(root, root / "nonexistent-standards")
        rc, out = _run_wrapper(root / "schemas", "--volatility=sff-8472", codegen_bin=codegen_bin)
        assert rc == 1 and "records" in out and "mismatch" in out, out


def main() -> int:
    codegen_bin = _ensure_codegen_bin()
    tests = [
        check_wrapper_is_thin_and_retired_checks_gone,
        check_real_schemas_and_cli_flags,
        check_schema_v2_validation_fixtures,
        check_volatility_receipt_wiring,
    ]
    for test in tests:
        test(codegen_bin)
        print(f"ok  {test.__name__}")
    print(f"{len(tests)} passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
