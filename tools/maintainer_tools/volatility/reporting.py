"""Receipt construction and the check/write command-line interface.

The standards-directory default reads OPENXCVR_ROOT from the environment.
Repository and schema paths are arguments. This module does not locate them
from its path.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
from pathlib import Path
from typing import Any

from .comparison import (
    account_completeness,
    compare_cmis,
    compare_sff8472,
    compare_sff8636,
    validate_conformance_inventory,
)
from .input import (
    InputError,
    KIND_MISSING_AUTHORITY_REPORT,
    KIND_UNRESOLVED_INPUT,
    SUPPORTED_FAMILIES,
    compute_schema_closure,
    load_authority_report,
    load_family_fields,
)

# ---------------------------------------------------------------------------
# Receipts
# ---------------------------------------------------------------------------


def compute_receipt_hash(receipt: dict[str, Any]) -> str:
    """Deterministic hash over every distinguishing receipt field.

    Covers the family, checked revisions, standard-file identities, authority
    report identities, the schema closure (hash and file list), the complete
    compared inventory (access permissions, change sources, read effects,
    Unknown/uncovered masks, qualifications, byte-scoped effects, citations,
    inferences, revision sources and all expanded bit markings) and every
    recorded mismatch.
    """
    canonical = {
        "family": receipt.get("family"),
        "revisions_checked": sorted(list(receipt.get("revisions_checked") or [])),
        **({"byte_only_revisions": sorted(receipt["byte_only_revisions"])}
           if receipt.get("byte_only_revisions") else {}),
        "declared_revision": receipt.get("declared_revision"),
        "revision_override": receipt.get("revision_override"),
        "standard_files": sorted(
            list(receipt.get("standard_files") or []),
            key=lambda x: json.dumps(x, sort_keys=True),
        ),
        "authority_reports": receipt.get("authority_reports") or {},
        "schema_closure": receipt.get("schema_closure") or {},
        "compared_inventory": receipt.get("compared_inventory") or [],
        "mismatches": receipt.get("mismatches") or [],
    }
    encoded = json.dumps(canonical, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def build_receipt(
    family: str,
    schemas_dir: Path,
    standards_dir: Path | None,
    authority_dir: Path | None,
    repo_root: Path | None = None,
) -> dict[str, Any]:
    """Build the full conformance receipt for one family (fail closed)."""
    try:
        closure_hash, closure_files = compute_schema_closure(family, schemas_dir, repo_root)
        closure: dict[str, Any] = {"hash": closure_hash, "files": closure_files}
    except Exception as e:  # noqa: BLE001 - recorded, never silent
        # Unresolved closure input: emit an honest failing receipt without a
        # closure hash; --check fails it because the closure cannot be
        # recomputed to match.
        mismatches = [{
            "kind": KIND_UNRESOLVED_INPUT,
            "message": f"Schema input closure could not be resolved: {type(e).__name__}: {e}",
        }]
        receipt: dict[str, Any] = {
            "family": family,
            "revisions_checked": [],
            "declared_revision": None,
            "standard_files": [],
            "schema_closure": {"error": str(e)},
            "compared_inventory": [],
            "mismatches": mismatches,
            "status": "fail",
        }
        try:
            report = load_authority_report(authority_dir, family)
            receipt["authority_reports"] = {report["path"]: report["sha256"]}
        except InputError:
            receipt["authority_reports"] = {}
        receipt["receipt_hash"] = compute_receipt_hash(receipt)
        return receipt

    base_mismatch: dict[str, Any] | None = None
    try:
        report = load_authority_report(authority_dir, family)
        authority_reports = {report["path"]: report["sha256"]}
    except InputError as e:
        # The completed authority reports are required research; failing to
        # load them is an error, never a silent pass.
        report = None
        authority_reports = {}
        base_mismatch = {"kind": KIND_MISSING_AUTHORITY_REPORT, "message": str(e)}

    if family == "cmis":
        res = compare_cmis(schemas_dir, standards_dir, report)
    elif family == "sff-8636":
        res = compare_sff8636(schemas_dir, standards_dir, report)
    elif family == "sff-8472":
        res = compare_sff8472(schemas_dir, standards_dir, report)
    else:
        raise ValueError(f"Unsupported family: {family}")

    if base_mismatch is not None:
        res["mismatches"].insert(0, base_mismatch)

    violations = validate_conformance_inventory(family, res)
    if violations:
        res["mismatches"].extend(violations)
        res["status"] = "fail"

    receipt = {
        "family": family,
        "revisions_checked": res.get("revisions_checked") or [],
        **({"byte_only_revisions": res["byte_only_revisions"]} if res.get("byte_only_revisions") else {}),
        "declared_revision": res.get("declared_revision"),
        "revision_override": res.get("revision_override"),
        "standard_files": res.get("standard_files") or [],
        "authority_reports": authority_reports,
        "schema_closure": closure,
        "compared_inventory": res.get("compared_inventory") or [],
        "mismatches": res.get("mismatches") or [],
        "status": "pass" if not res.get("mismatches") else "fail",
    }
    receipt["receipt_hash"] = compute_receipt_hash(receipt)
    return receipt


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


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


def _canonical(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), default=str)


def recheck_accounting(family: str, schemas_dir: Path, receipt: dict[str, Any]) -> list[dict[str, Any]]:
    """Re-run the completeness accounting against a committed receipt.

    ``--check`` judges a receipt without the parsed standards, so it cannot
    redo the comparison - but the accounting needs only the schemas (fresh,
    once the closure hash matches) and the receipt's own inventory and
    mismatches.  Every violation it derives must be recorded in the receipt;
    one that is missing means the receipt was edited (or written by a tool
    that skipped the accounting) and is returned.  It runs on a copy: the
    receipt is never mutated.
    """
    fields, load_errors = load_family_fields(family, Path(schemas_dir))
    res = json.loads(_canonical({
        "revisions_checked": receipt.get("revisions_checked") or [],
        "byte_only_revisions": receipt.get("byte_only_revisions") or [],
        "compared_inventory": receipt.get("compared_inventory") or [],
        "mismatches": [m for m in receipt.get("mismatches") or [] if isinstance(m, dict)],
    }))
    recorded = {_canonical(m) for m in res["mismatches"]}
    derived = list(load_errors) + account_completeness(
        family, Path(schemas_dir), fields, load_errors, res
    )
    return [v for v in derived if _canonical(json.loads(_canonical(v))) not in recorded]


def cmd_check(args: argparse.Namespace) -> int:
    repo_root = Path(args.repo_root).resolve()
    schemas_dir = Path(args.schemas_dir).resolve()
    receipts_dir = Path(args.receipts_dir).resolve()

    families = _parse_families(args.family)
    failures: list[str] = []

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

        # 3b. Completeness accounting, re-derived (the receipt hash alone
        # does not prove the accounting ran: a self-consistent rehash of an
        # edited receipt would pass it).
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
        "--verbose", "-v",
        action="store_true",
        help="Verbose output",
    )

    args = parser.parse_args(argv)

    if args.check:
        return cmd_check(args)
    return cmd_write(args)
