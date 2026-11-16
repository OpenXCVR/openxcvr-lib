# Fixture: synthetic-sff8472-rev11-4

**Source:** Synthetic — original construction by `tools/gen-synthetic-fixtures.py`.
**Spec:** SFF-8472 revision 11.4; its own schema revision windows.
No external license attribution is required. This is an identity witness, not a
hardware oracle or a claim of full-module conformance. Unauthored bytes are zero.

No revision-byte exception.

## Construction

`synthetic-sff8472-rev11-4.construction.json` records every authored field's page, module offset,
hex bytes and schema row, the family/code-table revision, and the independently
authored canonical identity expectations. Trailing ASCII padding is removed;
OUI text is uppercase colon-separated hex; the year is 2000 plus YY.
CLEI is populated with both presence indications for SFF-8636 and absent for
SFF-8472, which defines none. Checksums use each revision's sum8 rows.
The fixed manufacturing date is 2026-05-26, lot Z9.

Pages: a0h, a2h. No family golden is generated; unified parity owns it.

Regenerate: `python3 tools/gen-synthetic-fixtures.py` (or `--out-root DIR`).
