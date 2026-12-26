# Changelog

All notable changes to `openxcvr-lib` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); the project uses
Cargo semver, so while the workspace is pre-1.0 every breaking change bumps
the minor version.

`0.2.0` is the first versioned release. This changelog covers the history
since the library split from `openxcvr-meta` on 2026-06-10. Changes before
the public Git history are recorded in the initial public snapshot
(`8f6b2ff6`); later citations refer to individual landed commits where listed.

## [Unreleased]

### Breaking changes

- Exhaustive matches on `openxcvr_core::selector::SelectorStep` must handle
  `WriteBankPage { bank, page }` (`490fae6a`). Write `[bank, page]` at offset
  126 in one transfer, even if only the bank changed. Return one result for
  that step. Never split the write or read upper memory before the core
  grants permission. An uncertain selection of CMIS 5.3 unbanked Page 01h
  can proceed to verification, but does not confirm a bank (`4ee19456`).
- Live `Xcvr` queries that would make a hazardous transfer now check the
  module header first. Hazardous means a read of CMIS or SFF-8636 upper
  memory (offsets 128 and above, Upper 00h included), a read with a
  clearing, acknowledge, unknown or write-only effect, or an SFF-8472 read
  that is not qualified passive.
  This covers `latched_flags`, `field_clearing`, `raw_page_clearing`, upper
  `raw_page`, `field` on such a target, and `get` on such a target when its
  plan does not already read the revision byte. After static admission,
  the query reads CMIS or SFF-8636 Lower bytes 0 and 1, or SFF-8472 A0h
  byte 0 and then byte 94. It returns `InvalidData` before the hazardous
  transfer if the identifier no longer routes to the opened family or the
  revision differs. The header bytes are not read again: a clearing Lower
  window, for example, now reads bytes 0–1 and then 2–127, and
  `field("vendor_name")` reads bytes 0–1 where it read byte 1. Update mocks
  that script exact live read sequences for these operations.
  Unchanged: static refusals still read nothing; `identity`, `summary`,
  `readings`, `media`, `health`, `status`, `get(Concept::Applications)` and
  other passive plans that already read the revision byte keep their traces,
  which are checked against the revision byte and against the identifier
  only when the plan reads it; `begin_*` steps and captured sources get no
  header read. `Xcvr::verify_standard` runs the same check on request.
  This is not continuity tracking: a replacement whose identifier routes to
  the same family with the same revision, or a swap during a query's
  transfers, goes undetected (`205a8d2f`, `6c794e70`, `48e7b8e8`,
  `8f5d1242`).
- `open_path` refuses files that are not regular files, such as FIFOs and
  device nodes, and files larger than 2 MiB. `open_eeprom` and the kernel
  EEPROM fallback open read-only; use `open_eeprom_transport` for a
  writable handle (`205a8d2f`).
- `Cdb::send` refuses a busy mailbox before writing, reads reply data only
  after success status `0x01`, and returns `CdbError::LplTooLong` for a
  request longer than the 120-byte LPL window (`fa520acd`).
- The Python and Go unified loaders refuse a library whose
  `openxcvr_unified_abi_version()` differs from the version they expect.
  Python still loads a library without that function; Go requires it,
  like every other entry point (`5564d1b4`).
- `openxcvr_unified_plan_control` and `openxcvr_unified_begin_control` now take
  `uint8_t on` (`0` or `1`, rejecting values `> 1` with `invalid_request`)
  instead of C `bool` to avoid invalid-boolean UB across the FFI boundary
  (pre-1.0 `0.3.0` / `SOVERSION 0`).

### Added

- `plan_select_application` admits CMIS 4.0, 5.0, 5.1 and 5.2 besides 5.3. It no
  longer refuses unused lanes because of DPInitPending, or of ExplicitControl
  staged with AppSel 0: real modules have both after their lanes were released,
  and neither affects the next Apply.
  A CMIS 4.0 module may report no configuration status. A change of its active
  set then shows that it accepted the Apply; if the lanes had the application
  before, the selection ends with `ConfigurationTimeout`.
  Deactivated lanes that are still configured are accepted when the selection
  takes all lanes of their data paths.
- `apply_application_select` waits after each write that the transport
  completes for as long as the module may refuse access.
- `media()` reports four more details that an operator reads from
  `ethtool -m`: `power_class` (1 to 8), `media_technology` (for example
  `eml_1310nm`, `tunable_c_band` or `copper_unequalized`),
  `wavelength_tolerance_nm`, and whether the module has a Tx and an Rx CDR and
  lets the host bypass each one (`tx_cdr_supported`, `rx_cdr_supported`,
  `tx_cdr_bypass_supported`, `rx_cdr_bypass_supported`). All are read for CMIS
  3.0 to 5.4. A bypass value is given only for a CDR that the module has.
  SFF-8636 2.11 and 2.12 report technology, tolerance and CDR presence; its
  power class and CDR on/off control are not reported. SFF-8472 has none of
  these. In C, `openxcvr_unified_media` grows at its end, with new concept codes
  312 to 318; no existing member, code or value changes.
