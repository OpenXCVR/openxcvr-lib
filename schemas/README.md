# Schemas

Authoritative YAML source for transceiver memory maps and shared registries.

Once an area's unified functions are published they remain part of the interface; that area must never return to having no concepts.

## Layout

- `sff-8024/` — shared enum registries imported by the memory-map specs. One directory for SFF-8024 revision 4.14.
- `cmis/` — OIF-CMIS memory pages, CDB commands, and state machines. Revisions 3.0, 4.0, 5.0, 5.1, 5.2, 5.3, and 5.4 are revision windows in this one directory. The index document revision is 5.4 (`docs/stds/cmis/OIF-CMIS-05.4.pdf`). A page's `spec.revision` is the document that page's provenance cites, not the only revision the page models.
- `c-cmis-1.0/` — OIF-C-CMIS-01.0 (Coherent CMIS), one directory for that revision. Its normative CMIS base is Revision 4.0 (§ 8.1). It imports the windowed `cmis/` schemas.
- `c-cmis-1.1/` — OIF-C-CMIS-01.1 (Coherent CMIS), one directory for that revision. Its normative CMIS base is Revision 4.0 (§ 8.1). It imports the windowed `cmis/` schemas.
- `c-cmis-1.2/` — OIF-C-CMIS-01.2 (Coherent CMIS), one directory for that revision. Its normative CMIS base is Revision 4.0 (§ 8.1). It imports the windowed `cmis/` schemas.
- `c-cmis-1.3/` — OIF-C-CMIS-01.3 (Coherent CMIS), one directory for that revision. Its normative CMIS base is Revision 5.2 (§ 8.1). It imports the windowed `cmis/` schemas.
- `c-cmis-1.4/` — OIF-C-CMIS-01.4 (Coherent CMIS), one directory for that revision. Its normative CMIS reference is Revision 5.3 (OIF-CMIS-05.3). It imports the windowed `cmis/` schemas.
- `c-cmis-1.5/` — OIF-C-CMIS-01.5 (Coherent CMIS), one directory for that revision, companion of c-cmis-1.4. Its normative CMIS reference is Revision 5.4 (OIF-CMIS-05.4). It imports the windowed `cmis/` schemas.
- `cmis-ff-1.0/` — OIF-CMIS-FF-01.0 (Formfactor Specific Hardware Management) page 05h, one directory for that revision. The document's normative references are CMIS 5.2 and a CMIS 5.3 editor draft. It imports the windowed `cmis/` schemas.
- `elsfp-1.0/` — OIF-ELSFP-CMIS-01.0 (External Laser SFP CMIS), one directory for that revision. Its normative CMIS reference is Revision 5.3; the firmware section also cites OIF-CMIS-05.2 Table 9-14. It imports the windowed `cmis/` schemas.
- `cmis-lt-1.0/` — OIF-CMIS-LT-01.0 (CMIS Out-of-Band Link Training) pages 08h and 50h-53h, one directory for that revision. Its normative reference is CMIS 5.4, and it requires CMIS 5.3 or a later revision for the support advertisement. It imports the windowed `cmis/` schemas.
- `cmis-vcs-1.0/` — OIF-CMIS-VCS-01.0 (CMIS Versatile Control Set) VCS spaces, parameter registry and code tables, one directory for that revision. Its CMIS base revision is Rev 5.3 (OIF-CMIS-05.3), cited by § 7.1 source [1] and § 6. It imports the windowed `cmis/` schemas.
- `cmis-vcs-1.1/` — OIF-CMIS-VCS-01.1 (CMIS Versatile Control Set) VCS spaces, parameter registry and code tables, one directory for that revision. Its reference is CMIS Rev 5.3; the document also says backwards compatibility is within CMIS 5.x and copies some controls from CMIS 5.2. It imports the windowed `cmis/` schemas.
- `sff-8636/` — SFF-8636 QSFP+/QSFP28 memory pages. Revisions 1.3, 1.4, 1.5, 2.0, 2.5, 2.8, 2.11, and 2.12 are revision windows in this one directory (`Rev::known_for` in `crates/openxcvr-core/src/rev.rs`; 2.5 is the baseline of 2.5–2.7 and 2.8 of 2.8–2.10). Cached documents are `docs/stds/sff-8636/SFF-8636-Rev2.11.pdf` and `SFF-8636-Rev2.12.pdf`. The index document revision is 2.12. Revisions 1.3, 1.4, 1.5, 2.0, 2.5, and 2.8 have no cached document; their windows are derived from the Rev 2.12 change history.
- `sff-8472/` — SFF-8472 SFP/SFP+ memory pages and TOM messages. Runtime revisions 9.3, 9.5, 10.2, 10.4, 11.0, 11.3, 11.4, 12.3, 12.4, and 12.5 are revision windows in this one directory. There is no 12.0 compliance code. The index document revision is 12.5a (`docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf`). The runtime revision is 12.5; `12.5a` is the cited document's label and is not a runtime revision. Cached documents are `SFF-8472-Rev12.3.pdf`, `SFF-8472-Rev12.4.pdf`, and `SFF-8472-Rev12.5a.pdf`. Revisions 9.3, 9.5, 10.2, 10.4, 11.0, 11.3, and 11.4 have no cached document; their windows are derived from the later documents' change history.
- `unified/` — cross-family concepts. `vocabulary.yaml` declares areas, units, unified enumerations and the closed set of combining operations. One file per area declares that area's concepts. A family field binds to a concept with `provides`; the concept names no page or byte.

