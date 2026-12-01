"""Source and path discovery for the standards digest.

The library checkout is supplied by ``tools/digest-standards.py``. This module
does not derive that checkout from its own ``__file__``: this file lives under
``tools/maintainer_tools/standards/``, and ``parent.parent`` of that path is not
the openxcvr-lib checkout. ``maintainer_tools`` has no ``__init__.py`` so it
stays a PEP 420 namespace shared with the other maintainer tools.
"""

from __future__ import annotations

import hashlib
import os
import subprocess
from pathlib import Path


def sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def workspace_root(lib_root: Path) -> Path:
    """The directory holding the OpenXCVR checkouts.

    ``lib_root`` is the openxcvr-lib checkout that contains the digest wrapper
    (the main checkout or a linked worktree), not this module's directory. A
    linked worktree lives under its repository's ``.worktrees/``, so the
    workspace is the parent of the main checkout that git's common directory
    names, not the parent of this checkout. Outside git, this checkout's parent.
    """
    try:
        proc = subprocess.run(
            ["git", "-C", str(lib_root), "rev-parse", "--path-format=absolute",
             "--git-common-dir"],
            capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired):
        return lib_root.parent
    if proc.returncode != 0:
        return lib_root.parent
    return Path(proc.stdout.strip()).parent.parent


def resolve_stds_root(lib_root: Path) -> Path:
    """Default standards cache for the checkout that contains the digest wrapper."""
    explicit = os.environ.get("OPENXCVR_ROOT")
    if explicit:
        return Path(explicit) / "docs" / "stds"
    sibling = workspace_root(lib_root) / "openxcvr" / "docs" / "stds"
    if sibling.is_dir():
        return sibling
    # last resort: assume cwd is the openxcvr pointer repo root
    return Path.cwd() / "docs" / "stds"


def slug_for(pdf: Path, stds_root: Path) -> str:
    rel = pdf.relative_to(stds_root)
    # cmis/OIF-CMIS-05.3.pdf -> cmis__OIF-CMIS-05.3
    return "__".join(rel.with_suffix("").parts)


def discover_pdfs(stds_root: Path) -> list[Path]:
    pdfs = sorted(p for p in stds_root.rglob("*.pdf"))
    return pdfs
