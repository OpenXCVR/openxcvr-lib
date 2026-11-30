from __future__ import annotations

from ._cmis import decode_cmis
from ._sff8472 import (
    decode_sff8472,
    decode_sff8472_lane_signal_flags,
    decode_sff8472_union_view,
    evaluate_sff8472_thresholds,
)
from ._sff8636 import (
    decode_sff8636,
    decode_sff8636_lane_signal_flags,
    decode_sff8636_union_view,
    evaluate_sff8636_thresholds,
)

# Submodule only. `unified` loads the native library inside an open, never at import.
from . import unified

__all__ = [
    "decode_cmis",
    "decode_sff8472",
    "decode_sff8472_lane_signal_flags",
    "decode_sff8472_union_view",
    "decode_sff8636",
    "decode_sff8636_lane_signal_flags",
    "decode_sff8636_union_view",
    "evaluate_sff8472_thresholds",
    "evaluate_sff8636_thresholds",
    "unified",
]