## Coverage

One row per modelled revision. "Windows in one set" means `since` / `until` annotations inside the named directory. "One directory" means that revision is a separate namespace, not a window. The document column is the specification the schema was checked against. SFF-8636 revisions 1.3, 1.4, 1.5, 2.0, 2.5, and 2.8, and SFF-8472 revisions 9.3, 9.5, 10.2, 10.4, 11.0, 11.3, and 11.4, have no cached specification file; their windows are derived from the later document's change history and were not checked against that revision's own tables. SFF-8636 2.11 and 2.12, and SFF-8472 12.3, 12.4, and 12.5, name the cached document for that revision.

| Family | Revision | Modelled as | Document checked against |
|---|---|---|---|
| CMIS | 3.0 | windows in `cmis/` | `docs/stds/cmis/CMIS3p0_Third_Party_Spec.pdf` |
| CMIS | 4.0 | windows in `cmis/` | `docs/stds/cmis/CMIS4p0_Third_Party_Spec.pdf` |
| CMIS | 5.0 | windows in `cmis/` | `docs/stds/cmis/CMIS5p0_Third_Party_Spec.pdf` |
| CMIS | 5.1 | windows in `cmis/` | `docs/stds/cmis/CMIS5p1_Third_Party_Spec.pdf` |
| CMIS | 5.2 | windows in `cmis/` | `docs/stds/cmis/OIF-CMIS-05.2.pdf` |
| CMIS | 5.3 | windows in `cmis/` | `docs/stds/cmis/OIF-CMIS-05.3.pdf` |
| CMIS | 5.4 | windows in `cmis/` | `docs/stds/cmis/OIF-CMIS-05.4.pdf` |
| C-CMIS | 01.0 | one directory, `c-cmis-1.0/` | `docs/stds/cmis/OIF-C-CMIS-01.0.pdf` (normative CMIS base: Revision 4.0) |
| C-CMIS | 01.1 | one directory, `c-cmis-1.1/` | `docs/stds/cmis/OIF-C-CMIS-01.1.pdf` (normative CMIS base: Revision 4.0) |
| C-CMIS | 01.2 | one directory, `c-cmis-1.2/` | `docs/stds/cmis/OIF-C-CMIS-01.2.pdf` (normative CMIS base: Revision 4.0) |
| C-CMIS | 01.3 | one directory, `c-cmis-1.3/` | `docs/stds/cmis/OIF-C-CMIS-01.3.pdf` (normative CMIS base: Revision 5.2) |
| C-CMIS | 01.4 | one directory, `c-cmis-1.4/` | `docs/stds/cmis/OIF-C-CMIS-01.4_IA.pdf` (normative CMIS reference: Revision 5.3) |
| C-CMIS | 01.5 | one directory, `c-cmis-1.5/` | `docs/stds/cmis/OIF-C-CMIS-01.5.pdf` (normative CMIS reference: Revision 5.4) |
| CMIS-FF | 01.0 | one directory, `cmis-ff-1.0/` | `docs/stds/cmis/OIF-CMIS-FF-01.0.pdf` (normative references: CMIS 5.2 and a CMIS 5.3 editor draft) |
| CMIS-LT | 01.0 | one directory, `cmis-lt-1.0/` | `docs/stds/cmis/OIF-CMIS-LT-01.0.pdf` (normative reference: CMIS 5.4; requires CMIS 5.3 or later for advertisement) |
| CMIS-VCS | 01.0 | one directory, `cmis-vcs-1.0/` | `docs/stds/cmis/OIF-CMIS-VCS-01.0.pdf` (CMIS base revision: Rev 5.3, OIF-CMIS-05.3) |
| CMIS-VCS | 01.1 | one directory, `cmis-vcs-1.1/` | `docs/stds/cmis/OIF-CMIS-VCS-01.1.pdf` (reference: CMIS Rev 5.3; also CMIS 5.x and controls copied from CMIS 5.2) |
| ELSFP | 01.0 | one directory, `elsfp-1.0/` | `docs/stds/cmis/OIF-ELSFP-CMIS-01.0.pdf` (normative CMIS reference: Revision 5.3; firmware commands also cite OIF-CMIS-05.2 Table 9-14) |
| SFF-8636 | 1.3 | windows in `sff-8636/` | no cached document; windows derived from the change history of `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8636 | 1.4 | windows in `sff-8636/` | no cached document; windows derived from the change history of `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8636 | 1.5 | windows in `sff-8636/` | no cached document; windows derived from the change history of `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8636 | 2.0 | windows in `sff-8636/` | no cached document; windows derived from the change history of `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8636 | 2.5 | windows in `sff-8636/` | no cached document; windows derived from the change history of `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8636 | 2.8 | windows in `sff-8636/` | no cached document (baseline of 2.8–2.10); windows derived from the change history of `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8636 | 2.11 | windows in `sff-8636/` | `docs/stds/sff-8636/SFF-8636-Rev2.11.pdf` |
| SFF-8636 | 2.12 | windows in `sff-8636/` | `docs/stds/sff-8636/SFF-8636-Rev2.12.pdf` |
| SFF-8472 | 9.3 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 9.5 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 10.2 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 10.4 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 11.0 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 11.3 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 11.4 | windows in `sff-8472/` | no cached document; windows derived from the change history of `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` |
| SFF-8472 | 12.3 | windows in `sff-8472/` | `docs/stds/sff-8472/SFF-8472-Rev12.3.pdf` |
| SFF-8472 | 12.4 | windows in `sff-8472/` | `docs/stds/sff-8472/SFF-8472-Rev12.4.pdf` |
| SFF-8472 | 12.5 | windows in `sff-8472/` | `docs/stds/sff-8472/SFF-8472-Rev12.5a.pdf` (document revision 12.5a; runtime revision 12.5) |
| SFF-8024 | 4.14 | one directory, `sff-8024/` | `docs/stds/sff-8024/SFF-8024-Rev4.14.pdf` |

