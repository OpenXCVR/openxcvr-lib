# Schema DSL Reference

The YAML files under `schemas/` use an explicit top-level `schema:` value to
select the validator and emitter path. Schema-vocabulary rules and authoring
details live in [Schema authoring](README.md).

## Schema kinds

| Schema kind | Purpose | Hub ADR | Verified in |
| --- | --- | --- | --- |
| `openxcvr.enum.v2` | Shared enum registries with structured metadata. | ADR 0019 | `crates/openxcvr-codegen/src/parser/enums.rs`, `tools/validate-schemas.py` |
| `openxcvr.page.v1` | Paged byte-addressable memory maps. | ADR 0020 | `crates/openxcvr-codegen/src/parser/pages.rs`, `tools/validate-schemas.py` |
| `openxcvr.page.v2` | Paged byte-addressable memory maps with per-field revision metadata (superset of `page.v1`). | ADR 0030 | `crates/openxcvr-codegen/src/parser/pages.rs`, `tools/validate-schemas.py` |
| `openxcvr.cdb_command.v1` | CMIS CDB command request/response models. | ADR 0021 | `crates/openxcvr-codegen/src/parser/cdb_commands.rs` |
| `openxcvr.state_machine.v1` | CMIS lifecycle state machines. | ADR 0022 | `crates/openxcvr-codegen/src/ir/state_machines.rs`, `crates/openxcvr-codegen/src/parser/state_machines.rs` |
| `openxcvr.state_machine.v2` | CMIS lifecycle state machines with state classes, `reported: false` unreported states, revision bounds, and attributed `standard` / `host_policy` timeouts. | — | `crates/openxcvr-codegen/src/ir/state_machines.rs`, `schemas/cmis/state-machines/module-state-machine.yaml` |
| `openxcvr.tom_message.v1` | SFF-8472 TOM messages. | ADR 0028 | `crates/openxcvr-codegen/src/parser/tom_messages.rs` |
| `openxcvr.calibration.v1` | Scaffold SFF-8472 internal vs. external calibration document (`schemas/sff-8472/calibration-internal-vs-external.yaml`; parsed for vocabulary coverage, not consumed by emitters). | ADR 0009 (superseded by ADR 0016) | `crates/openxcvr-codegen/src/ir/calibration.rs`, `crates/openxcvr-codegen/tests/strict_schema_vocabulary.rs` |
| `openxcvr.schema_index.v1` | Family `_index.yaml` registry declaring spec identity, imports, includes, and templates. | — | `crates/openxcvr-codegen/src/parser/index.rs`, `tools/validate-schemas.py` |
| `openxcvr.cdb_command_index.v1` | CMIS CDB command registry index (`schemas/cmis/cdb-commands/_index.yaml`) declaring commands and shared CDB templates. | — | `crates/openxcvr-codegen/src/parser/index.rs`, `tools/validate-schemas.py` |
| `openxcvr.unified_vocabulary.v1` | Cross-family unified concept vocabulary (`schemas/unified/vocabulary.yaml`) declaring units, operations, enumerations, and areas. | ADR 0002 | `crates/openxcvr-codegen/src/ir/unified.rs`, `tools/validate-schemas.py` |
| `openxcvr.unified_area.v1` | Cross-family unified concept area definitions (`schemas/unified/*.yaml`). | ADR 0002 | `crates/openxcvr-codegen/src/ir/unified.rs`, `tools/validate-schemas.py` |

Note: Plain ADR identifiers (`ADR NNNN`) refer to decision records in the
`openxcvr` hub repository. Fragment files included via `field_includes:` or
`entry_includes:` omit `schema:` and carry only `fields:` or `entries:`
(verified in `crates/openxcvr-codegen/tests/strict_schema_vocabulary.rs`).

## Authoritative sources and validation gates

The practical source of truth is the combination of:

- The hub ADR for the schema kind (where one applies).
- Existing YAML files under `schemas/` and the layout/authoring rules in
  [Schema authoring](README.md).
- `tools/validate-schemas.py`, which checks schema structure and repository
  hygiene.
- The Rust `strict_schema_vocabulary` and `version_entry_strict_keys`
  integration tests in `crates/openxcvr-codegen/`, which enforce key
  vocabulary and version-entry strictness.

Run both gates from an `openxcvr-lib` checkout after any schema edit; a schema
edit is complete only when both pass:

```sh
python3 tools/validate-schemas.py
cargo test -p openxcvr-codegen --test strict_schema_vocabulary --test version_entry_strict_keys
```
