"""Shared parity fixture constants and duplicate-key-rejecting YAML loader.

Imported directly by both `tools/check-parity-fixtures.py` and
`tools/gen-parity-header.py`, replacing dynamic file-path `importlib` loading.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, Set, Tuple

try:
    import yaml
except ImportError:  # pragma: no cover - environment guard
    yaml = None

KINDS: Tuple[str, ...] = (
    "module_state",
    "readiness",
    "classifier",
    "thermal",
    "selector",
    "dynamic_data",
    "lifecycle",
    "scheduling",
    "operations",
)

DISPOSITIONS: Tuple[str, ...] = ("executable", "source_only", "none")

METADATA_FILES: Tuple[str, ...] = (
    "_shape.yaml",
    "differences.yaml",
    "donor_inventory.yaml",
)

INPUT_NAMES: list[str] = sorted([f"{kind}.yaml" for kind in KINDS] + list(METADATA_FILES))

LEGACY_KMOD_FUNCTIONS: Tuple[str, ...] = (
    "cmis_thermal_decide",
    "xcvr_page_class_of",
    "cmis_module_walk_to_ready",
    "none",
)

if yaml is not None:
    _BaseLoader = getattr(yaml, "CSafeLoader", yaml.SafeLoader)

    class UniqueKeyLoader(_BaseLoader):
        """SafeLoader that refuses duplicate mapping keys instead of keeping the last one."""

    def _construct_unique_mapping(loader, node, deep=False):
        if not isinstance(node, yaml.MappingNode):
            raise yaml.constructor.ConstructorError(
                None, None, "expected a mapping", node.start_mark
            )
        seen: Set[Any] = set()
        for key_node, _ in node.value:
            key = loader.construct_object(key_node, deep=True)
            if key in seen:
                raise yaml.constructor.ConstructorError(
                    None, None, f"duplicate key {key!r}", key_node.start_mark
                )
            seen.add(key)
        return yaml.constructor.SafeConstructor.construct_mapping(loader, node, deep=deep)

    UniqueKeyLoader.add_constructor(
        yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, _construct_unique_mapping
    )
else:  # pragma: no cover - environment guard
    UniqueKeyLoader = None


def load_unique_yaml(
    data: bytes | str,
    *,
    name: str,
    error_cls: type[Exception],
) -> Any:
    """Load YAML from bytes/str using `UniqueKeyLoader`, raising `error_cls` on failure."""
    if yaml is None:
        raise error_cls("PyYAML is required")
    try:
        return yaml.load(data, Loader=UniqueKeyLoader)
    except (yaml.YAMLError, TypeError) as error:
        raise error_cls(f"{name}: unreadable YAML: {error}") from error


def load_unique_yaml_file(path: Path, *, error_cls: type[Exception]) -> Any:
    """Load YAML from a file using `UniqueKeyLoader`, raising `error_cls` on failure."""
    if yaml is None:
        raise error_cls("PyYAML is required")
    if not path.is_file():
        raise error_cls(f"{path}: file not found")
    try:
        with open(path, "r", encoding="utf-8") as fh:
            return yaml.load(fh, Loader=UniqueKeyLoader)
    except yaml.YAMLError as error:
        raise error_cls(f"{path}: unreadable YAML: {error}") from error