## Authoring Rules

Transcribe each field from the specification into the schema file, and review
the file against that specification before treating it as done. Catalogs kept
outside this repository are not required to build or test the tree.

Generated snippets are drafts only. A completed schema has no `REVIEW`, `TODO`,
or `TBD` markers and passes both `tools/validate-schemas.py` and the Rust vocabulary
guard. `tools/validate-schemas.py` checks structure and repository hygiene (draft
markers `REVIEW`/`TODO`/`TBD`, `cdb_commands`/`state_machines`/`tom_messages` index target
paths, checksum self-exclusion, import cycle diagnosis, unified concept structure)
and does not check key vocabulary; key vocabulary of every schema document, fragment,
index and template is enforced by the Rust guard, run with
`cargo test -p openxcvr-codegen --test strict_schema_vocabulary` (CI runs it via
`cargo test --workspace`). A schema edit is complete only when both pass.

See [Schema DSL reference](dsl-reference.md) for the `schema:` kinds and
validation gates.

## Legacy C protocol enum tags

These tags apply only to single-byte enum entries, never to ranges or inline
entries. An entry can have at most one of each applicable tag; repeats and
conflicting values are errors. Other enum tags remain descriptive metadata.

| Tag | Owning enum | Meaning |
|---|---|---|
| `LegacyRouting::cmis`, `LegacyRouting::sff-8636`, `LegacyRouting::sff-8472` | `Sff8024Identifier` | Family returned by the legacy C identifier classifier. Untagged values are refused; byte 1 does not affect routing, including for QSFP-DD and OSFP. This is not revision admission. |
| `ReportedRevision::<major>.<minor>` | `Sff8636RevisionCompliance`, `Sff8472ComplianceCode` | Explicit revision used by the legacy C compliance check. Use a canonical known revision of the owning family. An untagged code does not admit a decode; a named single code still displays its schema `description`. Unlisted codes and enum ranges retain the legacy `Reserved` fallback. |

