#!/usr/bin/env python3
"""Volatility conformance tool (CLI entrypoint and backwards-compatible facade).

Implementation lives in the `tools/volatility_conformance/` package and consumes
canonical resolved schema IR from `openxcvr-codegen dump-ir --format json`.
"""

from __future__ import annotations

import sys
from pathlib import Path

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from volatility_conformance import *  # noqa: F401,F403
from volatility_conformance import (  # noqa: F401
    _allowed_schema_access,
    _applies_at,
    _byte2_changes_supported,
    _canonical,
    _change_key,
    _check_interpretation_use,
    _cmis_expanded_byte_entry,
    _cmis_row_expectation,
    _cmis_shadowed_overview,
    _compare_all_covering,
    _compare_bits_against_expected,
    _compare_field_entry,
    _convention_citation,
    _cover_edition,
    _covering_fields,
    _dedupe_rows,
    _effect_axis_mismatch,
    _field_at,
    _finalize_comparison,
    _interpretation_provenance,
    _interpreted_byte2_entry,
    _is_lower_byte2,
    _match_rows,
    _mismatch_summary,
    _page_ctx_of,
    _parse_families,
    _qualify_byte,
    _record_marking_errors,
    _record_passage_error,
    _rev_key,
    _select_bit_row,
    _sff8472_calibration_mode,
    _sff8472_expanded_byte_entry,
    _sff8472_row_expectation,
    _sff8636_byte_only_revisions,
    _sff8636_expanded_byte_entry,
    _sff8636_row_expectation,
    _sff8636_type_access,
    _std_for_revision,
    main,
)

if __name__ == "__main__":
    sys.exit(main())
