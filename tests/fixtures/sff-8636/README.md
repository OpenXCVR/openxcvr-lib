# SFF-8636 v2.11 fixtures

End-to-end decode verification for `openxcvr.page.v1` schemas under `schemas/sff-8636/`.

Real fixtures are EEPROM dumps redistributed by [opencomputeproject/oom](https://github.com/opencomputeproject/oom) (MIT). Per-fixture `.md` files document module identity, source, and pages covered.
Synthetic fixtures are original constructions with no external attribution required.

## File layout

Each fixture is a multi-page module — one `.bin` per page slot, mirroring the schema topology:

- `<stem>.lower.bin` — Lower memory (128 bytes, always present). Decodes against `schemas/sff-8636/lower-memory.yaml`.
- `<stem>.page-00h.bin` — Upper Page 00h Administrative.
- `<stem>.page-01h.bin` — Upper Page 01h (deprecated stub in SFF-8636 v2.11).
- `<stem>.page-02h.bin` — Upper Page 02h User EEPROM.
- `<stem>.page-03h.bin` — Upper Page 03h Thresholds + Optional Channel Controls.

Pages 20h–21h (PAM4 monitoring) are not present in the OOM dumps — they apply only to PAM4-capable modules (typically 100G+ per lane), not to the older NRZ 40G/100G SR4 modules in this corpus.

## Index

| Stem | Vendor | PN | S/N | Date | Type | Module ID | Notable schema interactions |
|------|--------|----|-----|------|------|-----------|------------------------------|
| `finisar-ftl410qe3c-40g-sr4` | Finisar | FTL410QE3C | ETG09FZ | 2015-05-13 | 40GBASE-SR4 QSFP+ | 0x0D | Legacy QSFP+ identifier. Exercises 4-lane telemetry collapsed arrays. |
| `finisar-ftlc9551repm-100g-sr4` | Finisar | FTLC9551REPM | XUB0AAQ | 2015-09-26 | 100GBASE-SR4 QSFP28 | 0x11 | QSFP28 identifier. 4-lane 25G NRZ; exercises threshold sets on Page 03h. |
| `synthetic-qsfp-dac-40g-passive-cu` | OPENXCVR (synthetic) | SYN-QSFP-DAC | SYNTH000004 | 2026-05-26 | 40G QSFP+ passive copper DAC | 0x0D | No DDM: all-zero telemetry, connector=0x21. Exercises the no-monitoring lower-memory path for QSFP+. |
| `synthetic-qsfp28-bidi-100g-cwdm4` | OPENXCVR (synthetic) | SYN-QSFP28-BIDI | SYNTH000005 | 2026-05-26 | 100G CWDM4 QSFP28 (BiDi-style 2km SMF) | 0x11 | device_tech=0x4 (1550nm DFB), ext_spec=0x18 (100G CWDM4). 4-lane monitoring: Rx=0.5mW, Tx=0.4mW, bias=30mA. CC_BASE=0xEE, CC_EXT=0xD0. |
| `synthetic-qsfp28-aoc-100g-sr4` | OPENXCVR (synthetic) | SYN-QSFP28-AOC | SYNTH000006 | 2026-05-26 | 100GBASE-SR4 QSFP28 AOC (5m) | 0x11 | connector=0x01 (SC), device_tech=0x0 (850nm VCSEL), length_om4_m=5. 4-lane monitoring: Rx=0.6mW, Tx=0.5mW, bias=35mA. |
| `synthetic-sff8636-rev1-3` | SYN36-V-0103 (synthetic) | PN36-0103-TEST | SN36-0103-UNIT | 2026-05-26 | Revision 1.3 identity witness | 0x0D | Compliance 0x03; construction record checks every identity concept; retrospective 1.3 code, CLEI on Page 02h. |
| `synthetic-sff8636-rev1-4` | SYN36-V-0104 (synthetic) | PN36-0104-TEST | SN36-0104-UNIT | 2026-05-26 | Revision 1.4 identity witness | 0x0D | Compliance 0x04; construction record checks every identity concept; CLEI on Page 02h. |
| `synthetic-sff8636-rev1-5` | SYN36-V-0105 (synthetic) | PN36-0105-TEST | SN36-0105-UNIT | 2026-05-26 | Revision 1.5 identity witness | 0x0D | Compliance 0x05; construction record checks every identity concept; CLEI on Page 02h. |
| `synthetic-sff8636-rev2-0` | SYN36-V-0200 (synthetic) | PN36-0200-TEST | SN36-0200-UNIT | 2026-05-26 | Revision 2.0 identity witness | 0x0D | Compliance 0x06; construction record checks every identity concept; CLEI on Page 02h. |
| `synthetic-sff8636-rev2-8` | SYN36-V-0208 (synthetic) | PN36-0208-TEST | SN36-0208-UNIT | 2026-05-26 | Revision 2.8 identity witness | 0x0D | Compliance 0x08; construction record checks every identity concept; CLEI on Page 02h. |
| `synthetic-sff8636-rev2-11` | SYN36-V-0211 (synthetic) | PN36-0211-TEST | SN36-0211-UNIT | 2026-05-26 | Revision 2.11 identity witness | 0x0D | Compliance 0x09; construction record checks every identity concept; CLEI on Page 02h. |
| `synthetic-sff8636-rev2-12` | SYN36-V-0212 (synthetic) | PN36-0212-TEST | SN36-0212-UNIT | 2026-05-26 | Revision 2.12 identity witness | 0x0D | Compliance 0x0A; construction record checks every identity concept; CLEI on Page 02h. |

Revision witnesses are authored against their own schema windows, with fixed dates,
non-blank identity fields, and revision-defined checksums. Their `.construction.json`
companions record the bytes, row citations, revision and independent expected identity;
see [the corpus regeneration instructions](../README.md#revision-coverage-and-reproducibility).

## Future expansions

Deferred to later batches:

- BiDi QSFP+ (asymmetric wavelength, older 40G form factor)
- 100GBASE-LR4 (longer-reach optical, LAN-WDM 4×25G)
