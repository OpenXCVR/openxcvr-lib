# openxcvr-lib

Open a pluggable transceiver and read its identity, temperature, voltage,
health, and status with one API. The unified `Xcvr` handle works with
captures, in-memory bytes, and live modules. You use the same queries
whether the module follows CMIS, SFF-8636, or SFF-8472. Each result identifies
the standard and revision used to decode it. See the
[documentation map](docs/README.md) or [consumer guide](docs/consumer-guide.md).

## Get started

With Rust and Cargo installed, run this from the repository root. It reads
a synthetic capture, so you need neither a module nor device permissions.

```sh
cargo run --quiet -p openxcvr --example inspect -- tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin
```

The JSON identifies vendor `CMIS_5_2_SYNTH` and CMIS revision `5.2`.
The decoder recognized the reported revision, so `identity.standard.assumed`
is `false`. The `supported` list names the concepts you can query.

To use the same sample in your own program, choose a quickstart:
[Rust](docs/guides/quickstart.md),
[Python](docs/guides/quickstart-python.md), [Go](docs/guides/quickstart-go.md),
[PHP](docs/guides/quickstart-php.md), or [C](docs/guides/quickstart-c.md).
Each quickstart shows how to switch from the sample to a live Linux module.

The [consumer guide](docs/consumer-guide.md) explains when to use the handle,
the pure API, or the retained family-specific decoders. The library does not
poll or schedule I/O for you. You choose the source and when to query it.

## What it supports

| Family | Modules | Revision handling |
| --- | --- | --- |
| CMIS | QSFP-DD, OSFP, DSFP and other CMIS form factors | Detects CMIS 3.0, 4.0 and 5.0–5.4 from lower-memory byte 1. |
| SFF-8636 | QSFP+, QSFP28 | Detects the compliance code in lower-memory byte 1. |
| SFF-8472 | SFP, SFP+, SFP28 (addresses A0h and A2h) | Detects the compliance code in A0h byte 94. |

An unknown identifier is always refused. Unknown and unspecified revisions
are refused by default. The unified API can use the nearest supported
revision only if you enable `assume_nearest_revision` for that open; the
result marks the assumption. See [revision handling](docs/guides/concepts.md#revision-handling).

The schemas also describe C-CMIS, ELSFP, CMIS-LT and CMIS-VCS. Those appear in
the [generated reference](docs/reference/index.md), but the unified module
handle does not open them.

The unified handle is available in Rust, C, Go, PHP and Python. For the
other generated decoders (C#, Java and TypeScript) and the OpenAPI schemas,
see the [bindings index](bindings/README.md).

## Where to go next

| You want to | Start at |
| --- | --- |
| Read a module from Rust | [Quickstart](docs/guides/quickstart.md), then the [API guide](docs/guides/api-guide.md) |
| Follow the guides in order | [Consumer guide](docs/consumer-guide.md) |
| Solve one specific task | [Task cookbook](docs/cookbook.md) |
| Use another language | [Bindings and quickstarts](bindings/README.md) |
| Build against the C SDK | [C SDK](bindings/c/README.md) |
| Look up a field, page or enum | [Generated reference](docs/reference/index.md) |
| Understand an error | [Error handling](docs/guides/error-handling.md) and the [error catalog](docs/error-catalog.md) |
| Understand how the library is built | [Architecture](docs/architecture.md) |
| Change a schema, the generator or a page | [Contributing](docs/contributing.md) |
| Read intent, license, and release notes | [INTENT.md](INTENT.md), [LICENSE](LICENSE), and [CHANGELOG.md](CHANGELOG.md) |
| See every page | [Documentation map](docs/README.md) |

## Repository layout

| Path | Contents |
| --- | --- |
| [`schemas/`](schemas/README.md) | Authored YAML schemas and enum registries: the source of every generated surface. |
| [`crates/`](crates/openxcvr/README.md) | The Rust workspace: core types, one adapter per family, transports, the code generator, and the `openxcvr` front-door crate. |
| [`bindings/`](bindings/README.md) | Generated binding surfaces and their hand-written facades. |
| [`docs/`](docs/README.md) | Guides, cookbook, architecture, and the generated reference. |
| [`tests/fixtures/`](tests/fixtures/README.md) | EEPROM fixture corpus with source notes. |
| [`tests/golden/`](tests/golden/README.md) | Decode-fidelity golden outputs. |
| [`tools/`](tools/) | [Schema validation, regeneration](docs/contributing.md) and fixture conversion. |

## Verification

`cargo test --workspace` also checks the Rust doctests in these documents.
`python3 tools/test_quickstarts.py` runs the published Linux quickstart commands;
install the toolchains in the five quickstarts first. See
[docs/contributing.md](docs/contributing.md) for the full check set and
[docs/testing.md](docs/testing.md) for what each test layer verifies.

## Status and boundaries

Version 0.3.0, MIT licensed, minimum supported Rust 1.82. Workspace crates are
`publish = false`; [versioning](docs/versioning.md) says how versions are
named. Decoding a revision from the schemas does not qualify any particular
hardware. The library reads only on request and does not execute control
plans. The kernel module, userland tools, and packaging are separate.