- The schema key `count_offset` maps a zero-based code to the count it denotes.
- `open_mst`, `open_mst_transport` and `read_mst_switch`, over the new
  `openxcvr_transports::mst_vsc`, reach modules on NVIDIA Spectrum switches
  through the switch ASIC's own register mailbox on `/dev/mst/*_pciconf*`.
  They name a module by faceplate cage or by slot and module, reach banked
  pages, list the switch's cages, and need neither the `sx_core` driver nor
  NVIDIA's libraries. Only one OpenXCVR process may hold a module open for
  writing; the switch firmware and NVIDIA's own tools are not held off. In C:
  `openxcvr_unified_open_mst`, `_open_mst_transport` and `_read_mst_switch`.
  The switch gives a cage no number when it is disabled, when the one next to
  it is split eight ways and takes its ports, and for some seconds when the
  switch's software restarts. The list then shows it with the number 0, and
  opening a number that may be one of those is busy, not absent.
  OpenXCVR processes take turns at the mailbox through an `flock` of the
  device node, and one of them clears a semaphore ticket that a killed
  OpenXCVR process left behind. Another tool's ticket is never cleared.
  After each request they leave the mailbox alone for half the time that the
  request held it, at most 20 ms, because NVIDIA's tools only try now and then
  to get it.
  For a module that the switch reports an error for, the list has the switch's
  own words, such as `Shorted cable`, in `MstCage::error_text` and, in C, in
  `error_texts` of `openxcvr_unified_mst_switch`. A failed transfer to such a
  module gives them too. The switch keeps them with the port, so there are none
  for a cage without a number or a port that is down by command, and none when
  reading them failed.
- `xcvr::apply_control`, `apply_application_select` and `run_cdb` carry out
  one plan on a caller's transport when called, never repeat a write, and
  report what the module then showed. A control whose registers do not hold
  the written value is `ControlOutcome::NotHeld`. In C:
  `openxcvr_unified_apply_control`, `_apply_select_application` and
  `_run_cdb`.
- `openxcvr_unified_error_transport` gives C callers the transport's own
  failure kind and whether a write may have applied. Failures of
  `openxcvr_unified_transport_read` and `_transport_write` carry it too.
- `openxcvr_cmis::adapter::CdbRawPlan` plans a CDB exchange for an opcode
  given at run time, with the framing and checks of the typed plans.
- `Transport::keeps_short_writes_whole` says whether a two-byte write reaches
  the module as one transfer. It answers `false` unless a transport overrides
  it. `run_cdb` needs it for modules that start a command only that way.
- `open_sx_core` and `open_sx_core_transport`, over the new
  `openxcvr_transports::sx_core::SxCoreEeprom`, reach modules on NVIDIA
  Spectrum switches through the `sx_core` driver's per-page files, where no
  CPU i2c bus is wired to the cages. Writes to page selection and to the bytes
  the switch firmware owns (CMIS page 10h, and the module control and mask
  bytes) are refused before anything is sent. Rust only.
- Linux: `openxcvr_transports::gpiochip` (feature `linux-i2c`) verifies the
  opened GPIO chip descriptor before ioctls and exposes GPIO v2 chip and line
  information, exclusive line requests, logical values, and edge events.
  Directions and any initial output values are configured at acquisition;
  there is no direction-change API. `EBUSY` maps to `Busy` and is classified
  as retryable for a single-line request with neither effective edge flag
  set nor an effective nonzero debounce period, or an as-is request that sets
  no direction. GPIO failures that set `write_may_have_applied` can have
  changed line state. For gpiochip only, `ErrorKind::Invalid` no longer
  guarantees nothing was applied: `EINVAL` can follow line configuration,
  so callers must check `write_may_have_applied`.
  Edge reads retry `EINTR`, but not short reads. The kernel releases the
  lines when the last reference to the request descriptor closes.
- Export exact passive SFF detection windows after the identifier probe:
  SFF-8472 A0h byte 94 and bytes 92–93; SFF-8636 lower byte 1. SFF-8636
  status byte 2 remains a separately admitted startup-interrupt acknowledgment.
  Document how detection uses the existing insertion retry reducer.
- SFF-8636 Rev 2.11/2.12 raw read plans admit qualified bytes on Page 03h,
  the only nonzero page with qualified raw bytes. Pages 02h, 20h and 21h
  support selection confirmation when advertised, but raw preflight refuses
  all their bytes and returns no read plan. Selection requires exact byte-127
  readback before upper data; flat memory and missing advertisement do not
  admit nonzero pages. Upper raw writes remain refused.
- `openxcvr::unified::plan_identifier_probe` describes one passive read of
  lower/base byte 0 before revision detection. Use `dispatch_identifier_byte`
  to route the result without reading another byte. The caller admits and
  executes the transfer.
- `application::plan_activate_at` checks one-based bank-0 host placement,
  reported host/media counts, rank-paired advertised media placement and
  caller-supplied data path occupancy before staging. The legacy zero-based
  walk now refuses starts absent from the host assignment bitmap.
- `openxcvr::validated_write::plan_validated_write` combines write-memory
  access v2 with exact-revision schema permission and capability evidence.
  It returns selector prerequisites, exact writes, covered-cache
  invalidations and boundary effects. Password, vendor programming, CDB
  and CMIS byte-26 control remain separate procedures; raw-write and
  vendor-programming planners keep their existing contracts.
- Managed CMIS CDB can admit additional library-planned 5.3 commands with
  exact LPL and PM EPL reply footprints. New admissions bind a wall-valid,
  per-identity review to fresh command facts without changing the original
  0040h, 0041h and 0100h admissions. Abort Processing (0004h) is not admitted:
  admission requires an idle mailbox, so it cannot recover an outstanding command.
  Get Digest Signature (0404h) remains outside managed admission.
- Managed firmware download selects LPL (0103h) or EPL (0104h) using a
  successful 0041h advertisement and the Page 01h EPL capacity, matching the
  kernel's mechanism and block-size rules. The EPL command stages the
  lengths/checksum, LPL address, and EPL pages in that order before arming
  completion and triggering. Every transfer is qualified and recorded;
  offsets advance only on confirmed success, and uncertain writes are never
  replayed. `begin_managed_download_from_exchange` also accepts a settled,
  same-session 0041h rejection (0x41/0x42) for legacy 116-byte LPL blocks
  with no header or Abort capability. Firmware Download Abort (0102h)
  still requires a separate successful advertisement and does not imply
  rollback. Run (0109h) and Commit (010Ah) stay outside the transaction.
