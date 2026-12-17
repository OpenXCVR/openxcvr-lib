"""Command-line interface for writing and checking volatility conformance receipts."""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path
from typing import Any

from .accounting import validate_conformance_inventory
from .constants import SUPPORTED_FAMILIES
from .receipts import build_receipt, compute_receipt_hash, recheck_accounting
from .schema_ir import compute_schema_closure, scoped_family_ir_cache, use_ir_json


def _parse_families(spec: str) -> list[str]:
    families = [f.strip() for f in (spec or "").split(",") if f.strip()]
    if not families:
        print(
            "error: --family resolves to an empty scope; refusing to check nothing",
            file=sys.stderr,
        )
        raise SystemExit(2)
    for fam in families:
        if fam not in SUPPORTED_FAMILIES:
            print(
                f"error: unknown family {fam!r}; supported: {', '.join(SUPPORTED_FAMILIES)}",
                file=sys.stderr,
            )
            raise SystemExit(2)
    return families


def _mismatch_summary(mismatches: list[dict[str, Any]]) -> str:
    counts: dict[str, int] = {}
    for m in mismatches:
        counts[m.get("kind", "?")] = counts.get(m.get("kind", "?"), 0) + 1
    return ", ".join(f"{k}={v}" for k, v in sorted(counts.items())) or "none"


def cmd_write(args: argparse.Namespace) -> int:
    repo_root = Path(args.repo_root).resolve()
    schemas_dir = Path(args.schemas_dir).resolve()
    standards_dir = Path(args.standards_dir).resolve() if args.standards_dir else None
    receipts_dir = Path(args.receipts_dir).resolve()
    authority_dir = Path(args.authority_dir).resolve() if args.authority_dir else None

    families = _parse_families(args.family)
    receipts_dir.mkdir(parents=True, exist_ok=True)

    overall_exit = 0
    with use_ir_json(getattr(args, "ir_json", None)):
        for fam in families:
            try:
                receipt = build_receipt(fam, schemas_dir, standards_dir, authority_dir, repo_root)
            except Exception as e:  # noqa: BLE001 - reported, never silent
                print(f"[{fam}] Error building receipt: {e}", file=sys.stderr)
                overall_exit = 1
                continue
            out_file = receipts_dir / f"{fam}.json"
            with open(out_file, "w", encoding="utf-8") as f:
                json.dump(receipt, f, indent=2, sort_keys=True)
            if receipt["status"] != "pass":
                print(
                    f"[{fam}] Wrote FAILING receipt to {out_file}: "
                    f"{len(receipt['mismatches'])} mismatch(es) "
                    f"[{_mismatch_summary(receipt['mismatches'])}]",
                    file=sys.stderr,
                )
                overall_exit = 1
            else:
                print(f"[{fam}] Wrote conformant receipt to {out_file}")
    return overall_exit