`ReportedRevision` is independent of `since` and `until`, which describe when
an enum entry applies. For example, SFF-8636 code `03h` reports `1.3` even though
the compliance byte and this code were introduced in `1.4`. Codes that name
several revisions, another family, or no revision do not get this tag.

## Read-effect interpretations

Mark an inferred `read_effect` explicitly in `read_effect_provenance`:

```yaml
read_effect_provenance:
  kind: interpretation
  interpretation: cmis3_management_byte2
  applies_to: ["3.0"]
  source: "CMIS 3.0, §§ 1.7.2–1.7.2.1, Tables 17–18"
  basis: "Table 18 assigns no read-triggered function to the lower-byte-2 constituents."
```

`interpretation` identifies the entry in `tools/check-volatility-conformance.py`;
`applies_to` lists distinct, quoted revision strings (not ranges). `source` and
`basis` are nonempty: name the primary passages and explain the inference,
including any limits. Use `changed_in` to replace the provenance when a revision
leaves that scope. The structural validator checks the metadata; the conformance
tool checks applicability and source evidence. A qualified interpretation is
reported as `qualified_with_inference`, not `qualified`. For SFF-8636 byte 2 this
qualifies the recorded startup acknowledgment, not a side-effect-free read or any
other interrupt clear. Lineage comparisons cover only lower byte 2, not the rest
of a revision without primary text.

## Reserved slots in a physical array