- A read-only Rust parity runner for all nine shared synthetic fixture kinds.
  Set `OPENXCVR_PARITY_FIXTURES` to require the hub corpus; isolated builds still
  run the in-memory fail-closed checks.
- Linux: `I2cDevBus::open_verified` refuses final symlinks and lets callers
  verify the locked adapter's descriptor metadata before any bus ioctl.
  The bus exposes `metadata` and `AsRawFd`; `I2cDev` adds `open_nofollow`
  and `metadata`. `I2cDevBus::open` still follows symlinks (`05be1e47`).
- CMIS 5.0–5.2 and 5.4 use edition-qualified tables for observation and
  readiness, and support password entry, named vendor programming and
  managed CDB information queries. Raw preflight and write planning cover
  qualified upper and banked ranges on CMIS 4.0, 5.0–5.2 and 5.4. The owner
  still proves module support and establishes selection before transfer;
  5.4 can address up to 32 lane banks when advertised. Unknown effects,
  clearing reads and password bytes are not admitted by raw preflight
  (`d7b934b7`).
- CMIS 4.0/5.3: positively screen observation reads in lower memory and
  Pages 00h, 01h and 11h; export bootstrap windows, reads-only Page 00h
  confirmation, selector layout, the scoped Page 01h footprint and
  typed prerequisite receipts without changing their JSON (`963dc642`).
- Raw preflight recognizes SFF-8636 and the separate SFF-8472 A0h (`0x50`)
  and A2h (`0x51`) targets for schema-qualified page-00h ranges. SFF write
  plans keep the exact writes and readback at one address in unselected
  memory. Preflight is not permission to write a register (`ab25f9e3`).
- SFF-8636 Rev 2.11 and 2.12 temperature, supply voltage and TX bias now
  classify as passive dynamic reads. Latched flags remain clear-on-read;
  older unqualified revisions and reserved or vendor-specific monitor bytes
  do not gain read-effect authority.
- Pure SFF basic observations need a positive SFF-8636 TX power advertisement
  before acquiring or reporting TX power. SFF-8472 plans do not perform a
  legacy A2h address change. Identity and capability reads use the existing
  pure requests (`ab25f9e3`).
- `openxcvr::core::types::management::lifecycle::probe_next_interval`
  (`ProbeCadencePolicy`, `PROBE_BACKOFF_SHIFT_MAX`) computes adaptive
  present-cage cadence and absent-cage geometric backoff from supplied
  policy facts (`644cd581`).
- `openxcvr::core::types::management::lifecycle::sff_retry_step` plans up to
  three retries after a matching SFF plug-in's identifier read fails. It uses
  regular presence samples and its own attempt count. Recovery calls for a
  status change, not a second insertion (`ab25f9e3`).
- CMIS: `application::plan_activate`, revision-qualified DPSM control and
  poll plans, `Cdb::plan_checked`, and firmware download and abort plans.
  Each plan returns exact transfers and reduces supplied results without I/O.
  Existing transport helpers drive the same steps. The plans do not expand
  production managed-CDB admission (`4c32077e`).
- `tools/gen-parity-header.py` generates a deterministic, dual-licensed C test
  header and JSON manifest from shared synthetic parity fixtures. It keeps
  independent expectations separate from donor results and verifies vendored
  copies against the fixture digests.
- `openxcvr_unified_abi_version()` in the unified C ABI, returning 1
  (`5564d1b4`).
- `Xcvr::verify_standard`. `Step` is `Send` (`205a8d2f`).
- CMIS: `network_path::provision_lanes` provisions a bank and host-lane
  mask on CMIS 5.1–5.4 and polls the selected lanes;
  `Npsm::current_cmis_state_for_rev` reads one host lane's state
  (`d604ed56`). `firmware::abort_download`, the CDB abort commands and
  `CmisCdbPmModuleEpl::read_records` for EPL replies (`fa520acd`).
  `Msm::step_checked` separates host writes from state changes the module
  makes itself; `CmisModule::page_checksums` (`264abb10`).
- Transports: `EepromFile::open_read_only` and
  `Memory::invalidate_selection` (`7e10f891`). The i2c-dev bus falls back
  to SMBus I2C block transfers on adapters without raw I2C
  (`I2cDev::smbus_read_i2c_block`, `I2cDev::smbus_write_i2c_block`,
  `SMBUS_I2C_BLOCK_MAX`) (`f425a0dc`).
- `openxcvr::detect`, `Detected`, `TransportErrorKind` and
  `XcvrError::from_module_error` (`2acc9303`). Python and TypeScript
  expose the generated page decoders (`d1d0e49d`).

### Deprecated

- `network_path::provision`: use `provision_lanes` with an explicit
  revision, bank and lane mask (`d604ed56`).
- `Sff8636Module::new`, `Sff8472Module::new` and
  `openxcvr_core::transports::LinuxI2cTransport`: use the family `open`
  constructors, or `openxcvr_transports::i2cdev::I2cDevBus` with
  `paged::Memory` (`c4a2bc1e`). `UnifiedModule::open_sff8636_mmap` and
  `UnifiedModule::open_sff8472_mmap`: use `openxcvr::open_path` or the
  family `open` constructors (`2acc9303`).

### Fixed

