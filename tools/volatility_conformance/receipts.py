"""Receipt hashing, construction, and completeness re-checking."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

from .accounting import account_completeness, validate_conformance_inventory
from .constants import KIND_MISSING_AUTHORITY_REPORT, KIND_UNRESOLVED_INPUT, InputError
from .family_rules import compare_cmis, compare_sff8472, compare_sff8636
from .schema_ir import (
    compute_schema_closure,
    load_family_fields,
    scoped_family_ir_cache,
)
from .std_parser import load_authority_report


def compute_receipt_hash(receipt: dict[str, Any]) -> str:
    """Deterministic hash over every distinguishing receipt field."""
    canonical = {
        "family": receipt.get("family"),
        "revisions_checked": sorted(list(receipt.get("revisions_checked") or [])),
        **(
            {"byte_only_revisions": sorted(receipt["byte_only_revisions"])}
            if receipt.get("byte_only_revisions")
            else {}
        ),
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
    with scoped_family_ir_cache():
        try:
            closure_hash, closure_files = compute_schema_closure(family, schemas_dir, repo_root)
            closure: dict[str, Any] = {"hash": closure_hash, "files": closure_files}
        except Exception as e:  # noqa: BLE001 - recorded, never silent
            mismatches = [
                {
                    "kind": KIND_UNRESOLVED_INPUT,
                    "message": f"Schema input closure could not be resolved: {type(e).__name__}: {e}",
                }
            ]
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
            **(
                {"byte_only_revisions": res["byte_only_revisions"]}
                if res.get("byte_only_revisions")
                else {}
            ),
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


def _canonical(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), default=str)


def recheck_accounting(
    family: str, schemas_dir: Path, receipt: dict[str, Any]
) -> list[dict[str, Any]]:
    """Re-run the completeness accounting against a committed receipt."""
    with scoped_family_ir_cache():
        fields, load_errors = load_family_fields(family, Path(schemas_dir))
        res = json.loads(
            _canonical(
                {
                    "revisions_checked": receipt.get("revisions_checked") or [],
                    "byte_only_revisions": receipt.get("byte_only_revisions") or [],
                    "compared_inventory": receipt.get("compared_inventory") or [],
                    "mismatches": [
                        m for m in receipt.get("mismatches") or [] if isinstance(m, dict)
                    ],
                }
            )
        )
        recorded = {_canonical(m) for m in res["mismatches"]}
        derived = list(load_errors) + account_completeness(
            family, Path(schemas_dir), fields, load_errors, res
        )
        return [v for v in derived if _canonical(json.loads(_canonical(v))) not in recorded]