`behavior.reserved_instances: { start: 8, end: 11 }` excludes one inclusive,
strictly interior index range from semantic catalog resolution. It is valid
only for an instanced single-bit `bool` with `ro_cor` access and no setter,
and must be declared on the field, not in a template or `changed_in`. The field and revision
window, raw array shape and bit coordinates stay intact. No row-level alarm
tag, access or field-level read effect applies to an excluded slot. See
[visiting catalog instances](../docs/consumer-guide.md#visiting-catalog-instances).

## Metadata-only fields

`emit_value: false` is an optional field-level generation control. It omits a
field from generated decoded members, getters/setters, automatic serialization,
and JSON Schema value properties in every value emitter. Omitted or `true`
preserves legacy emission, including historical Reserved bindings. It uses the
existing metadata inheritance/resolution rules for templates and revisions.

This is not a physical-read permission or an effect assertion. The field stays
in the public catalog, documentation, and complete bit-classification inputs;
its type, category, tags, revision window and read-effect authority are unchanged.
Use it for explicitly metadata-only rows, not to infer safety from `access: ro`
or to suppress historical APIs by category.

`behavior.part_of` names another field of the same page whose stored bits this
row subdivides. At every revision where the child applies, the parent must
apply, must not itself carry `part_of`, and the child's bits must lie inside the
parent's; children of one parent must not overlap, and no row other than the
parent may overlap a child. Any other overlap stays an error.

## Unified concepts

`schemas/unified/vocabulary.yaml` (`schema: openxcvr.unified_vocabulary.v1`,
`kind: unified_vocabulary`, `id: unified`, plus `title`) declares the vocabulary.
An area with no concept file declares no concepts yet. Each area has at most one file.

- `units` — `{name, dimension, description}`. `name` is the unit symbol (`C`, `V`,
  `mA`, `dBm`, `mW`, `W`, `nm`, `m`). `dimension` is snake_case (`temperature`,
  `voltage`, `current`, `optical_power`, `electrical_power`, `length`).
- `operations` — `{name, roles, description}`. `roles` is the closed operand list for
  that operation, in order. The first operation is `scale`, roles `value` then `scale`:
  the value operand times the factor that the scale operand's enumeration entry declares.
- `enumerations` — `{name, description, values}`. Each value is `{name, code, description}`.
  Names are snake_case. `none` is reserved and is not a value name.
- `areas` — `{name, code, call, description}`. `call` is the handle method. `monitoring`
  calls `vdm`.

Every area, concept (including record members), and enumeration value must carry
an explicit `code`: a positive signed 32-bit integer, never a position. Area codes
are unique among areas; concept codes are unique across all areas and members;
value codes are unique within their enumeration. Codes are stable ABI identities:
never renumber an existing item and never reuse a retired code; retire by leaving
a gap. The Rust unified validator rejects missing, non-integer, non-positive,
out-of-range and duplicate codes, naming the item. Enumeration code 0 is reserved
for the family's explicit `unified: none`, not a declared vocabulary value.

Full concept names, including record members, must also be unique across all
areas after replacing `.` with `_`: record member `a.b` and top-level concept
`a_b` cannot coexist. The Rust unified validator rejects these generated
identifier collisions, naming both concepts.

An area file (`schema: openxcvr.unified_area.v1`, `kind: unified_area`, `area`)
lists `concepts`. `area` names a declared area. Each concept has:

- `name` — snake_case, unique across every concept file. A record member's full name
  is `<record>.<member>` (`date_code.year`, `reach.om3`). A binding uses that full name.
- `code` — the stable positive ABI identity described above.
- `area` — optional on a top-level concept. Assigns it to a companion callable area
  declared in the vocabulary and not given its own area file. `status.yaml` keeps
  `status` and `latched_flags` together without granting passive callers clearing consent.
- `cardinality` — `module` or `lane`. A record member does not repeat it; it inherits
  the record's cardinality.
- `kind` — `text`, `quantity`, `flag`, `enumeration`, `count` or `record`.
- `unit` — required on `quantity` and only on `quantity`. A declared unit.
- `enumeration` — required on kind `enumeration` and only on it. A declared unified
  enumeration.
- `members` — required on `record` and only on `record`. Members use the same keys
  except `cardinality`, and a member is never itself a record.
- `list` — optional boolean. `true` when the value is a list of the kind. A
  module record list or a lane-scoped record carries its members inside each ordered record, not as
  independent top-level values. An instanced source for a record-list member
  may repeat local instance indices on different pages; duplicate bindings to
  the same member and instance on a single page are still rejected.
- `composite` — optional, and only on `quantity` or `count`: `{operation, roles}`.
  `operation` is a declared operation. `roles` equals that operation's roles, in the
  same order.
- `reading` — only on a `health` record. Names the live `readings` quantity
  with matching cardinality and units. The health record has four ordered
  bounds (`high_alarm`, `low_alarm`, `high_warning`, `low_warning`), and
  optional `verdict` and `tripped_bound`; the last two are computed, not wire
  bindings.
- `description` — one sentence. For `text` it states the format.

Most bindings are carried by a family field row. A field binding never widens the
raw row’s revision window or bypasses its page or field admission:

- one concept: `provides: <concept full name>`
- mapping form: `provides: { concept: <name>, role: <role> }`, with `role`
  required for composite operands and absent for direct bindings. Optional
  `since` (inclusive) and `until` (exclusive) intersect the raw row's revision
  window. A `provides` list of mappings can bind distinct interpretations of
  one raw field, including disjoint revision windows of the same concept.
  Optional `form: direct` is only for a roleless binding of a composite
  quantity: that one field is the whole value, through the ordinary quantity
  decoder. It cannot share a revision and an overlapping lane with a role or
  another direct binding, even when the predicates differ. Omitting `form`
  still cannot bind a composite directly. Unknown forms are rejected, as is
  `direct` on a role, a record, a list, a non-quantity, or a concept that is
  not composite.
  `project_lane: 1` explicitly projects a scalar field to lane 1 of a direct
  lane quantity or flag. A scalar cannot provide a lane without that declaration, and
  an instanced field or a module concept cannot use the projection. The raw
  field is unchanged, including how it is read and addressed.
  `instance` selects one index of an existing non-lane dimension for a
  direct quantity or flag (for example, index 0 of a `severity` threshold row).
  For a packed lane flag, `instance: { first: 0, step: 4 }` selects one
  index from each complete group of four, in one-based lane order. The
  generator checks that the stride covers a whole number of groups and
  selects the same slot in each group.
  For a lane health record this selects a shared bound; that bound is
  emitted only for lanes admitted by the associated reading.
  Optional `present_when` adds to raw page/field admission. It accepts a passive
  scalar condition below, or a nonempty list of conditions all required (for
  example to reuse clauses via YAML aliases). Prerequisites must apply throughout
  the effective window; the binding's own payload and selectors are not passive
  advertisement prerequisites.
  `alternative: true` opts a direct, module-scoped scalar binding into unique
  source selection. Every candidate for that concept in the same revision must
  opt in, have a nonempty `present_when`, and name a different page/field.
  A source is selected only when it is advertised and every other candidate
  is known not to be advertised. Multiple advertised sources are invalid;
  missing prerequisites never count as a negative advertisement.
  Each CMIS laser-temperature bound uses the same Aux2/Aux3 selection
  as its reading; its passive predicate includes the selected observable.

Application member capabilities describe support inside the `applications`
list, not an independently addressable slot. They reuse the list's capability
evidence and do not sample descriptor payloads.

Health capabilities do not sample live readings or bounds. Missing captures,
flat memory, and unavailable readings do not yield a health record. SFF-8636
Page 03h requires a supplied or already established paged layout: a live
passive query cannot discover it by reading the startup-acknowledging lower
byte 2. SFF-8472 applies the reading's external calibration to both the live
sample and the bound (Rev 12.3–12.5a §9.4); the threshold's own LSB is retained.
The verdict compares optical samples and bounds as linear power, represents
zero power as `no_power` in dBm results, trips at equality and prefers alarms
before warnings, high before low within one severity. This is a comparison to
the reported thresholds, not a prediction of the module's latched flags.
When all four stored threshold words are zero, the set is unprogrammed: the
record keeps the four bounds and has no `verdict` or `tripped_bound`. The
stored words decide this, before any SFF-8472 external calibration. One zero
bound among nonzero ones is still a limit. The cached CMIS and SFF documents do
not define unprogrammed thresholds, so this is a library rule.

CMIS TX power, TX bias and RX power list only media lanes that the module
states it has. CMIS 5.0 and later require the near-end mask at 00h:210. In CMIS
3.0 and 4.0 that mask is optional, so its clear bits prove nothing. There the
lanes come from fields those editions require: each advertised application's
media lane count, starting at each of its media lane assignment options
(01h:176-190). A set mask bit still removes a lane. A missing, reserved or
contradictory descriptor refuses the lane list, and so does a lane count of 0,
which leaves the count to the interface ID.

Status reports the advertised control or pin state, not measured laser output
or actual low-power residency. SFF-8636 `low_power` is a software selection:
without override on QSFP, the hardware pin determines the mode and the member
is absent. CMIS paged lane status uses the catalog's advertised bank limit;
lane numbers continue across banks. SFF status bindings use the editions with
verified tables (SFF-8636 2.11/2.12 and SFF-8472 12.3–12.5a).

`status` returns the passive status fields that can be read without changing
module state and excludes bindings whose own source is clear-on-read (those
members stay absent, never `false`, and their bytes are not read). When a
module advertises only clear-on-read status flags and no passive status fields,
`status` refuses with `state_changing_read` naming `latched_flags()`. `get` on
an advertised clear-on-read status concept always refuses with
`state_changing_read`. Both calls also reject acknowledgement-on-read, unsafe
neighboring effects on a passive field, and (on live transports) unknown
effects. `latched_flags` explicitly permits clearing for its catalogued status
and threshold flags, not for advertisement reads, unknown live effects, or the
SFF-8636 startup acknowledgement. The optional SFF-8472 A2h 112/113/116/117
flags have vendor-defined latching (Rev 12.3 §9.8; Rev 12.4/12.5a §9.9), so
they do not provide a known clearing binding.

- a quantity binding of an unsigned scalar may supply or override ordinary fixed
  scaling with `lsb_units: "<number> <unit>"`, using the catalog LSB grammar.
  An unscaled signed `i8`, `i16be`, or `i32be` quantity may also supply this
  scale; it multiplies the signed value, leaving the native row unchanged.
  Optional `omit_raw: [<code>, ...]` identifies raw codes that do not state an
  exact quantity, even on already-scaled rows. These constraints apply only
  during unified decode, not to raw access or capability planning.
  Optional `omit_if_storage_byte: <code>` is one octet, allowed only on a
  direct quantity or a quantity `value` operand whose field occupies one
  storage byte. Decode compares it with that field's already acquired storage
  octet, before the subfield mask. It is not a presence predicate, does not
  schedule a read, and does not replace `omit_raw`.
  Optional `cmis_smf_length` is the one binding-local direct conversion for
  CMIS `reach.smf`. It belongs only on `form: direct`, with no role, LSB,
  `omit_raw`, storage exclusion, or evidence. `factors_m` lists the metre
  factor for selectors 0, 1, and optionally 2; a missing selector is reserved.
  Optional `extension: { field, factors_m }` names another row on the same
  page whose four factors apply only when the primary selector is 3. That
  row is not an operand, an advertisement, or a capability extent. The
  primary field must be the six-bit base at bit 0 of one octet, and the
  extension field the two bits at bit 6 of one octet.
- a direct, module-scoped count may declare `count_offset: <n>`, a positive
  integer added to the raw code, for a field that numbers its values from a
  nonzero base (CMIS `ModulePowerClass` code 0 is class 1). The field must be a
  plain unsigned code of at most 32 bits. It is not legal on a record member, a
  lane count, a role, a scaled value or decimal text.
- `agree_bounded` roles require two supplied unsigned octets with integral metre
  LSBs and no binding-level scaling or omission. Zero makes no claim, `ff` is
  strictly above `fe` in that operand's units, and all other codes are exact.
  The result is only supplied if there is at least one exact claim and it
  agrees with the other operand. A `form: direct` binding of the same quantity
  is not an operand: it keeps the field's catalog scaling and may name raw
  codes that are not exact.
- a family enumeration entry that provides a unified value: `unified: <value>`,
  or `unified: none` when the entry has no unified counterpart. A binding's
  optional `enum_name_before: { entry, until, name }` changes only the unified
  result's family name before an exclusive revision bound; the raw enum stays
  unchanged. `entry` must exist in every revision before that bound.
- a direct enumeration can use ordered `evidence` rules instead of a scalar
  code table. Each rule names a positive claim (`name`, passive `when`, and
  `unified`); optional `guard_before: { until, when }` adds another passive
  prerequisite only before the named revision. Positive names are joined with
  `|`, restricted to `primary` rules when any are positive. Specific values
  within one `group` can resolve to their common group; incompatible groups or
  conflicting `activity` (`active` or `passive`) leave the class unmapped. A
  `fallback_only` class is used only in the absence of stronger claims.
- an enumeration entry of a scale operand: `factor: <number>`

For SFF `applications`, `unified/media.yaml` declares `compliance_tables` rather
than turning individual flags into scalar concept bindings. Each table names
its family, explicitly checked revisions, catalog page, public namespace, and
standards evidence for passive reads of the whole source and selector bytes.
A source names a wire `byte` and either `bits` (a map from wire bit to name) or
an octet `enum_ref`. `when` admits a source if any listed masked equality
matches; an omitted `when` is unconditional. A `direct_when` predicate gates
acquisition, not interpretation of bytes already supplied by an offline
capture. A bitmap name can depend on a masked `qualifier`; unassigned qualifier
values preserve the asserted bit without a name. Codegen checks the matching
catalog footprints at each edition and rejects conflicting read effects on any
bit of a physical read. The list uses table/source order, then descending bit
number within each source. Zero enumerated codes are unspecified and unknown
nonzero codes retain their raw value. No list is emitted if required bytes are
missing. See the schema's explicit edition list for the coverage boundary.

`tools/validate-schemas.py` checks this structure. It does not check key vocabulary;
that stays the Rust guard.

## Conditional presence and bank limits

`present_when` on a page admits that page; `present_when` on a field admits
that field **in addition to**, never instead of, its page condition. Both use
the same classifier: `{field: <path>, equals: <raw code>}` or a string
expression of `<path> <op> <literal>` comparisons joined with `&&` and `||`,
with `( )` grouping (`&&` binds tighter than `||`), parsed into a tree, never
split on strings. Operators are `==`, `!=`, `>`, `>=`, `<`, `<=`; literals
are unsigned decimal/hex or true/false (1/0). Paths are same-page fields,
page schema ids or normalized file labels qualified with a field, optionally
selecting an enum-inline instance name or a numeric instance index. `unresolved("<reason>")` is a typed
term for evidence a passive page-read mechanism cannot obtain: it is always
unknown with that reason, never triggers CDB traffic, and captured
target-page bytes are never evidence for it. Other expressions stay visibly
unsupported. Malformed metadata (including unbalanced grouping), unresolvable
references and cycles fail generation. References are resolved at the decoded
revision; a reference absent there makes page admission unsupported, never
silently false.

Conjunction and disjunction evaluate in three-valued logic with reasons:
`&&` is false if any operand is false, true if all are true, otherwise
unknown; `||` is true if any operand is true, false if all are false,
otherwise unknown. An unknown result reports not-supplied when any
undetermined operand is missing and unsupported otherwise, and keeps the
opaque reason in either case. Staged planning evaluates held evidence first:
a decisive operand (true under `||`, false under `&&`) decides without
waiting for its siblings, and only prerequisites that can still change the
result are staged; a page or bank whose presence is unknown is never
selected.

Rust family catalogs carry one page authority, separate from field rows. Passive
acquisition stages recursive advertisement prerequisites through the read-effect
gate before selecting a dependent page. Missing bytes, unsupported expressions
and false conditions remain distinct; possessing capture data is not evidence
of advertisement. A known flat layout excludes every upper page except 00h.
Unknown layouts rely on the declared conditions, without reading SFF byte 2.
C catalogs and markdown do not gain a page-table feature.

Every `banking` page requires `bank_limits`, with `field` naming the raw-code
advertisement and either `codes: {<code>: <inclusive maximum bank>, ...}` or
`count: true` (raw code n admits banks through n-1). Bank 0 exists whenever
its page is present, without reading the bank-limit prerequisite; limits gate
only banks above 0. Unlisted/reserved codes admit no additional banks.
Optional `extended: {code, field, since}` declares an escape
code whose revision-qualified field supplies the inclusive maximum bank.
CMIS lane banks use BanksSupported codes 0/1 for maximum bank 0/1;
code 2 adds maximum bank 3 only from CMIS 4.0 (reserved at 3.0);
CMIS 5.4 code 3 uses ExtraLaneBanksSupported. CDB banks use codes 1/2 for
maximum bank 0/1, excluding reserved 3. NAD banks use an advertised count.
CDB EPL conditions compare the *encoded* CdbMaxPagesEPL value (codes 0..7
mean 0,1,2,3,4,8,12,16 pages), not a linear page count; reserved 8..15 admit
no EPL pages (CMIS 4.0 Table 8-35 and 5.3 Table 8-54).

### Numeric instance prerequisites and bank-code revisions

`present_when` accepts `field[<n>]` as well as an enum-inline name. The
numeric selector is the declared instance index; generation checks the
inclusive `instances.start..=end` range and evaluates `offset_expr` and
`bit_offset_expr` at that index. A bare instanced field, malformed index,
nonexistent name, or out-of-range index fails generation. Document the
standard's byte/bit and row beside each numeric prerequisite.

A `bank_limits.codes` value can be either an inclusive maximum bank integer
or `{banks: <maximum>, since: "4.0", until: "5.4"}`. Both revision bounds
are optional; `since` is inclusive and `until` exclusive. Unknown keys,
invalid revisions and empty/reversed spans fail validation. The generator
filters codes at each catalog revision and emits distinct page spans when
mappings change; runtime uses only the mapping for the decoded revision.
Outside its span a code is reserved (no banks above 0); bank 0 still needs
neither bank-limit evidence nor a recognized bank code. Example:
`codes: {0: 0, 1: 1, 2: {banks: 3, since: "4.0"}}`.

## Checked C page selection

`checked_c: true` is an optional page-level marker for pages owned by `cmis/`.
Use the YAML boolean `true` (not a quoted string); omit the key to leave a
page unselected. In `generate --spec cmis --lang c`, each selected page must
have a checked decoder that can populate its existing raw C members at every
applicable revision. An unsupported mapping fails generation before any output is written.
Imported CMIS pages do not opt a supplement or a no-spec run into checked C.
SFF checked C selection still uses family-owned versioned pages and reports
unsupported representations as skips. Python checked selection is unchanged.