- TX bias and RX power, with their thresholds and health, are reported for
  CMIS 3.0, 4.0, 5.0, 5.1 and 5.2. Before, only 5.3 and 5.4 reported them. TX
  power is now also reported for CMIS 3.0 and 4.0. In those two editions the
  media lanes come from the advertised applications, because the lane mask is
  optional there. A CMIS 3.0 module's application list can now be read live.
  Modules with more than one lane bank are still refused, except QSFP-DD and
  OSFP: these connectors carry eight lanes, whatever bank count is advertised.
- Health gives no `verdict` or `tripped_bound` when all four thresholds of a
  quantity are stored as zero, for CMIS, SFF-8636 and SFF-8472. A module with
  its laser off and no bias thresholds was reported as `alarm`. The four
  bounds are still reported. Code that expects a verdict in every health
  record must accept its absence.
- `open_mst` and `open_mst_transport` refuse a page or bank that the module does not
  have, with `Unsupported`. The module selects page 00h or bank 0 instead and
  answers without an error, so reads returned other bytes as the requested ones,
  and a write went to another page or bank and read back as correct. An SN5600
  selects bank 0 for every bank number: an 800ZR module's 15 applications of bank 0
  were listed four times, as applications 1 to 60.
- A transfer to a module that a Spectrum switch is still initializing fails with `Busy`
  and says so. It failed with `Disconnected` and "the cage is empty", because the switch
  answers both the same way, for minutes after a start or a module reset.
- A bank that a live transport refuses as `Unsupported` is a gap in the source, as it
  is in a capture. The application list that needs it is not supplied, and its error
  says where the list breaks off. The other values of the area are returned.
- Live CMIS modules before 5.3 now report temperature and supply voltage,
  and applications 9 to 15. The live reader refused those bytes because their
  read effect was cited for 5.3 and 5.4 only; a capture always decoded them.
- `plan_low_power`, `plan_tx_disable`, `plan_reset` and
  `plan_application_provision` work on a handle that the library opened from
  a device, such as `open_mst` or `open_sx_core`. They returned
  `Unsupported`, although a plan writes nothing.
- SFF-8636 raw read planning on older paged revisions without a supported
  selector layout reports unsupported page selection for upper reads, even
  on Page 00h.
- The Rust parity runner replays occupied and sick parent admission, terminal
  CDB removal with generation fencing, and thermal protection from the supplied
  control byte. It reports the linked SFF-8472 plan gap separately from matches.

- `I2cDevBus` checks plain `I2C_SLAVE` before each transfer, even at the
  same address. If a kernel driver has bound the address, it reports
  `Busy` with `write_may_have_applied == false` (`05be1e47`).
- SFF-8472 `basic_observation` preserves DDM decoded from caller-supplied
  A2h bytes even when reaching A2h required the legacy address change.
  `basic_observation_plan` still does not request direct A2h reads in that
  case (`ab25f9e3`).
- `Memory` selects the requested page again after a lower-memory write
  (`7e10f891`).
- Opening a `CmisModule` reads only the revision byte and no clear-on-read
  flags (`264abb10`). `Sff8636Module::module_state` reads only the
  startup status byte and the module alarm latches instead of the whole
  lower page, SFF-8636 monitors check the advertised capability first, and
  SFF-8472 base-diagnostics reads no longer reach the selected A2h upper
  page (`514560bf`).
- Generated Rust page bindings honour per-revision bit widths
  (`194067aa`). CMIS DPSM and NPSM state machines apply only from the
  revisions that define them (`1fdeadb9`).
- Schema loading rejects unresolved references and overflowing
  expressions (`7277a5fd`), and a `renamed_from.old_name` that collides
  with a current field in the same page, including its own name
  (`d245d6fb`, `0489c24c`).
- CMIS attestation checks the status echo, certificate index and the
  64-byte signature length (`d604ed56`).
- Go exports generated SFF-8472 page types, decoders, setters, and checksum
  helpers in PascalCase (for example, `DecodePageA0hBaseMemory`). Generated
  PHP SFF-8472 classes use matching PascalCase names and PSR-4 filenames
  (for example, `PageA0hBaseMemory.php`). Update direct references to the
  previous names.
- Generated page bindings preserve the full width of multi-byte bitmaps and
  do not overwrite neighboring bytes when writing three-, five-, six-, or seven-byte bitmaps. Go uses
  `uint64` for whole-byte bitmaps four bytes and wider and `uint32` for `u32be`.

- `CmisModule` returns `None` for the CMIS 5.4 unavailable temperature and
  supply-voltage codes rather than reporting −128 °C or 0 V. Earlier
  revisions retain their numeric readings.
- `BufTransport` rejects reads outside its single bank-zero image instead
  of reporting SFF-8472 identity bytes as diagnostics. Use separate A0h
  and A2h files with `UnifiedModule::open_sff8472_mmap` (`b29261db`).
- After a failed data transfer, `Memory` selects the requested page again
  on the next paged access. It does not retry the failed request.
- Python's CMIS VDM decoder rounds F16 samples once, matching the Rust
  binary64 result for every encoding.
- The unified API rejects a labeled capture when its identifier belongs to
  the other address layout. Previously, for example, it could report vendor
  data from an SFP A0h file as if it were CMIS Page 00h.
- Schema validation reports malformed YAML and empty documents instead of
  skipping them when PyYAML is present. Unknown options are usage errors.
- Documentation checks follow local section links and indented reference
  definitions, and distinguish versioned shared libraries from section 3
  manuals.

## [0.3.0] — 2026-11-30

### Unified API

