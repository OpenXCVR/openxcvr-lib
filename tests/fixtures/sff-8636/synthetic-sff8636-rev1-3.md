# Fixture: synthetic-sff8636-rev1-3

**Source:** Synthetic — original construction by `tools/gen-synthetic-fixtures.py`.
**Spec:** SFF-8636 revision 1.3; its own schema revision windows.
No external license attribution is required. This is an identity witness, not a
hardware oracle or a claim of full-module conformance. Unauthored bytes are zero.

Revision-byte exception: lower byte 1 is 0x03, reporting a module designed to SFF-8636 1.3. Revision Compliance was added in 1.4 and retrospectively names 0x03 '1.3 or earlier' (schemas/sff-8636/fields/lower-memory-part-01.yaml #revision_compliance and enums/revision-compliance.yaml, both since 1.4). Every other byte follows the 1.3 rows.

## Construction

`synthetic-sff8636-rev1-3.construction.json` records every authored field's page, module offset,
hex bytes and schema row, the family/code-table revision, and the independently
authored canonical identity expectations. Trailing ASCII padding is removed;
OUI text is uppercase colon-separated hex; the year is 2000 plus YY.
CLEI is populated with both presence indications for SFF-8636 and absent for
SFF-8472, which defines none. Checksums use each revision's sum8 rows.
The fixed manufacturing date is 2026-05-26, lot Z9.

Pages: lower, page-00h, page-01h, page-02h, page-03h. No family golden is generated; unified parity owns it.

Regenerate: `python3 tools/gen-synthetic-fixtures.py` (or `--out-root DIR`).
