"""Internal CLI protocol: schema root, Rust's CMIS revisions, then lint flags."""

import sys
from pathlib import Path

# Running this directory as a Python application must also expose its sibling
# maintainer tools without changing the caller's working directory.
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from maintainer_tools.schema_checks import checks

if len(sys.argv) < 3:
    raise SystemExit("usage: schema_checks <schema-root> <cmis-revisions> [flags...]")
root, revisions, *flags = sys.argv[1:]
if not revisions or not all(revisions.split(",")):
    raise SystemExit("schema_checks requires the CMIS revision domain from codegen")
raise SystemExit(checks.main(Path(root), flags, frozenset(revisions.split(","))))