- **Schema-driven unified surface.** The `schemas/unified/` vocabulary
  declares areas and concepts, family field rows bind concepts with
  `provides`, and the generator emits the Rust unified types, binding
  tables and the concept-by-family-by-revision support matrix; invalid
  bindings fail generation (`13522c5e`, `7e2ce534`, `94ffb9be`,
  `f1e90544`, `ebd5ec9b`, `02a5cf8f`).
- **`Xcvr` handle and front door.** `open_path`, `open_bytes` and
  `open_transport` return the `Xcvr` handle (`26361b0f`); `open_path`
  detects every capture layout and is never told which one it found
  (`391742f1`); the Linux sources `open_i2c`, `open_eeprom` and
  `open_kmod` open live modules (`67f3dd3a`); and the crate root and
  prelude export the unified API first (`6fbeb40e`). Reaching underneath
  stays available through `field` / `field_clearing`, `raw_page` /
  `raw_page_clearing` and `family()` (`b9e87e3b`).
- **Areas.** The handle answers `identity` (`4b6b9b78`, `f1e90544`),
  `media` (`1b9d9da4`), `readings` (`d8bc07a0`), `health` — thresholds
  evaluated against the live reading (`394dbd43`) — `status` and
  `latched_flags` (`ea252250`), `summary`, which composes the areas and
  leaves out unsupported ones (`9a71dc3c`), and `vdm` and `firmware`
  (`600f0343`); `get`, `supports` and `capabilities` answer per concept
  (`4b6b9b78`). Every result carries its family, reported and decoded
  revision and assumed-revision record, and encodes as canonical
  RFC 8785 JSON (`ed0047c2`).
- **Pure basic observation.** `xcvr::pure::basic_observation_plan` stages
  basic monitor reads over a caller-supplied snapshot, and
  `xcvr::pure::basic_observation` returns the lossless per-field result without
  performing I/O (`5c92d899`).
- **Control plans.** `plan_tx_disable`, `plan_low_power`, `plan_reset`
  and the single-exchange application-provision plan return an ordered
  `ControlPlan` of writes and passive confirmations that the caller
  executes; `ControlPlan::check` compares the readback against the
  confirmations (`26930059`). The plans and `check` are also generated
  for C, Python, Go and PHP, and no wrapper executes a plan
  (`03c156db`).
- **Caller-driven steppers.** Firmware update (`98a7bae4`),
  application select (`plan_select_application`, `507a7359`) and
  diagnostics (`plan_diagnostics`, `d7ec9c6c`) advance one caller-
  performed write, read or bounded wait at a time and never perform
  I/O themselves; `vdm()`, `firmware()` and the three steppers are
  exposed in C, Python, Go and PHP with parity goldens (`458e3a8e`).
- **Unified C library and language bindings.** The generated C result
  structures and `openxcvr/unified.h` use the vocabulary's stable
  codes (`ea99b0a5`); the one `openxcvr_unified` library (static and
  shared, with `openxcvr-unified.pc`) carries the open calls,
  capabilities, identity, canonical-JSON entry points and free
  functions, and the artifacts workflow was updated for the renamed
  crate (`db4f7cce`). Python (`052b75b3`), Go (`efe02afa`) and PHP
  (`fcb6b766`) wrappers open modules through that library, and the
  live opens, capture layouts, caller transport, `field`, `raw_page`
  and `family()` equivalents are available in C, Python, Go and PHP
  (`6294c0a4`). Canonical-JSON parity goldens (`c32d494d`) and an
  inspect example in each language (`578f2283`) pin the surface.
- **Transport error provenance.** `XcvrError` preserves structured
  transport detail — the transport error kind, whether a write may
  have applied, and the source error — through `transport_detail()`
  and `Error::source`, while keeping `Clone`, `PartialEq` and `Eq`,
  and `openxcvr::classify` reads through it (`979998b7`).
- **C build and artifacts.** `-DOPENXCVR_C_UNIFIED=ON` builds the
  portable unified C library independently of the Linux-only
  `-DOPENXCVR_C_RICH=ON`, so the artifact legs can build and install
  `libopenxcvr_unified`, `unified.h` and `openxcvr-unified.pc` on
  Linux, macOS and Windows (`c64a14de`; the unified library and workflow
  rename landed in `db4f7cce`).
- **Pre-release ergonomics.** Python exports `unified` cleanly while
  zero-native-library imports keep working, the PHP package metadata
  names all three families and suggests `ext-ffi`, and the prelude
  and guides distinguish the `Xcvr` handle from `UnifiedModule`
  (`b049be5e`). The README, consumer guide and per-language quickstarts
  lead with the unified API (`1494b197`).

### Breaking changes

- **BREAKING** The Python, Go and TypeScript facade decode functions
  (`decode_cmis`, `decode_sff8636`, `decode_sff8472` and their Go and
  TypeScript equivalents) now reject unspecified (`0x00`) and
  unrecognized revision bytes exactly as the Rust `Rev` constructors
  do, instead of accepting bytes such as `0x55` as a future revision;
  explicit SFF union-view entry points cover unspecified captures
  (`c9a9a6ce`).
- **BREAKING** The C unified options structure gained the appended
  `acknowledge_startup_interrupt` field; binaries built against an
  earlier development header must be rebuilt and must zero-initialize
  the options before setting their size and flags (`3d42c130`).
- **BREAKING** The Rust interface crate at `bindings/c/rich-ffi` was
  renamed to `bindings/c/unified-ffi` (package `openxcvr-unified`,
  library `openxcvr_unified`); the `openxcvr_c_rich` symbols and
  header are kept, but build rules that named the old crate path or
  package must move (`db4f7cce`).
