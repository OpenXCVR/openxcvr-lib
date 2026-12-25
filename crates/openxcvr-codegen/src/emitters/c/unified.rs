//! The C ABI and its dependency-free Rust mirror, from the validated model.
use std::{collections::BTreeSet, fmt::Write};

use anyhow::{bail, Context};
use heck::ToPascalCase;

use crate::ir::unified::{UnifiedConcept, UnifiedFile, UnifiedModel};
use crate::ir::unified_abi::UNIFIED_ABI_VERSION;
use crate::ir::unified_lower::{
    require_positive_code, LoweredConcept, LoweredUnified, UnifiedValueKind, SUMMARY_AREAS,
};

const PREFIX: &str = "openxcvr_unified_";
const ABI_VERSION: u32 = UNIFIED_ABI_VERSION;

/// Emit result layouts, stable codes, and the owned unified call surface.
pub fn emit_unified(model: &UnifiedModel) -> anyhow::Result<Vec<UnifiedFile>> {
    let lowered = LoweredUnified::lower(model)?;
    let mut abi = Abi::default();
    writeln!(abi.c, "#define OPENXCVR_UNIFIED_ABI_VERSION {ABI_VERSION}u")?;
    writeln!(
        abi.rust,
        "pub const OPENXCVR_UNIFIED_ABI_VERSION: u32 = {ABI_VERSION};"
    )?;
    abi.codes("family", &[("cmis", 1), ("sff_8636", 2), ("sff_8472", 3)]);
    abi.codes(
        "reason",
        &[
            ("family_has_none", 1),
            ("revision_has_none", 2),
            ("not_advertised", 3),
            ("not_supplied", 4),
        ],
    );
    let error_kinds = [
        ("unsupported", 1),
        ("unknown_revision", 2),
        ("unknown_identifier", 3),
        ("not_supplied", 4),
        ("invalid_data", 5),
        ("transport", 6),
        ("state_changing_read", 7),
        ("invalid_request", 8),
        ("not_ready", 9),
    ];
    abi.codes("error_kind", &error_kinds);
    abi.lookup(
        "error_kind_code",
        error_kinds
            .iter()
            .map(|(n, c)| (n.to_string(), *c))
            .collect(),
    );
    abi.rust.push_str(&format!(
        "pub const ERROR_KINDS: &[&str] = &{:?};\n",
        error_kinds.map(|(n, _)| n)
    ));
    let concept_codes = lowered
        .concepts
        .iter()
        .map(|c| Ok((c.snake_ident.clone(), c.require_code()?)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    abi.codes_owned("concept", &concept_codes);
    abi.lookup(
        "concept_code",
        lowered
            .concepts
            .iter()
            .map(|c| Ok((c.full_name.clone(), c.require_code()?)))
            .collect::<anyhow::Result<Vec<_>>>()?,
    );
    let areas = lowered
        .areas
        .iter()
        .map(|a| Ok((a.area.name.clone(), a.require_code()?)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    abi.codes_owned("area", &areas);
    abi.lookup("area_code", areas);
    abi.lookup(
        "reason_code",
        vec![
            ("family_has_none".into(), 1),
            ("revision_has_none".into(), 2),
            ("not_advertised".into(), 3),
            ("not_supplied".into(), 4),
        ],
    );
    abi.structure(
        "text",
        vec![
            ("data".into(), Ty::Pointer(Box::new(Ty::Char))),
            ("len".into(), Ty::Size),
        ],
    )?;
    abi.structure(
        "dbm",
        vec![("no_power".into(), Ty::Bool), ("dbm".into(), Ty::Double)],
    )?;
    abi.structure(
        "standard",
        vec![
            ("family".into(), Ty::named("family")),
            ("reported_revision".into(), Ty::U8),
            ("decoded_major".into(), Ty::U8),
            ("decoded_minor".into(), Ty::U8),
            ("assumed".into(), Ty::Bool),
        ],
    )?;
    abi.structure(
        "capability",
        vec![
            ("concept".into(), Ty::named("concept")),
            ("supported".into(), Ty::Bool),
            ("reason".into(), Ty::named("reason")),
        ],
    )?;
    abi.c.push_str("/* Zero-initialize options before setting size and any enabled fields.\n * acknowledge_startup_interrupt permits only the SFF-8636 startup acknowledgment at I2C open.\n */\n");
    abi.structure(
        "options",
        vec![
            ("size".into(), Ty::Size),
            ("assume_nearest_revision".into(), Ty::Bool),
            ("acknowledge_startup_interrupt".into(), Ty::Bool),
        ],
    )?;
    abi.structure(
        "read_request",
        vec![
            ("size".into(), Ty::Size),
            ("slave_addr".into(), Ty::U8),
            ("page".into(), Ty::U8),
            ("bank".into(), Ty::U8),
            ("offset".into(), Ty::U8),
            ("len".into(), Ty::Size),
        ],
    )?;
    abi.structure(
        "error",
        vec![
            ("size".into(), Ty::Size),
            ("version".into(), Ty::U32),
            ("kind".into(), Ty::named("error_kind")),
            ("subject".into(), Ty::named("text")),
            ("message".into(), Ty::named("text")),
        ],
    )?;
    abi.structure(
        "capability_list",
        vec![
            ("size".into(), Ty::Size),
            ("version".into(), Ty::U32),
            ("standard".into(), Ty::named("standard")),
            (
                "items".into(),
                Ty::Pointer(Box::new(Ty::named("capability"))),
            ),
            ("count".into(), Ty::Size),
        ],
    )?;
    abi.c.push_str(r#"typedef struct openxcvr_unified_xcvr openxcvr_unified_xcvr;
typedef struct openxcvr_unified_transport {
    size_t size;
    void * ctx;
    int32_t (*read)(void *ctx, uint8_t slave_addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *buf, size_t len);
    int32_t (*write)(void *ctx, uint8_t slave_addr, uint8_t page, uint8_t bank, uint8_t offset, const uint8_t *data, size_t len);
} openxcvr_unified_transport;

"#);
    abi.rust.push_str(r#"#[allow(non_camel_case_types)]
pub type ReadCallback = unsafe extern "C" fn(*mut core::ffi::c_void, u8, u8, u8, u8, *mut u8, usize) -> i32;
pub type WriteCallback = unsafe extern "C" fn(*mut core::ffi::c_void, u8, u8, u8, u8, *const u8, usize) -> i32;
#[allow(non_camel_case_types)]
#[repr(C)]
pub struct openxcvr_unified_transport {
    pub size: usize,
    pub ctx: *mut core::ffi::c_void,
    pub read: Option<ReadCallback>,
    pub write: Option<WriteCallback>,
}

"#);
    for enumeration in &model.vocabulary.enumerations {
        let mut values = vec![("none".to_string(), 0)];
        for value in &enumeration.values {
            values.push((
                value.name.clone(),
                require_positive_code(value.code, &value.name)?,
            ));
        }
        abi.codes_owned(&enumeration.name, &values);
        abi.lookup(&format!("{}_code", enumeration.name), values);
        abi.structure(
            &format!("{}_value", enumeration.name),
            vec![
                ("name".into(), Ty::named("text")),
                ("value".into(), Ty::named(&enumeration.name)),
            ],
        )?;
    }
    // One generated entry point, so callers never keep a hand-written table of
    // enumeration names.
    abi.lookups.push_str(
        "/// Code of `value` in the named vocabulary enumeration.\n\
         pub fn enumeration_code(enumeration: &str, value: &str) -> Option<i32> {\n    match enumeration {\n",
    );
    for enumeration in &model.vocabulary.enumerations {
        abi.lookups.push_str(&format!(
            "        {:?} => {}_code(value),\n",
            enumeration.name, enumeration.name
        ));
    }
    abi.lookups.push_str("        _ => None,\n    }\n}\n\n");
    let mut setters = String::new();
    let mut carriers = vec![
        "Text { data: *const c_char, len: usize }".to_string(),
        "Count(u64)".to_string(),
        "Flag(bool)".to_string(),
        "Quantity(f64)".to_string(),
        "Dbm { no_power: bool, dbm: f64 }".to_string(),
        "Enumeration { name_data: *const c_char, name_len: usize, code: i32 }".to_string(),
    ];
    for lowered_area in lowered.readable_areas() {
        let area = lowered_area.area;
        let items = lowered_area.primary_concepts();
        let mut fields = vec![
            ("size".into(), Ty::Size),
            ("version".into(), Ty::U32),
            ("standard".into(), Ty::named("standard")),
        ];
        for concept in items {
            let ty = abi.concept_type(concept, &concept.name, &mut carriers)?;
            member(&mut fields, concept, ty);
        }
        abi.structure(&area.name, fields)?;
        abi.constant(&format!("{}_VERSION", area.name.to_uppercase()), 1, true);
        setters.push_str(&format!("impl {PREFIX}{} {{\n    /// Zero-initialized, absent members; pointers are never dereferenced.\n    pub fn new() -> Self {{\n        // SAFETY: all fields are numbers, booleans, raw pointers or structs of them.\n        let mut value: Self = unsafe {{ core::mem::zeroed() }};\n        value.size = core::mem::size_of::<Self>();\n        value.version = OPENXCVR_UNIFIED_{}_VERSION;\n        value\n    }}\n    /// Store a caller-owned value. An error leaves every field unchanged.\n    pub fn set(&mut self, concept: i32, leaf: Leaf) -> Result<(), SetError> {{\n        match (concept, leaf) {{\n", area.name, area.name.to_uppercase()));
        for concept in items {
            setter(&mut setters, concept, &concept.name, &concept.name, &[])?;
        }
        setters.push_str("            _ => Err(SetError),\n        }\n    }\n}\n\n");
        setters.push_str(&format!(
            "impl Default for {PREFIX}{} {{ fn default() -> Self {{ Self::new() }} }}\n\n",
            area.name
        ));
        for concept in items.iter().filter(|c| {
            c.kind == "record" && (c.list == Some(true) || c.cardinality.as_deref() == Some("lane"))
        }) {
            let name = &concept.name;
            setters.push_str(&format!("impl {PREFIX}{name}_record {{\n    pub fn set(&mut self, concept: i32, leaf: Leaf) -> Result<(), SetError> {{\n        match (concept, leaf) {{\n"));
            for child in concept.members.as_deref().unwrap_or(&[]) {
                setter(
                    &mut setters,
                    child,
                    &format!("{name}.{}", child.name),
                    &child.name,
                    &[],
                )?;
            }
            setters.push_str("            _ => Err(SetError),\n        }\n    }\n}\n\n");
            setters.push_str(&format!("impl Default for {PREFIX}{name}_record {{\n    fn default() -> Self {{\n        // SAFETY: all fields are numbers, booleans, raw pointers or structs of them.\n        unsafe {{ core::mem::zeroed() }}\n    }}\n}}\n\n"));
        }
    }
    // Structural results below the concept vocabulary still share one C/Rust ABI.
    let named = Ty::named;
    let pointer = |ty| Ty::Pointer(Box::new(ty));
    let layout = |name: &str, ty| (name.to_owned(), ty);
    let header = || {
        vec![
            layout("size", Ty::Size),
            layout("version", Ty::U32),
            layout("standard", named("standard")),
        ]
    };
    let text = || named("text");
    abi.structure(
        "bytes",
        vec![layout("data", pointer(Ty::U8)), layout("len", Ty::Size)],
    )?;
    abi.structure(
        "page_input",
        vec![
            layout("label", pointer(Ty::Char)),
            layout("bytes", named("bytes")),
        ],
    )?;
    abi.codes(
        "field_kind",
        &[("scaled", 1), ("raw", 2), ("text", 3), ("bytes", 4)],
    );
    abi.c.push_str("/* lane == 0 means no instance; NULL unit means no unit. Only the member named by kind is populated. */\n");
    abi.structure(
        "field",
        [
            header(),
            vec![
                layout("name", text()),
                layout("lane", Ty::U16),
                layout("unit", text()),
                layout("kind", named("field_kind")),
                layout("scaled", Ty::Double),
                layout("raw_code", Ty::U64),
                layout("text", text()),
                layout("bytes", named("bytes")),
                layout("page_id", text()),
                layout("page", text()),
                layout("bank", Ty::U8),
                layout("offset", Ty::U8),
                layout("len", Ty::U16),
                layout("bit_offset", Ty::U8),
                layout("bit_width", Ty::U16),
                layout("raw", named("bytes")),
            ],
        ]
        .concat(),
    )?;
    abi.structure(
        "write_only_bits",
        vec![layout("offset", Ty::U8), layout("mask", Ty::U8)],
    )?;
    abi.structure(
        "raw_page",
        [
            header(),
            vec![
                layout("bank", Ty::U8),
                layout("page", text()),
                layout("offset", Ty::U8),
                layout("bytes", named("bytes")),
                layout("write_only", pointer(named("write_only_bits"))),
                layout("write_only_count", Ty::Size),
                layout("effects", pointer(text())),
                layout("effect_count", Ty::Size),
            ],
        ]
        .concat(),
    )?;
    abi.c.push_str(
        "/* effects/use_instead are only for left_out; reason is only for unresolved. */\n",
    );
    abi.structure(
        "omitted_page",
        vec![
            layout("bank", Ty::U8),
            layout("page", text()),
            layout("effects", pointer(text())),
            layout("effect_count", Ty::Size),
            layout("use_instead", text()),
            layout("reason", text()),
        ],
    )?;
    abi.c.push_str(
        "/* openxcvr_unified_raw_page is frozen within ABI version 1 because page_set.pages is an array of it. */\n",
    );
    let mut page_set = header();
    for (name, ty) in [
        ("pages", "raw_page"),
        ("left_out", "omitted_page"),
        ("absent", "omitted_page"),
        ("unresolved", "omitted_page"),
    ] {
        page_set.push(layout(name, pointer(named(ty))));
        page_set.push(layout(&format!("{name}_count"), Ty::Size));
    }
    abi.structure("page_set", page_set)?;
    for name in ["FIELD", "RAW_PAGE", "PAGE_SET"] {
        abi.constant(&format!("{name}_VERSION"), 1, true);
    }
    if lowered.has_summary {
        let mut summary = vec![
            ("size".into(), Ty::Size),
            ("version".into(), Ty::U32),
            ("standard".into(), Ty::named("standard")),
        ];
        for area in SUMMARY_AREAS {
            summary.push((area.into(), Ty::MutablePointer(Box::new(Ty::named(area)))));
        }
        abi.c.push_str("/* NULL area pointers are omitted. The summary owns its areas; free only the summary. */\n");
        abi.structure("summary", summary)?;
        abi.constant("SUMMARY_VERSION", 1, true);
    }
    abi.codes(
        "procedure_report_kind",
        &[("written", 1), ("read", 2), ("waited", 3), ("failed", 4)],
    );
    abi.codes(
        "control_outcome",
        &[("confirmed", 1), ("unchanged", 2), ("not_held", 3)],
    );
    abi.codes(
        "transport_error_kind",
        &[
            ("none", 0),
            ("invalid", 1),
            ("unsupported", 2),
            ("busy", 3),
            ("permission_denied", 4),
            ("disconnected", 5),
            ("timeout", 6),
            ("nack", 7),
            ("protocol", 8),
            ("short_transfer", 9),
            ("io", 10),
        ],
    );
    abi.structure(
        "transport_error",
        vec![
            layout("kind", named("transport_error_kind")),
            layout("write_may_have_applied", Ty::Bool),
        ],
    )?;
    abi.structure(
        "cdb_reply",
        vec![
            layout("size", Ty::Size),
            layout("version", Ty::U32),
            layout("status", Ty::U8),
            layout("bytes", named("bytes")),
        ],
    )?;
    abi.constant("CDB_REPLY_VERSION", 1, true);
    abi.c.push_str("/* oper_status and error_type are the switch's own codes: 0 initializing, 1 plugged and\n * enabled, 2 unplugged, 3 plugged with the error in error_type. A module the switch reports\n * an error for, such as one over its power budget, is present and usually readable. */\n");
    abi.structure(
        "mst_cage",
        vec![
            layout("cage", Ty::U16),
            layout("slot", Ty::U8),
            layout("module", Ty::U8),
            layout("present", Ty::Bool),
            layout("oper_status", Ty::U8),
            layout("error_type", Ty::U8),
        ],
    )?;
    abi.c.push_str("/* error_texts has one entry per cage, in the same order: the switch's own words for the\n * error of the module, or a NULL data pointer when it has none. */\n");
    abi.structure(
        "mst_switch",
        vec![
            layout("size", Ty::Size),
            layout("version", Ty::U32),
            layout("device", text()),
            layout("chip", text()),
            layout("firmware", text()),
            layout("psid", text()),
            layout("cages", pointer(named("mst_cage"))),
            layout("cage_count", Ty::Size),
            layout("error_texts", pointer(text())),
        ],
    )?;
    abi.constant("MST_SWITCH_VERSION", 1, true);
    let mut c = String::from("/* Generated by openxcvr-codegen from the unified vocabulary. DO NOT EDIT.\n * Regenerate: tools/regen-all.sh unified\n * Memory belongs to the library and is read-only to callers.\n * UTF-8 text is also NUL-terminated; len is authoritative (interior NUL is possible).\n * A NULL text data pointer means absent. Other members have an adjacent has_ flag.\n * For lists/lanes, has_ true with count 0 is present-empty; items may then be NULL.\n * Capability reason is 0 when supported. Enumeration NONE means unified: none.\n * Within an ABI version no published struct changes: no reorder, no resize;\n * record layouts are frozen. Only append members at the end of an area struct;\n * callers check size. Incompatible changes need a new type name and version,\n * never an edit in place.\n */\n#ifndef OPENXCVR_UNIFIED_H\n#define OPENXCVR_UNIFIED_H\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n");
    c.push_str(&abi.c);
    c.push_str(r#"/* Return the loaded library's ABI version before using other entry points. */
uint32_t openxcvr_unified_abi_version(void);

/* All fallible calls return 0 or a fixed error-kind code. Optional err is set
 * to NULL on success, otherwise to an owned error. Every non-NULL output slot
 * is initialized before work; typed result pointers are NULL on failure.
 * JSON calls with valid json AND len return one owned result/error string;
 * len excludes its trailing NUL. Invalid output slots return invalid_request
 * without promising an error allocation. error_to_json returns 0 on success,
 * regardless of the serialized error's kind. All frees and close are NULL-safe.
 * Free exactly the returned pointer, once, with its matching function.
 * Options and transport require a readable size_t header. Only complete fields
 * within size are read; missing option fields default to false. A NULL options
 * pointer means defaults. Transport must cover read, which must not be NULL;
 * write is optional. A successful callback must fill exactly len bytes.
 * Callbacks mirror Transport (SFF-8472 uses 0xA0/0xA2 after the 0x50 probe).
 * ctx and callbacks must remain valid until close. Callbacks run synchronously
 * on the calling thread; buffers are borrowed only for the callback's duration.
 * A callback must not call into the library with the same handle or close it:
 * busy calls return invalid_request; busy close is ignored. Adapters must contain
 * foreign exceptions and return nonzero status. Handles are not thread-safe.
 * Panics become invalid_data (internal error); void calls swallow panics.
 * Invalid caller pointers, foreign exceptions and aborts cannot be caught.
 * Once published, an area's functions remain: it may never become concept-empty.
 */
int32_t openxcvr_unified_open_path(const char *path, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_bytes(const uint8_t *data, size_t len, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_transport(const openxcvr_unified_transport *transport, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_pages(const openxcvr_unified_page_input *pages, size_t count, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
/* The I2C number and path spellings open the same source. All live opens are Linux-only. */
int32_t openxcvr_unified_open_i2c(uint32_t bus, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_i2c_path(const char *device, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_eeprom(const char *path, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_kmod(uint32_t port, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
/* Modules behind an NVIDIA Spectrum switch ASIC, through its own registers. device is a
 * /dev/mst/..._pciconf... node, or NULL when the switch has exactly one. cage is the number
 * printed on the faceplate; when it is 0, slot and module give the ASIC's own numbering,
 * and otherwise they must be 0. The switch firmware keeps managing the module, so its state
 * can change between calls. The handle never writes. read_mst_switch reads no module memory.
 * It gives every cage. One has the number 0 while the switch gives it none: when it is
 * disabled, when the one next to it is split eight ways and takes its ports, and for some
 * seconds when the switch's software restarts. Opening a number that may be one of those
 * then fails as busy, not as disconnected.
 */
int32_t openxcvr_unified_read_mst_switch(const char *device, openxcvr_unified_mst_switch **out, openxcvr_unified_error **err);
void openxcvr_unified_mst_switch_free(openxcvr_unified_mst_switch *value);
int32_t openxcvr_unified_open_mst(const char *device, uint16_t cage, uint8_t slot, uint8_t module, const openxcvr_unified_options *options, openxcvr_unified_xcvr **out, openxcvr_unified_error **err);
/* Raw caller-operated transports are independent owners, never borrowed from an xcvr.
 * I2C transport open discovers layout with the same options and effects as open_i2c.
 * Data writes happen only on explicit transport_write. Buffers must cover len bytes.
 */
typedef struct openxcvr_unified_live_transport openxcvr_unified_live_transport;
int32_t openxcvr_unified_open_i2c_transport(uint32_t bus, const openxcvr_unified_options *options, openxcvr_unified_live_transport **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_i2c_path_transport(const char *device, const openxcvr_unified_options *options, openxcvr_unified_live_transport **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_open_eeprom_transport(const char *path, const openxcvr_unified_options *options, openxcvr_unified_live_transport **out, openxcvr_unified_error **err);
/* The same modules as open_mst. writable 0 refuses every write and takes no lock. With 1,
 * the open fails as busy while another OpenXCVR process has the module open for writing;
 * that does not hold off the switch firmware or other vendors' tools. No module memory is read.
 */
int32_t openxcvr_unified_open_mst_transport(const char *device, uint16_t cage, uint8_t slot, uint8_t module, uint8_t writable, openxcvr_unified_live_transport **out, openxcvr_unified_error **err);
/* The read buffer need not be initialized and is written only on success. */
int32_t openxcvr_unified_transport_read(openxcvr_unified_live_transport *transport, uint8_t slave_addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *data, size_t len, openxcvr_unified_error **err);
int32_t openxcvr_unified_transport_write(openxcvr_unified_live_transport *transport, uint8_t slave_addr, uint8_t page, uint8_t bank, uint8_t offset, const uint8_t *data, size_t len, openxcvr_unified_error **err);
void openxcvr_unified_transport_close(openxcvr_unified_live_transport *transport);
void openxcvr_unified_close(openxcvr_unified_xcvr *xcvr);
int32_t openxcvr_unified_get_standard(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_standard *out);
int32_t openxcvr_unified_get_standard_json(const openxcvr_unified_xcvr *xcvr, char **json, size_t *len);
int32_t openxcvr_unified_list_capabilities(openxcvr_unified_xcvr *xcvr, openxcvr_unified_capability_list **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_list_capabilities_json(openxcvr_unified_xcvr *xcvr, char **json, size_t *len);
void openxcvr_unified_capability_list_free(openxcvr_unified_capability_list *value);
int32_t openxcvr_unified_check_support(openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, openxcvr_unified_capability *out, openxcvr_unified_error **err);
int32_t openxcvr_unified_check_support_json(openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, char **json, size_t *len);
int32_t openxcvr_unified_get_value_json(openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, char **json, size_t *len);
int32_t openxcvr_unified_error_to_json(const openxcvr_unified_error *error, char **json, size_t *len);
/* How a transfer or the reply to a command failed; kind is NONE for any other failure.
 * After write_may_have_applied, read back before writing again. */
int32_t openxcvr_unified_error_transport(const openxcvr_unified_error *error, openxcvr_unified_transport_error *out);
void openxcvr_unified_error_free(openxcvr_unified_error *error);
void openxcvr_unified_string_free(char *string);
/* Steps never call transport callbacks and outlive their originating handle.
 * All step misuse (NULL, size, state, wrong finish kind, bad supply) is reported
 * through optional owned err, exactly like open_path. Output slots are reset
 * on misuse; next leaves the request untouched when done. Request size must
 * cover this version's complete prefix; trailing caller fields are untouched.
 * next is idempotent until supply. Planner/decode/transport failures are NOT
 * next/supply statuses: they make the step finishable, as does success.
 * Only finish returns the operation status (and canonical error JSON on failure).
 * finish_open success returns a transport-less handle; use begin_* on it.
 * Direct handle query calls reject it with invalid_request. A failed or early
 * finish of the wrong kind leaves the state unchanged. Finishing is once only;
 * step_free is still required. Steps are not thread-safe. No write is performed.
 */
typedef struct openxcvr_unified_step openxcvr_unified_step;
int32_t openxcvr_unified_begin_open(const openxcvr_unified_options *options, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_latched_flags(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_read_area(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_area area, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_get_value(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_check_support(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_list_capabilities(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_step_next(openxcvr_unified_step *step, openxcvr_unified_read_request *out, bool *done, openxcvr_unified_error **err);
int32_t openxcvr_unified_step_supply(openxcvr_unified_step *step, const uint8_t *data, size_t len, openxcvr_unified_error **err);
int32_t openxcvr_unified_step_supply_failure(openxcvr_unified_step *step, const char *message, openxcvr_unified_error **err);
int32_t openxcvr_unified_finish_open(openxcvr_unified_step *step, openxcvr_unified_xcvr **out, char **json, size_t *len, openxcvr_unified_error **err);
int32_t openxcvr_unified_finish_json(openxcvr_unified_step *step, char **json, size_t *len, openxcvr_unified_error **err);
void openxcvr_unified_step_free(openxcvr_unified_step *step);

/* Control plans own their data and acquisition evidence; they outlive the handle.
 * The supported concept codes have a `plan` in the vocabulary. Zero lane means
 * all lanes for a lane control and is required for module controls. Use false
 * for a trigger with no on/off argument. Direct planning only acquires reads.
 * begin_control instead takes supplied reads via the ordinary step interface;
 * use finish_control (once), then free the step. This finish reports both
 * misuse and terminal failures through the optional owned error.
 * The canonical JSON exposes ordered writes and confirmations in transport
 * coordinates. Hex bytes are lowercase. JSON is a description, not a token
 * you can edit or import; only the original plan can check a readback.
 * Check uses one byte span per confirmation, in order. Missing/extra/wrong
 * lengths and a target already satisfied at acquisition produce false.
 * No transport access takes place during serialization or check.
 */
typedef struct openxcvr_unified_control_plan openxcvr_unified_control_plan;
int32_t openxcvr_unified_plan_control(openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, uint16_t lane, uint8_t on, openxcvr_unified_control_plan **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_control(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_concept concept, uint16_t lane, uint8_t on, openxcvr_unified_step **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_finish_control(openxcvr_unified_step *step, openxcvr_unified_control_plan **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_control_plan_to_json(const openxcvr_unified_control_plan *plan, char **json, size_t *len);
int32_t openxcvr_unified_control_plan_check(const openxcvr_unified_control_plan *plan, const openxcvr_unified_bytes *readback, size_t count, bool *confirmed, openxcvr_unified_error **err);
void openxcvr_unified_control_plan_free(openxcvr_unified_control_plan *plan);

/* Multi-exchange procedures never access transport or a clock and don't retain
 * the handle. Begin copies anything needed from its inputs. Do not share one
 * procedure across concurrent calls. Maintain exclusive custody of the module
 * and affected controls; failure is not a rollback. Before performing a firmware
 * Commit write the caller must independently accept the new firmware's operation.
 *
 * next_json is idempotent until a report. The kind is write, read, wait, finished
 * or failure. I/O actions include range {slave_addr, page, bank, offset, len};
 * writes include lowercase hex bytes. Waits have min_ns and optional max_ns
 * (absent means unbounded). A finished action contains outcome, with standard
 * and either image_bytes, application and lane_mask, or measurements. Diagnostic
 * measurements have concept, lane, quantity or exact decimal-string count, and
 * pattern_sync_lost where applicable. A failure action contains reason.kind
 * and any details; it is a successful ABI call, not a nonzero status.
 *
 * Report actual elapsed nanoseconds. READ passes bytes, FAILED passes UTF-8
 * bytes, including any embedded NUL. WRITTEN and WAITED require len=0. A NULL
 * input is permitted when len=0. An inapplicable report or wrong read length forms
 * a terminal failure under the Rust stepper rules. A malformed ABI report is
 * rejected without advancing. After a terminal action, only next_json (to
 * retrieve the same result again) and free are valid. Free also cancels local
 * planning at any time without sending anything to the module.
 */
typedef struct openxcvr_unified_procedure openxcvr_unified_procedure;
int32_t openxcvr_unified_begin_firmware_update(const openxcvr_unified_xcvr *xcvr, const uint8_t *image, size_t len, openxcvr_unified_procedure **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_select_application(const openxcvr_unified_xcvr *xcvr, uint8_t application, const uint16_t *lanes, size_t count, openxcvr_unified_procedure **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_begin_diagnostics(const openxcvr_unified_xcvr *xcvr, const uint16_t *lanes, size_t count, openxcvr_unified_procedure **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_procedure_next_json(const openxcvr_unified_procedure *step, char **json, size_t *len);
int32_t openxcvr_unified_procedure_report(openxcvr_unified_procedure *step, openxcvr_unified_procedure_report_kind kind, const uint8_t *data, size_t len, uint64_t elapsed_ns, openxcvr_unified_error **err);
void openxcvr_unified_procedure_free(openxcvr_unified_procedure *step);

/* These calls carry out one plan on a live transport and block until it ends. They keep no
 * state and never repeat a write. A failure is not a rollback. timeout_ms bounds the wait
 * after the last write, not the transfers themselves. For run_cdb it is at least 80 ms, the
 * time a module may take to show that it has started.
 * apply_control writes the plan, then reads its confirmations until they hold: CONFIRMED,
 * or UNCHANGED when they already held before the write. NOT_HELD means the module, or a
 * switch that manages it, refused or replaced the write; it is a result, not an error.
 * apply_select_application runs a begin_select_application procedure to its end; get the
 * outcome or the failure with procedure_next_json.
 * run_cdb sends one CMIS CDB command with its local payload (at most 120 bytes). xcvr
 * supplies the revision and must be the same module. A command the module completes with a
 * failure is a reply: status is then 40h or above and bytes is empty. A reply in extended
 * payload pages includes its page padding. Some modules start a command only on one two-byte
 * write; for them, a transport that may split writes, such as an I2C one, is UNSUPPORTED.
 */
int32_t openxcvr_unified_apply_control(openxcvr_unified_live_transport *transport, const openxcvr_unified_control_plan *plan, uint32_t timeout_ms, openxcvr_unified_control_outcome *out, openxcvr_unified_error **err);
int32_t openxcvr_unified_apply_select_application(openxcvr_unified_live_transport *transport, openxcvr_unified_procedure *procedure, openxcvr_unified_error **err);
int32_t openxcvr_unified_run_cdb(openxcvr_unified_live_transport *transport, const openxcvr_unified_xcvr *xcvr, uint16_t opcode, const uint8_t *payload, size_t len, uint32_t timeout_ms, openxcvr_unified_cdb_reply **out, openxcvr_unified_error **err);
void openxcvr_unified_cdb_reply_free(openxcvr_unified_cdb_reply *value);

"#);
    c.push_str("/* Page labels match captures: lower, page-00h through page-ffh, a0h, a2h.\n * A field lane of zero denotes no lane; instanced fields require a 1-based lane.\n * Results own their arrays; only free the outer result. *_clearing may consume latched state.\n */\n");
    for (name, ty, args) in [
        ("field", "field", "const char *name, uint16_t lane, "),
        ("raw_page", "raw_page", "uint8_t bank, const char *page, "),
        ("family", "page_set", ""),
    ] {
        for suffix in ["", "_clearing"] {
            c.push_str(&format!("int32_t {PREFIX}read_{name}{suffix}({PREFIX}xcvr *xcvr, {args}{PREFIX}{ty} **out, {PREFIX}error **err);\nint32_t {PREFIX}read_{name}{suffix}_json({PREFIX}xcvr *xcvr, {args}char **json, size_t *len);\nint32_t {PREFIX}begin_{name}{suffix}(const {PREFIX}xcvr *xcvr, {args}{PREFIX}step **out, {PREFIX}error **err);\n"));
        }
        c.push_str(&format!("void {PREFIX}{ty}_free({PREFIX}{ty} *value);\n"));
    }
    if lowered.has_summary {
        c.push_str(r#"int32_t openxcvr_unified_read_summary(openxcvr_unified_xcvr *xcvr, openxcvr_unified_summary **out, openxcvr_unified_error **err);
int32_t openxcvr_unified_read_summary_json(openxcvr_unified_xcvr *xcvr, char **json, size_t *len);
void openxcvr_unified_summary_free(openxcvr_unified_summary *value);
int32_t openxcvr_unified_begin_summary(const openxcvr_unified_xcvr *xcvr, openxcvr_unified_step **out, openxcvr_unified_error **err);
"#);
    }
    abi.rust
        .push_str("#[derive(Clone, Copy)]\npub(crate) enum ControlPlanCall {\n");
    for (_, call) in &lowered.control_plans {
        writeln!(abi.rust, "    {call:?},")?;
    }
    abi.rust.push_str("}\npub(crate) fn control_plan_call(concept: i32) -> Option<ControlPlanCall> {\n    match concept {\n");
    for (concept, call) in &lowered.control_plans {
        writeln!(
            abi.rust,
            "        OPENXCVR_UNIFIED_CONCEPT_{} => Some(ControlPlanCall::{call:?}),",
            concept.name.to_uppercase()
        )?;
    }
    abi.rust.push_str("        _ => None,\n    }\n}\n");
    let mut area_exports = String::from(
        "#[allow(unused_macros)]\nmacro_rules! bind_published_areas {\n    ($bind:ident) => {\n",
    );
    for lowered_area in lowered.callable_areas() {
        if lowered_area.direct_c_export {
            let area = lowered_area.area;
            let name = &area.name;
            let call = &area.call;
            c.push_str(&format!("int32_t {PREFIX}read_{call}({PREFIX}xcvr *xcvr, {PREFIX}{name} **out, {PREFIX}error **err);\nint32_t {PREFIX}read_{call}_json({PREFIX}xcvr *xcvr, char **json, size_t *len);\nvoid {PREFIX}{name}_free({PREFIX}{name} *value);\n"));
            let variant = name.to_pascal_case();
            area_exports.push_str(&format!(
                "        $bind!(openxcvr_unified_read_{call}, openxcvr_unified_read_{call}_json, openxcvr_unified_{name}_free, {call}, openxcvr_unified_{name}, openxcvr::xcvr::Area::{variant});\n"
            ));
        }
    }
    area_exports.push_str("    };\n}\n");
    c.push_str("#ifdef __cplusplus\n}\n#endif\n#endif /* OPENXCVR_UNIFIED_H */\n");
    let mut rust = String::from("// Generated by openxcvr-codegen from the unified vocabulary. DO NOT EDIT.\n// Regenerate: tools/regen-all.sh unified\n// ABI mirror; caller owns storage. Setters only copy pointers, never dereference them.\n#[allow(unused_imports)]\nuse std::os::raw::c_char;\n\n");
    rust.push_str(&abi.rust);
    rust.push_str("/// Typed values backed by caller-owned storage; no allocation or dereference.\n#[derive(Clone, Copy, Debug)]\npub enum Leaf {\n");
    for carrier in carriers {
        rust.push_str(&format!("    {carrier},\n"));
    }
    rust.push_str("}\n\n/// Unknown concept, wrong area or wrong value kind; nothing was changed.\n#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub struct SetError;\n\n");
    emit_lane_storage(&mut rust, &lowered.lane_storage_concepts());
    emit_record_list_storage(&mut rust, &lowered.record_list_concepts());
    emit_lane_record_projection(&mut rust, &lowered.lane_record_concepts());
    rust.push_str(&setters);
    rust.push_str(abi.lookups.trim_end());
    rust.push_str("\n\n");
    rust.push_str(&area_exports);
    Ok(vec![
        UnifiedFile {
            path: "include/openxcvr/unified.h".into(),
            contents: c,
        },
        UnifiedFile {
            path: "unified-ffi/src/generated.rs".into(),
            contents: rust,
        },
    ])
}

// The mirror takes typed Leaf values so it compiles without the runtime crate.
fn emit_lane_storage(out: &mut String, lanes: &[&LoweredConcept<'_>]) {
    out.push_str("enum LaneAllocation {\n");
    for c in lanes {
        let name = &c.snake_ident;
        let variant = name.to_pascal_case();
        out.push_str(&format!("    {variant}(Box<[{PREFIX}{name}_lane]>),\n"));
    }
    out.push_str("}\n\n/// Finalized typed slices backing lane carriers in an owned C result.\n/// Moving the owner or growing its allocation list cannot move the items.\n#[derive(Default)]\npub(crate) struct LaneStorage(Vec<LaneAllocation>);\n\nimpl LaneStorage {\n    pub(crate) fn project(\n        &mut self,\n        concept: i32,\n        rows: impl IntoIterator<Item = Result<(u16, Leaf), SetError>>,\n    ) -> Result<Leaf, SetError> {\n        match (concept, rows) {\n");
    for c in lanes {
        let name = &c.snake_ident;
        let variant = name.to_pascal_case();
        let code = format!("OPENXCVR_UNIFIED_CONCEPT_{}", name.to_uppercase());
        let (pattern, value) = match c.kind {
            UnifiedValueKind::Record => (format!("Leaf::{variant}Record(value)"), "value".into()),
            UnifiedValueKind::Count => ("Leaf::Count(value)".into(), "value".into()),
            UnifiedValueKind::Flag => ("Leaf::Flag(value)".into(), "value".into()),
            UnifiedValueKind::Enumeration => {
                let kind = c.enumeration.expect("validated enumeration");
                (
                    "Leaf::Enumeration { name_data, name_len, code }".into(),
                    format!("value: {PREFIX}{kind}_value {{ name: {PREFIX}text {{ data: name_data, len: name_len }}, value: code }}"),
                )
            }
            UnifiedValueKind::Dbm => (
                "Leaf::Dbm { no_power, dbm }".into(),
                format!("value: {PREFIX}dbm {{ no_power, dbm }}"),
            ),
            UnifiedValueKind::Quantity => ("Leaf::Quantity(value)".into(), "value".into()),
            UnifiedValueKind::Text => unreachable!("text concepts are not lane storage carriers"),
        };
        out.push_str(&format!(r#"            ({code}, rows) => {{
                let items = rows.into_iter().map(|row| {{
                    let (lane, {pattern}) = row? else {{ return Err(SetError); }};
                    Ok({PREFIX}{name}_lane {{ lane, {value} }})
                }}).collect::<Result<Box<[_]>, SetError>>()?;
                self.0.push(LaneAllocation::{variant}(items));
                let Some(LaneAllocation::{variant}(items)) = self.0.last() else {{ return Err(SetError); }};
                Ok(Leaf::{variant}Lanes({PREFIX}{name}_lanes {{
                    items: if items.is_empty() {{ core::ptr::null() }} else {{ items.as_ptr() }},
                    count: items.len(),
                }}))
            }},
"#));
    }
    out.push_str("            _ => Err(SetError),\n        }\n    }\n}\n\n");
}

fn emit_record_list_storage(out: &mut String, lists: &[&LoweredConcept<'_>]) {
    if lists.is_empty() {
        return;
    }
    out.push_str("/// Frozen record slices backing published C lists.\n#[derive(Default)]\npub(crate) struct RecordListStorage {\n");
    for c in lists {
        let name = &c.snake_ident;
        out.push_str(&format!(
            "    {name}: Option<Box<[{PREFIX}{name}_record]>>,\n"
        ));
    }
    out.push_str("}\n\nimpl RecordListStorage {\n    pub(crate) fn project(\n        &mut self,\n        concept: i32,\n        rows: Vec<Vec<(i32, Leaf)>>,\n    ) -> Result<Leaf, SetError> {\n        match concept {\n");
    for c in lists {
        let name = &c.snake_ident;
        let variant = name.to_pascal_case();
        let code = format!("OPENXCVR_UNIFIED_CONCEPT_{}", name.to_uppercase());
        out.push_str(&format!(
            r#"            {code} if self.{name}.is_none() => {{
                let items = rows.into_iter().map(|members| {{
                    let mut record = {PREFIX}{name}_record::default();
                    for (code, leaf) in members {{ record.set(code, leaf)?; }}
                    Ok(record)
                }}).collect::<Result<Box<[_]>, SetError>>()?;
                let value = {PREFIX}{name}_list {{
                    items: if items.is_empty() {{ core::ptr::null() }} else {{ items.as_ptr() }},
                    count: items.len(),
                }};
                self.{name} = Some(items);
                Ok(Leaf::{variant}List(value))
            }},
"#
        ));
    }
    out.push_str("            _ => Err(SetError),\n        }\n    }\n}\n\n");
}

fn emit_lane_record_projection(out: &mut String, records: &[&LoweredConcept<'_>]) {
    if records.is_empty() {
        return;
    }
    out.push_str("pub(crate) fn project_lane_record(concept: i32, members: impl IntoIterator<Item = (i32, Leaf)>) -> Result<Leaf, SetError> {\n    match concept {\n");
    for c in records {
        let name = &c.snake_ident;
        let variant = name.to_pascal_case();
        let code = format!("OPENXCVR_UNIFIED_CONCEPT_{}", name.to_uppercase());
        out.push_str(&format!("        {code} => {{\n            let mut record = {PREFIX}{name}_record::default();\n            for (code, leaf) in members {{ record.set(code, leaf)?; }}\n            Ok(Leaf::{variant}Record(record))\n        }},\n"));
    }
    out.push_str("        _ => Err(SetError),\n    }\n}\n\n");
}

#[derive(Clone)]
enum Ty {
    Char,
    Bool,
    U8,
    U16,
    U32,
    U64,
    Double,
    Size,
    Named(String),
    Pointer(Box<Ty>),
    MutablePointer(Box<Ty>),
}
impl Ty {
    fn named(name: &str) -> Self {
        Self::Named(format!("{PREFIX}{name}"))
    }
    fn c(&self) -> String {
        match self {
            Self::Char => "char".into(),
            Self::Bool => "bool".into(),
            Self::U8 => "uint8_t".into(),
            Self::U16 => "uint16_t".into(),
            Self::U32 => "uint32_t".into(),
            Self::U64 => "uint64_t".into(),
            Self::Double => "double".into(),
            Self::Size => "size_t".into(),
            Self::Named(name) => name.clone(),
            Self::Pointer(inner) => format!("const {} *", inner.c()),
            Self::MutablePointer(inner) => format!("{} *", inner.c()),
        }
    }
    fn rust(&self) -> String {
        match self {
            Self::Char => "c_char".into(),
            Self::Bool => "bool".into(),
            Self::U8 => "u8".into(),
            Self::U16 => "u16".into(),
            Self::U32 => "u32".into(),
            Self::U64 => "u64".into(),
            Self::Double => "f64".into(),
            Self::Size => "usize".into(),
            Self::Named(name) => name.clone(),
            Self::Pointer(inner) => format!("*const {}", inner.rust()),
            Self::MutablePointer(inner) => format!("*mut {}", inner.rust()),
        }
    }
}

#[derive(Default)]
struct Abi {
    c: String,
    rust: String,
    lookups: String,
    names: BTreeSet<String>,
}
impl Abi {
    fn reserve(&mut self, name: &str) -> anyhow::Result<()> {
        if !self.names.insert(name.into()) {
            bail!("unified C ABI name collision: {name}");
        }
        Ok(())
    }
    fn constant(&mut self, name: &str, value: i32, version: bool) {
        let name = format!("OPENXCVR_UNIFIED_{name}");
        self.c.push_str(&format!("#define {name} {value}\n"));
        self.rust.push_str(&format!(
            "pub const {name}: {} = {value};\n",
            if version { "u32" } else { "i32" }
        ));
    }
    fn codes(&mut self, name: &str, values: &[(&str, i32)]) {
        self.codes_owned(
            name,
            &values
                .iter()
                .map(|(n, v)| (n.to_string(), *v))
                .collect::<Vec<_>>(),
        );
    }
    fn codes_owned(&mut self, name: &str, values: &[(String, i32)]) {
        self.c
            .push_str(&format!("typedef int32_t {PREFIX}{name};\n"));
        self.rust.push_str(&format!(
            "#[allow(non_camel_case_types)]\npub type {PREFIX}{name} = i32;\n"
        ));
        for (value, code) in values {
            self.constant(
                &format!("{}_{}", name.to_uppercase(), value.to_uppercase()),
                *code,
                false,
            );
        }
        self.c.push('\n');
        self.rust.push('\n');
    }
    fn lookup(&mut self, name: &str, values: Vec<(String, i32)>) {
        self.lookups.push_str(&format!(
            "pub fn {name}(name: &str) -> Option<i32> {{\n    match name {{\n"
        ));
        for (name, code) in values {
            self.lookups
                .push_str(&format!("        {name:?} => Some({code}),\n"));
        }
        self.lookups.push_str("        _ => None,\n    }\n}\n\n");
    }
    fn structure(&mut self, name: &str, fields: Vec<(String, Ty)>) -> anyhow::Result<Ty> {
        self.reserve(name)?;
        // Empty records still need a C99 representation (C has no empty structs).
        let fields = if fields.is_empty() {
            vec![("reserved".into(), Ty::U8)]
        } else {
            fields
        };
        self.c
            .push_str(&format!("typedef struct {PREFIX}{name} {{\n"));
        self.rust.push_str(&format!("#[allow(non_camel_case_types)]\n#[repr(C)]\n#[derive(Clone, Copy, Debug)]\npub struct {PREFIX}{name} {{\n"));
        for (field, ty) in fields {
            self.c.push_str(&format!("    {} {field};\n", ty.c()));
            self.rust
                .push_str(&format!("    pub r#{field}: {},\n", ty.rust()));
        }
        self.c.push_str(&format!("}} {PREFIX}{name};\n\n"));
        self.rust.push_str("}\n\n");
        Ok(Ty::named(name))
    }
    fn concept_type(
        &mut self,
        c: &UnifiedConcept,
        full: &str,
        carriers: &mut Vec<String>,
    ) -> anyhow::Result<Ty> {
        let name = full.replace('.', "_");
        let mut ty = match UnifiedValueKind::parse(&c.kind, c.unit.as_deref(), full)? {
            UnifiedValueKind::Text => Ty::named("text"),
            UnifiedValueKind::Count => Ty::U64,
            UnifiedValueKind::Flag => Ty::Bool,
            UnifiedValueKind::Dbm => Ty::named("dbm"),
            UnifiedValueKind::Quantity => Ty::Double,
            UnifiedValueKind::Enumeration => Ty::named(&format!(
                "{}_value",
                c.enumeration.as_deref().context("enumeration absent")?
            )),
            UnifiedValueKind::Record => {
                let mut fields = Vec::new();
                for child in c.members.as_deref().unwrap_or(&[]) {
                    let ty =
                        self.concept_type(child, &format!("{full}.{}", child.name), carriers)?;
                    member(&mut fields, child, ty);
                }
                let ty = self.structure(&format!("{name}_record"), fields)?;
                carriers.push(format!("{}Record({})", name.to_pascal_case(), ty.rust()));
                ty
            }
        };
        if c.list == Some(true) {
            ty = self.structure(
                &format!("{name}_list"),
                vec![
                    ("items".into(), Ty::Pointer(Box::new(ty))),
                    ("count".into(), Ty::Size),
                ],
            )?;
            carriers.push(format!("{}List({})", name.to_pascal_case(), ty.rust()));
        }
        if c.cardinality.as_deref() == Some("lane") {
            let element = self.structure(
                &format!("{name}_lane"),
                vec![("lane".into(), Ty::U16), ("value".into(), ty)],
            )?;
            ty = self.structure(
                &format!("{name}_lanes"),
                vec![
                    ("items".into(), Ty::Pointer(Box::new(element))),
                    ("count".into(), Ty::Size),
                ],
            )?;
            carriers.push(format!("{}Lanes({})", name.to_pascal_case(), ty.rust()));
        }
        Ok(ty)
    }
}

fn is_text(c: &UnifiedConcept) -> bool {
    c.kind == "text" && c.list != Some(true) && c.cardinality.as_deref() != Some("lane")
}
fn member(fields: &mut Vec<(String, Ty)>, c: &UnifiedConcept, ty: Ty) {
    if !is_text(c) {
        fields.push((format!("has_{}", c.name), Ty::Bool));
    }
    fields.push((c.name.clone(), ty));
}

fn setter(
    out: &mut String,
    c: &UnifiedConcept,
    full: &str,
    target: &str,
    parents: &[String],
) -> anyhow::Result<()> {
    let ident = full.replace('.', "_").to_pascal_case();
    let (pattern, value) = if c.cardinality.as_deref() == Some("lane") {
        (format!("{ident}Lanes(value)"), "value".to_string())
    } else if c.list == Some(true) {
        (format!("{ident}List(value)"), "value".to_string())
    } else {
        match UnifiedValueKind::parse(&c.kind, c.unit.as_deref(), full)? {
            UnifiedValueKind::Text => (
                "Text { data, len }".into(),
                format!("{PREFIX}text {{ data, len }}"),
            ),
            UnifiedValueKind::Count => ("Count(value)".into(), "value".into()),
            UnifiedValueKind::Flag => ("Flag(value)".into(), "value".into()),
            UnifiedValueKind::Dbm => (
                "Dbm { no_power, dbm }".into(),
                format!("{PREFIX}dbm {{ no_power, dbm }}"),
            ),
            UnifiedValueKind::Quantity => ("Quantity(value)".into(), "value".into()),
            UnifiedValueKind::Enumeration => (
                "Enumeration { name_data, name_len, code }".into(),
                format!(
                    "{PREFIX}{}_value {{ name: {PREFIX}text {{ data: name_data, len: name_len }}, value: code }}",
                    c.enumeration.as_deref().context("enumeration absent")?
                ),
            ),
            UnifiedValueKind::Record => (format!("{ident}Record(value)"), "value".into()),
        }
    };
    out.push_str(&format!(
        "            ({}, Leaf::{pattern}) => {{\n                self.{target} = {value};\n",
        require_positive_code(c.code, full)?
    ));
    if !is_text(c) {
        let prefix = target
            .rsplit_once('.')
            .map_or(String::new(), |(prefix, _)| format!("{prefix}."));
        out.push_str(&format!(
            "                self.{prefix}has_{} = true;\n",
            c.name
        ));
    }
    for parent in parents {
        out.push_str(&format!("                self.has_{parent} = true;\n"));
    }
    out.push_str("                Ok(())\n            },\n");
    // Container storage is immutable and never dereferenced. Records inside a
    // list/lane are filled in caller storage and passed as a typed whole carrier.
    if c.kind == "record" && c.list != Some(true) && c.cardinality.as_deref() != Some("lane") {
        let mut parents = parents.to_vec();
        parents.push(target.into());
        for child in c.members.as_deref().unwrap_or(&[]) {
            setter(
                out,
                child,
                &format!("{full}.{}", child.name),
                &format!("{target}.r#{}", child.name),
                &parents,
            )?;
        }
    }
    Ok(())
}
