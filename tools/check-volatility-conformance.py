#!/usr/bin/env python3
"""Volatility conformance tool.

Compares each family's schema volatility markings with the applicable parsed
standard under docs/stds/.parsed/markdown of the checkout named by
OPENXCVR_ROOT (that cache is not part of this repository, so this comparison
is a local tool; CI re-verifies the committed receipts instead):

- CMIS 3.0, 4.0, 5.0, 5.1, 5.2 and 5.3 against each revision's field-table
  Type entries, access-type definitions, reserved-location conventions and
  latched-flag prose (the "L-" convention and "Clear on Read" descriptions in
  3.0/4.0, the RO/COR access type in 5.x).
- SFF-8636 against the revision declared by its schemas, using its writable
  memory blocks (RO/RW/WO), the byte-2 startup-interrupt prose and the bytes
  3-21 alarm-latch prose.
- SFF-8472 Rev 12.5a against its per-bit Status/Control definitions
  (Table 9-16), the RO/RW prose (S:8.10) and the latched-flag text (S:9.9).

Every marked schema field and range is accounted for: it is compared against
the applicable standard content, or recorded with an explicit error kind.  A
missing or unparseable marking, an unresolved input, a skipped field/range, an
empty comparison, a missing applicable standard file, a marking with no
standard authority, borrowing another revision's authority, claiming a 2.11
comparison from 2.12-only input, acknowledging the startup interrupt while
hiding an Unknown constituent, or an omitted byte-scoped effect is an error,
never a zero-mismatch success.

A comparison's status is set only after account_completeness, one step that
checks five invariants against the whole inventory rather than at individual
skip sites: (1) every field the hashed schema closure declares is loaded or
reported and at least one is compared; (2) a field is excluded at a revision
only by its own since/until, and every other (field, revision) cell is
compared or unresolved_at_applicable_revision; (3) a known read effect cites a
standard source, and "none" for a byte needs eight established constituents;
(4) conflicting authority (rows, writable blocks, byte effects, overlapping
fields, templates) is an error, never resolved by order; (5) whole-byte
qualification needs eight compared, conformant constituents with established
access and effect and no mismatch on the byte.

Expected values are read from the parsed standard text and from the completed
authority reports in the directory passed as --authority-dir (maintainer
evidence, not part of this repository): each
convention passage used by the comparison must be present in the parsed
standard text and is looked up in the authority report for its citation, and
the receipt records where it was read.  Interpretations (e.g. the CMIS 4.0-5.3
reserved-location reading - reserved locations are accessible,
zero-initialized and carry no other module obligations, supporting a
side-effect-free read) are recorded as inference, separately from primary
authority, and are applied only at their stated revisions and locations. The CMIS 3.0
byte-2 interpretation does not extend to other reserved locations, including
byte 3 bits 7-4. SFF-8636 lineage covers only byte 2, not the full older maps.

An honestly Unknown marking can conform wherever the standard leaves the read
effect undefined or the effect rests on interpretation, but it never
establishes safe readiness: receipts distinguish access permission, change
source, known read effects, Unknown/uncovered masks and whether a whole
physical byte is qualified for a host read.  SFF-8636 byte 2 carries
AcknowledgeStartupInterrupt, distinct from the alarm-latch effects in bytes
3-21; the receipt does not require the byte-2 read effect to be None and does
not assert that other pending interrupts are cleared.

`--write` emits one receipt per family recording the checked revisions,
standard-file hashes, the deterministic path-and-content hash of the complete
schema-input closure used to resolve the checked markings (page and field
files, family indexes, inherited templates, includes and revision metadata;
compute_schema_closure is the canonical closure hash reused by
tools/validate-schemas.py), the compared field/byte inventory and every
mismatch; it exits non-zero when any written receipt fails.  `--check` needs
no parsed standards: it recomputes closure membership and content hashes
(added, removed or changed relevant inputs make the receipt stale),
re-validates the receipt rules, re-runs the completeness accounting against
the receipt's inventory (recheck_accounting) and fails on any stale receipt,
rule violation, accounting error the receipt does not record, or recorded
mismatch.
"""

from __future__ import annotations

import sys
from pathlib import Path

# Package root is this wrapper's directory. The implementation lives in the
# PEP 420 namespace maintainer_tools.volatility (no maintainer_tools/__init__.py,
# so sibling maintainer packages can share that directory). Do not derive that
# root from a submodule path: moving the body must not change which directory
# is the import root.
_TOOLS_DIR = Path(__file__).resolve().parent
_tools_dir_s = str(_TOOLS_DIR)
if _tools_dir_s not in sys.path:
    sys.path.insert(0, _tools_dir_s)

from maintainer_tools.volatility import comparison as _vol_comparison
from maintainer_tools.volatility import input as _vol_input
from maintainer_tools.volatility import reporting as _vol_reporting


def _install(module: object) -> None:
    """Re-export the implementation so importlib callers see the old surface."""
    for name, value in vars(module).items():
        if name.startswith("__"):
            continue
        globals()[name] = value


_install(_vol_input)
_install(_vol_comparison)
_install(_vol_reporting)
del _install, _vol_input, _vol_comparison, _vol_reporting

if __name__ == "__main__":
    sys.exit(main())