- **BREAKING** QSFP-DD (`0x18`) and OSFP (`0x19`) modules route to
  CMIS for every lower byte 1, so a module reporting byte 1
  `0x03`..`0x0A` is no longer decoded as SFF-8636 (`7ea4a25b`).
- **BREAKING** Building `openxcvr` with `--no-default-features` is
  now the `linux-i2c` opt-out: it drops `i2cdev` and `libc`, and
  `open_i2c` and `open_kmod` return `Unsupported` in that build
  (the Linux default build is unchanged) (`e913653e`).

### Changed

- `open_i2c` now opens CMIS 3.0 (including an assumed 3.0) and opens supported
  SFF-8636 revisions when `acknowledge_startup_interrupt` is enabled. SFF-8636
  startup reads only the status byte; `not_ready` (stable error code 9) means
  the module is still starting and no handle was opened. Passive
  `discover_layout` retains both refusals.
- Zero-initialize C unified options before setting their size and flags.
  Binaries built against an earlier development header must be rebuilt:
  the appended `acknowledge_startup_interrupt` field can occupy former padding
  without changing the options struct's size. The unified header is unreleased.

- Caller-owned family page reads return proven windows, effect-withheld windows,
  absences and a separate list of unresolved catalog candidates. Neither read
  mode probes unresolved windows, and clearing advice is only supplied for
  windows whose effects that call can consent to.

- Plan and decode readable fields that share a byte with write-only bits (for
  example CMIS `low_pwr_request_sw` alongside `software_reset`). CMIS 3.0/4.0
  specify zero readback for WO and software reset; the CMIS 5.0–5.3 access
  tables allow reads of WO elements with unpredictable values and specify zero
  for WO/SC. SFF-8636 Rev 2.12 § 6.2.10 defines no read effect for its
  write-only password bytes. A write-only field still has no readable value;
  the managed raw confidentiality preflight is unchanged.

- Correct SFF-8472 A2h page admission: page 00h is unconditional, page 01h
  needs paging, page 02h needs paging plus tunable/RDT/RPM support, and page
  03h needs paging plus additional-page advertisement and remains unresolved
  without active discovery. Numeric instance selectors in `present_when` are
  resolved and range-checked. DDM advertisement now qualifies diagnostic
  monitoring fields rather than the A2h address or upper-page user EEPROM.
  CMIS bank codes are revision-aware: BanksSupported 10b is reserved at 3.0
  and advertises banks 0–3 only from 4.0.

- Rust family catalogs now carry schema-derived page presence and bank limits,
  composed with field presence. Passive field/concept/capability plans stage
  recursive advertisements before selecting dependent pages or banks; false,
  missing and unevaluable prerequisites stay distinct, including for captures.
  C catalogs retain their existing field-only surface. CMIS CDB EPL conditions
  now exclude reserved instance/page-count codes and enforce each EPL threshold.
  Bank limits gate banks above 0 only; bank 0 remains readable whenever its
  page is present, without a bank-limit advertisement prerequisite.
- The shared condition language gains grouping `( )`, disjunction `||`
  (lower precedence than `&&`) and a typed `unresolved("<reason>")` term for
  evidence a passive page-read mechanism cannot obtain (parsed as a tree,
  never by string splitting; malformed text still fails generation).
  Conditions evaluate in three-valued logic: `&&` is false if any operand is
  false, true if all are true, otherwise unknown; `||` is true if any operand
  is true, false if all are false, otherwise unknown. An unknown result
  reports not-supplied when any undetermined operand is missing and
  unsupported otherwise, keeps the opaque reason in either case
  (`FieldObservation::presence_reasons`, new and therefore **breaking** for
  exhaustive struct literals), never triggers CDB traffic, and never selects
  or decodes the target page. Staged planning evaluates held evidence first:
  a decisive operand decides without waiting for siblings, and only
  prerequisites that can still change the result are staged. The optional
  pages the schemas left unconditional now carry cited conditions: CMIS
  03h/04h/05h/12h/13h/14h/15h/16h (per-page advertisement bits, CMIS 5.3
  § 8.6/§ 8.7/§ 8.8/§ 8.11/§ 8.12/§ 8.13/§ 8.14/§ 8.15), CMIS 18h/19h
  (passive alternative `||` VCS-support conjunction with an unresolved
  VCS-Descriptor term, CMIS 5.3 § 8.17/§ 8.18, CMIS-VCS 1.0 § 4.4/§ 6.3),
  SFF-8636 page 22h (`unresolved`: no advertisement bit exists,
  SFF-8636 Rev 2.12 § 7). SFF-8472 DDM advertisement (A0h byte 92 bit 6,
  Rev 12.5a § 8.9 Table 8-5) qualifies diagnostic fields, not the A2h page.
  Mandatory pages stay
  unconditional only with a normative citation in a schema comment (CMIS
  00h/01h/02h/10h/11h and lower memory, CMIS 5.3 § 8.1.2; SFF-8636 lower and
  upper 00h, Rev 2.12 § 6.1; SFF-8636 page 03h, implemented whenever upper
  memory is paged, Rev 2.12 § 6.1 and Table 6-3 Flat_mem; SFF-8472 A0h,
  Rev 12.5a § 1, and A2h base/page 00h, Rev 12.5a §§ 4.1/11).
- The public `ObservationState::NotAdvertised` variant is new (**breaking**
  for exhaustive matches). A passive field-level presence mismatch now reports
  `NotAdvertised` where it previously reported `Invalid`.

