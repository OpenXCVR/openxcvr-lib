# bindings/openapi — OpenAPI 3.1 / JSON Schema Binding

This binding produces two artifacts:

| Artifact | Description |
|---|---|
| `openxcvr.openapi.yaml` | Hand-authored OpenAPI 3.1 document describing legacy aggregate JSON in Python, Go, PHP, C, TypeScript, Java, and C#: `CmisDecodeResult`, `Sff8636DecodeResult`, and `Sff8472DecodeResult`. It does not describe unified API results. |
| `generated/` | Machine-generated JSON Schema files (one per page, one per enum, across CMIS, SFF-8636, and SFF-8472), emitted by `openxcvr-codegen --lang openapi`. |

## Regenerate the generated schemas

```sh
tools/regen-openapi.sh             # all specs (cmis, sff-8636, sff-8472)
tools/regen-openapi.sh cmis        # one spec
```

The script runs `cargo run -p openxcvr-codegen -- generate --spec <spec> --lang openapi --out bindings/openapi/generated` per spec.

Expected after a full regen: one schema per page in `generated/pages/` and one per enum in `generated/enums/`, across CMIS, SFF-8636, and SFF-8472 (SFF-8024 enums are shared into each family that imports them). The generated directories themselves are the current inventory — no total count is pinned here, so it cannot drift as schemas are added.

After editing the hand-authored aggregate document, refresh only its derived
TypeScript types with `OPENXCVR_REGEN_TYPESCRIPT_OPENAPI_ONLY=1 tools/regen-typescript.sh`.

## Validate golden fixtures against the decode output schema

```sh
python3 tools/validate-golden-schema.py
```

This validates every discovered golden fixture in `tests/golden/cmis/`, `tests/golden/sff-8636/` and `tests/golden/sff-8472/` against the `CmisDecodeResult`, `Sff8636DecodeResult` and `Sff8472DecodeResult` components in `openxcvr.openapi.yaml`, skipping `_`-prefixed files. Its probe-set self-test is `python3 -m unittest tools.test_validate_golden_schema`.

Dependencies: `pip install "jsonschema[format-filter]>=4.18" pyyaml`

## Schema structure

### Decode output schema (`openxcvr.openapi.yaml`)

```
CmisDecodeResult                      (discriminated union on decode_status)
  ├── CmisDecodeOk                    (decode_status: const "ok")
  │   ├── identity (CmisIdentity)
  │   │   └── vendor_name, vendor_oui, vendor_pn, vendor_sn, vendor_rev, date_code
  │   ├── module (CmisModule)
  │   │   └── cmis_revision, identifier, connector, memory_model, module_state, module_type
  │   ├── monitoring (CmisMonitoring)
  │   │   └── module_temperature_c, module_voltage_v
  │   ├── applications: null | [ CmisApplication, ... ]
  │   ├── checksums: null
  │   ├── lanes: null | [ CmisLaneStatus, ... ]
  │   ├── flags: null | CmisModuleFlags
  │   └── vdm (optional CmisVdmBlock)
  │       └── support, observables, threshold_quads, tc_flags, tc_masks
  └── CmisDecodeRejected              (decode_status: const "rejected")
      └── rejection (CmisRejection)
          └── reason, detail

Sff8636DecodeResult                   (ok-only: const "ok")
  ├── identity (Sff8636Identity)      ├── flags (Sff8636Flags)
  ├── module (Sff8636Module)          ├── lanes: [ Sff8636Lane ]
  ├── monitoring (Sff8636Monitoring)  └── checksums: cc_base, cc_ext
  └── compliance (Sff8636Compliance)

Sff8472DecodeResult                   (ok-only: const "ok")
  ├── identity (Sff8472Identity)      ├── flags: null | Sff8472Flags
  ├── module (Sff8472Module)          ├── lanes: null | [ Sff8472Lane ]
  ├── monitoring: null | Sff8472Monitoring
  └── compliance (Sff8472Compliance)  └── checksums: cc_base, cc_dmi, cc_ext
```

The strict Python, Go, and TypeScript CMIS decoders emit only the `ok` arm.
Unknown or unsupported revision bytes return a language error (`ValueError`, Go
`error` with a nil document, or `RangeError`, respectively). C, PHP, Java, and
C# still emit `decode_status: "rejected"` for an unrecognized CMIS major, with
`rejection.reason: "unknown_major_revision: 0xNN"` and
`rejection.detail: "Lower memory byte 1 = 0xNN; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1)."`
`NN` is the uppercase two-digit hex byte. The schema still accepts historical
rejection documents; the text describes what current decoders emit.

SFF results are ok-only: input errors are not JSON results. Each SFF-8472
page (A0h lower memory and A2h diagnostics) is refused below 128 bytes;
pages of 128–255 bytes are zero-padded to 256. In C the floor applies when
loading page files. See the [facade contract](../README.md#result-and-error-shape)
for admission rules.

The optional CMIS `vdm` block is omitted unless all VDM pages are supplied
(20h–2Fh, excluding 2Eh). Page 2Fh reports support and gates which descriptor
and sample groups are decoded. Each active observable includes the raw hex
word and a typed `u16`, `i16`, or `f16` sample. Threshold quads keep their
raw hex words; threshold-crossing flags and masks are sparse boolean records
keyed by instance. The [synthetic CMIS 5.4 VDM golden](../../tests/golden/cmis/synthetic-cmis-5-4-qsfp-dd-vdm.json)
shows the emitted shape.

### Generated page schemas (`generated/pages/`)

One JSON Schema file per CMIS page schema. Describes the raw decoded field
layout of each page (field names, types, and ranges). Scalar types are fully
typed; complex types (`composite`, `variants:`, `present_when:`) are noted
with `x-openxcvr-note` extensions.

### Generated enum schemas (`generated/enums/`)

One JSON Schema file per CMIS enum. Uses `oneOf` + `const` + `title` to
enumerate valid values while preserving symbolic names. Range entries from
the DSL are omitted (they cannot be expressed as single integer constants).

## Versioning

`openxcvr.openapi.yaml` uses its own `info.version` (`0.4.0`), not the
workspace version. See the [schema-shape version policy](../../docs/versioning.md#aggregate-json-schema).
Version 0.4.0 records `rx_los` and `tx_fault` as required on `CmisLaneStatus`;
the optional VDM block documents the shape the decoders already emit.

Generated schemas are regenerated from CMIS schemas on every codegen run;
the committed files in `generated/` are the canonical generated output.

## See also

- [Bindings overview](../README.md): the contract every binding follows
- [Consumer guide](../../docs/consumer-guide.md)
- [Documentation map](../../docs/README.md)
- [Glossary](../../docs/glossary.md)
