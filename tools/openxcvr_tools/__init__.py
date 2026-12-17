"""Shared Python utilities for OpenXCVR tooling scripts.

This package centralizes reusable helpers shared across scripts in `tools/`:
  - `cmis_synthetic`: synthetic CMIS binary page building and spec-table oracle helpers
  - `capture_convert`: transceiver EEPROM capture parsing, `.bin` slice I/O, and provenance
  - `parity_common`: shared parity fixture kinds, dispositions, and duplicate-rejecting YAML loader

Note: `tools/check-docs.py` intentionally stays self-contained (stdlib only) so it
can be copied standalone into temporary release/worktree test directories.
"""

from __future__ import annotations

__all__ = [
    "capture_convert",
    "cmis_synthetic",
    "parity_common",
]