- QSFP-DD (`0x18`) and OSFP (`0x19`) route to CMIS for every lower byte 1.
  SFF-8024 Rev 4.14 Table 3-1 names CMIS as their only management interface
  (QSFP+/QSFP28 say "SFF-8636 or CMIS"); CMIS 3.0 section 1.1 is not
  backwards compatible with SFF-8636, and Table 18 defines byte 1 as the
  CMIS revision; Linux ethtool (`netlink/module-eeprom.c`) and the OpenXCVR kernel module
  (`plugins/cmis/probe.c`) treat `0x18`/`0x19` as CMIS whatever byte 1 says.
  A QSFP-DD/OSFP reporting byte 1 `0x03`..`0x0A` is no longer decoded as
  SFF-8636. An unknown CMIS revision byte is refused unless the caller opts
  in with `assume_nearest_revision`.
- OpenAPI `info.version` is `0.4.0`. `CmisLaneStatus` requires `rx_los` and
  `tx_fault`; a required-key addition is breaking, and the v0.2/v0.3 scope
  narrative had not recorded it.
- Regeneration equality now refreshes
  `bindings/typescript/generated/openapi/cmis.ts` through `openapi-typescript`
  (`tools/regen-typescript.sh`, via `tools/regen-all.sh`). A stale artifact
  fails the gate. `npm test` already failed on that drift
  (`bindings/typescript/tests/openapi_types.test.mjs`).
- Changelog MSRV wording corrected to the live gate: blocking
  `rust-version = 1.82` (`.github/workflows/publish-check.yml` job `msrv`),
  not a non-blocking 1.75 job. See `docs/versioning.md`.

### Added

- Unified handle Linux sources: `open_i2c` (bus number or device path),
  `open_eeprom` and `open_kmod` (bank 0 kernel EEPROM map). All three
  return `Unsupported` on other platforms.
- `live::discover_layout_with_options` applies the per-open
  `assume_nearest_revision` policy without relaxing SFF-8636 or CMIS 3.0
  passive-layout refusals.

- **Consumer guide** (`docs/consumer-guide.md`, registered as a required
  documentation entry point): architecture walkthrough (detect → decode →
  decide → planned effects; execution ownership stays with the daemon),
  per-family quickstarts pointing at the runnable examples, revision handling
  (fail-closed, never assume-latest), and the error-handling guide.
- **Error catalog** (`docs/error-catalog.md`): every consumer-facing error
  type and variant mapped to meaning and retry guidance.
- **Error predicates**: `ModuleError::is_unsupported_revision()`,
  `DetectError::is_unsupported_revision()`,
  `EncodeError::is_unsupported_in_revision()`,
  `MgmtError::is_unsupported_in_revision()`,
  `openxcvr_transports::Error::is_timeout()` / `is_retryable()`, and
  `openxcvr_transports::classify` (`transport_failure` / `is_timeout` /
  `is_retryable` over `ModuleError`, re-exported as `openxcvr::classify`).
- **Capture distillation** (`tools/distill-capture.py` +
  `tools/test_distill_capture.py`): scrubs a private raw module capture into
  synthetic-fixture builder inputs (vendor identity replaced, layout
  preserved, checksums recomputed) so real-module evidence can grow the
  golden corpus without vendor-derived captures landing in the repository;
  workflow documented in the tool docstring and `tests/fixtures/README.md`.

### Fixed

- Banked CMIS selections write BankSelect and PageSelect in one WRITE,
  including page-only changes (CMIS 5.3 § 8.2.15).
- Linux I2C bank/page hold and bus-free constants match CMIS 5.3
  Table 10-4 tBPC (10 ms) and Table B-4 tBUF (20 µs).
- SFP `EepromFile` accepts the 7-bit `0x50`/`0x51` aliases as well as
  `0xA0`/`0xA2`, including the unified handle's identifier probe.

- C-CMIS 64-bit PM/FEC counters were decoded little-endian; they now decode
  MSB-first as the specification states.
- Generated C page structs include `u64le` and `u64be` fields as `uint64_t`,
  decoded in the field's byte order. The 16 little-endian error and bit
  counters of CMIS Page 14h were previously left out of
  `openxcvr_cmis_page14h_diagnostics_results`; adding them changes that
  struct's layout.
- **BREAKING** The Java, C# and PHP bindings decode `u64le` and `u64be` fields
  as exact unsigned values: `java.math.BigInteger` in Java, `ulong` in C#, and a
  decimal `string` in PHP (arrays of those for instanced fields). Values at or
  above 2^63 previously decoded as negative. This changes the type of the 16
  CMIS Page 14h error and bit counters in those three bindings.
- **BREAKING** The SFF-8472 revision domain now matches Table 8-8 of the
  specification (checked against the Rev 12.3, Rev 12.4 and Rev 12.5a
  documents): compliance byte `0x08` decodes to Rev **12.3** (previously
  "12.0", a label none of the cached documents gives any code; Linux
  `include/linux/sfp.h` still names 0x08 `SFP_SFF8472_COMPLIANCE_REV12_0`) and
  `0x09` to Rev **12.4**
  (previously "12.3"). The public constant `Rev::SFF8472_12_0` is removed
  with no alias, and `Rev::SFF8472_12_4` is added; a module reporting 12.3
  or 12.4 compliance previously decoded to the wrong revision label.
  SFF-8472 field windows were re-qualified against the cached documents:
  the equalization controls (A2h 114-115) move from `12.0` to `12.3`, the
  byte-62 64GFC register, the A2h 118.4/118.2 bits and the Section 9.6
  enhanced-feature fields move from `12.5` to `12.4`, and the RDT value
  (A2h page 02h byte 131) moves from `12.5` to `11.4`. The generated
  per-revision modules rename accordingly (`v12_0` disappears, `v12_4`
  appears) on every binding surface.

## [0.2.0] — 2026-11-11