def cmd_check(args: argparse.Namespace) -> int:
    repo_root = Path(args.repo_root).resolve()
    schemas_dir = Path(args.schemas_dir).resolve()
    receipts_dir = Path(args.receipts_dir).resolve()

    families = _parse_families(args.family)
    failures: list[str] = []

    with use_ir_json(getattr(args, "ir_json", None)), scoped_family_ir_cache():
        for fam in families:
            receipt_path = receipts_dir / f"{fam}.json"
            if not receipt_path.is_file():
                failures.append(f"Missing receipt for '{fam}' at {receipt_path}")
                continue
            try:
                with open(receipt_path, "r", encoding="utf-8") as f:
                    receipt = json.load(f)
            except Exception as e:  # noqa: BLE001
                failures.append(f"Invalid JSON in receipt '{receipt_path}': {e}")
                continue

            if receipt.get("family") != fam:
                failures.append(f"Receipt for '{fam}' records family {receipt.get('family')!r}")
                continue

            # 1. Receipt content hash integrity.
            expected_hash = compute_receipt_hash(receipt)
            if receipt.get("receipt_hash") != expected_hash:
                failures.append(
                    f"Receipt for '{fam}' has an invalid receipt_hash (content was edited)"
                )
                continue

            # 2. Closure freshness: recompute membership and content hashes.
            try:
                cur_hash, cur_files = compute_schema_closure(fam, schemas_dir, repo_root)
            except Exception as e:  # noqa: BLE001
                failures.append(f"Failed to compute current schema closure for '{fam}': {e}")
                continue
            stored = receipt.get("schema_closure") or {}
            if stored.get("hash") != cur_hash or stored.get("files") != cur_files:
                failures.append(
                    f"Receipt for '{fam}' is stale: schema closure changed "
                    f"(receipt {str(stored.get('hash'))[:12]}, current {cur_hash[:12]})"
                )
                continue

            # 3. Receipt-level conformance rules.
            for v in validate_conformance_inventory(fam, receipt):
                failures.append(
                    f"Receipt for '{fam}' violates {v.get('kind')}: {v.get('message')}"
                )

            # 3b. Completeness accounting, re-derived.
            try:
                dropped = recheck_accounting(fam, schemas_dir, receipt)
            except Exception as e:  # noqa: BLE001 - reported, never silent
                failures.append(f"Completeness accounting for '{fam}' could not be re-run: {e}")
                continue
            for v in dropped:
                failures.append(
                    f"Receipt for '{fam}' omits accounting error {v.get('kind')}: {v.get('message')}"
                )

            # 4. Recorded mismatches fail the check.
            mismatches = receipt.get("mismatches") or []
            if mismatches:
                failures.append(
                    f"Receipt for '{fam}' records {len(mismatches)} mismatch(es) "
                    f"[{_mismatch_summary(mismatches)}]"
                )
                continue

            if args.verbose:
                print(f"[{fam}] Receipt is fresh and conformant.")

    if failures:
        for fail in failures:
            print(f"[FAIL] {fail}", file=sys.stderr)
        return 1
    print("All volatility conformance receipts are fresh and conformant.")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="check-volatility-conformance.py",
        description=(
            "Check and write transceiver schema volatility conformance receipts."
        ),
    )
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument(
        "--check",
        action="store_true",
        help="Check existing receipts for freshness and recorded mismatches (needs no parsed standards)",
    )
    group.add_argument(
        "--write",
        action="store_true",
        help="Run comparisons against the parsed standards and write conformance receipts",
    )

    parser.add_argument(
        "--family",
        default="cmis,sff-8636,sff-8472",
        help="Comma-separated list of families to process (default: cmis,sff-8636,sff-8472)",
    )
    parser.add_argument(
        "--schemas-dir",
        default="schemas",
        help="Path to the schemas root directory (default: schemas)",
    )
    parser.add_argument(
        "--ir-json",
        default=None,
        help=(
            "Optional path to pre-generated `openxcvr-codegen dump-ir --format json` output "
            "(defaults to invoking `openxcvr-codegen dump-ir`)"
        ),
    )
    parser.add_argument(
        "--standards-dir",
        default=str(
            Path(os.environ.get("OPENXCVR_ROOT", "")) / "docs/stds/.parsed/markdown"
        ),
        help=(
            "Path to the parsed markdown standards directory (default: "
            "docs/stds/.parsed/markdown under OPENXCVR_ROOT)"
        ),
    )
    parser.add_argument(
        "--receipts-dir",
        default="tests/volatility-conformance",
        help="Path to the receipts directory (default: tests/volatility-conformance)",
    )
    parser.add_argument(
        "--authority-dir",
        default="authority-checks",
        help=(
            "Path to the completed authority-check evidence directory (planning "
            "evidence kept outside the published tree; maintainers supply it)"
        ),
    )
    parser.add_argument(
        "--repo-root",
        default=".",
        help="Repository root directory (default: .)",
    )
    parser.add_argument(
        "--verbose",
        "-v",
        action="store_true",
        help="Verbose output",
    )

    args = parser.parse_args(argv)

    if args.check:
        return cmd_check(args)
    return cmd_write(args)