The initial public snapshot (`8f6b2ff6`) preserves this release and its
original attribution; the individual development commits predate public Git
history.

### Specification coverage

Seven specification namespaces landed or advanced:

- **CMIS 5.4** — CDB command deltas CDB-01..12, VDM deltas with repaired VDM
  since windows VDM-01..03, VDM enumeration gated on advertised groups,
  synthetic VDM/threshold/mask fixtures and golden.
- **C-CMIS 1.5** — new namespace for OIF-C-CMIS-01.5, registered as a
  companion spec in codegen, markdown reference surface.
- **CMIS VCS 1.1** — new namespace for OIF-CMIS-VCS-01.1, codegen
  registration, reference render.
- **CMIS FF 1.0** — new namespace for OIF-CMIS-FF-01.0 page 05h, codegen
  registration.
- **CMIS LT 1.0** — new namespace for OIF-CMIS-LT-01.0 pages 08h, 50h-53h,
  tools registration, bindings and markdown surfaces.
- **SFF-8024 4.14** — registry advanced to Rev 4.14, emitter expectations
  pinned, all surfaces regenerated.
- **SFF-8636 2.12** — namespace advanced to Rev 2.12 with optional page 22h
  (High Accuracy Timing), revision domain registration.

### Any-version unified interface

One entry point that detects the module family and revision instead of the
caller pre-picking a typed API:

- `openxcvr::unified::detect(transport)`: pure two-byte family routing plus
  the family's revision byte, failing closed (`DetectError::UnsupportedRev`)
  on unknown identifiers or unspecified revisions — never an assume-latest
  fallback.
- `open_auto` any-version factory over every family.
- Any-version SFF layout detection through the detect machinery.
- SFF adapters: detect-once `Ctx`, per-revision compiled dispatch, canonical
  projection.
- Schema revision-lineage windows (`since:`) with per-revision generated
  decoders on every surface.
- Family-aware revision domain (SFF-8636 + SFF-8472) with CMIS parity
  preserved; SFF field-catalog per-rev spans, family-domain checked pages,
  tier-2 legacy SFF-8079 application-select windows.

### Stateful runtime (generated FSMs and pillars)

The library's runtime-management surface: pure decisions over caller-supplied
observations, generated from the schema, with no autonomous I/O.

- Pure generic FSM runtime types and evaluators.
- CMIS adapters consume the generated FSMs: dedup, revision gating, planners.
- FSM v2: Resetting/Reset/MgmtInit modelled as unreported states (schema v2 +
  machine-space emission), `step_transition` and family readiness.
- Runtime-management pillar slices: thermal, lifecycle, cache, retry, CDB
  fencing, deepened scheduling/cache/operations contracts,
  scheduling/admission remainder, operations/cache plans, MgmtInit→ModuleReady
  edge, readiness poll facade.
- SFF readiness: sff-8636/sff-8472 pure monitor-data readiness walks (DNR
  predicate + poll plan), byte-2 startup-interrupt acknowledge read effect,
  sff8636 Page 03h threshold evaluation, LaneStatus per-lane signal flags and
  sff8472 adaptive-EQ.
- C behaviour-table emitter for the generated state machines with runtime
  compile gate.

### Error/mutator hardening — BREAKING

- Generated mutators now take the page's fixed-size `&mut [u8; N]` (N =
  declared page size) instead of raw slices: a short buffer is a compile
  error, never a runtime panic; instanced/indexed setters validate the index
  and return `Result`.
- Typed error causes preserved through `ModuleError` and the CMIS error enums,
  with integration adaptations.

### API ergonomics — BREAKING

- Removed the placeholder `Module::cdb_run` / `Module::data_path_states`
  defaults and the empty `DataPathState`/`CdbCommand`/`CdbReply` stub types:
  they advertised a capability nothing implements; the typed CDB API is the
  `CmisModule` `cdb_send` path and data-path state is exposed via `lanes()`
  and the DPSM.
- Error types made usable and extensible: programming refusal errors carry
  nested sources and a current CDB claim, public refusal types implement
  `Display`/`std::error::Error`, nested error sources preserved and extensible
  public errors marked `#[non_exhaustive]`.
- Non-breaking additions from the same wave: `UnifiedModule::Custom` boxed
  `dyn-Module` route for user transports, `missing_docs` completed and enabled
  across core/sff/transports, `must_use` on pure decisions.

### Bindings VDM parity

VDM facades over CMIS Pages 20h-2Fh with golden parity in every binding:

- C, C#, Java, PHP, TypeScript, Python, Go; earlier Python/Go VDM parity work.

### Onboarding

Quickstart and per-language onboarding docs: runnable
`openxcvr` example and repo-root precondition, Python public
facade/install route/page dictionary keys, TypeScript
`decodeCmis` quickstart and local distribution route, Go README
with input struct conventions.

### CI and fuzzing

- Supply-chain gates: cargo-deny (licenses/advisories/bans/sources,
  `deny.toml`) and cargo-semver-checks armed on the first release tag.
- MSRV job for `rust-version = 1.75` with MSRV-aware lockfile resolution (non-
  blocking when introduced; it is not the live gate). The live job is blocking
  `rust-version = 1.82` (`publish-check.yml` job `msrv`); see
  `docs/versioning.md`.
- Standalone docs reference-scope validation job; `go vet` in the parity
  matrix.
- Property/fuzz: proptest suites for every generated page decoder family and
  the CMIS CDB reply parser, and cargo-fuzz targets for the hottest decode
  entry points.
- Regeneration equality gate, clean-by-default and fail-closed snapshotting;
  registered CTest suite for the C binding; workflow token permissions limited
  to read.
