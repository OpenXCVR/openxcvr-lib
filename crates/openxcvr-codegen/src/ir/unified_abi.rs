//! Canonical Unified FFI client ABI manifest (`ir::unified_abi`).
//!
//! Single source of truth for the `libopenxcvr_unified` C ABI version, client
//! struct layouts, and callable FFI function signatures consumed by Python
//! (`ctypes`), PHP (`FFI::cdef`), and Go (`cgo`/`dlsym`), cross-checked
//! against `bindings/c/include/openxcvr/unified.h`.

use crate::ir::unified_lower::LoweredUnified;

/// Canonical ABI version checked fail-closed via `openxcvr_unified_abi_version()`.
pub const UNIFIED_ABI_VERSION: u32 = 1;

/// C ABI type vocabulary shared across client FFI emitters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiType {
    Void,
    Bool,
    U8,
    U16,
    U32,
    I32,
    U64,
    Size,
    CStr,
    VoidPtr,
    MutPtr(&'static str),
    ConstPtr(&'static str),
    MutPtrPtr(&'static str),
    MutU8Ptr,
    ConstU8Ptr,
    ConstU16Ptr,
    MutBoolPtr,
    MutSizePtr,
    MutCharPtrPtr,
}

impl AbiType {
    /// Render as a C parameter/return type for PHP `FFI::cdef` and C header parity.
    pub fn c_decl(self) -> &'static str {
        match self {
            Self::Void => "void",
            Self::Bool => "bool",
            Self::U8 => "uint8_t",
            Self::U16 => "uint16_t",
            Self::U32 => "uint32_t",
            Self::I32 => "int32_t",
            Self::U64 => "uint64_t",
            Self::Size => "size_t",
            Self::CStr => "const char *",
            Self::VoidPtr => "void *",
            Self::MutPtr(name) => match name {
                "openxcvr_unified_xcvr" => "openxcvr_unified_xcvr *",
                "openxcvr_unified_step" => "openxcvr_unified_step *",
                "openxcvr_unified_procedure" => "openxcvr_unified_procedure *",
                "openxcvr_unified_error" => "openxcvr_unified_error *",
                "openxcvr_unified_control_plan" => "openxcvr_unified_control_plan *",
                "openxcvr_unified_live_transport" => "openxcvr_unified_live_transport *",
                "openxcvr_unified_read_request" => "openxcvr_unified_read_request *",
                other => panic!("unknown MutPtr target {other}"),
            },
            Self::ConstPtr(name) => match name {
                "openxcvr_unified_xcvr" => "const openxcvr_unified_xcvr *",
                "openxcvr_unified_procedure" => "const openxcvr_unified_procedure *",
                "openxcvr_unified_error" => "const openxcvr_unified_error *",
                "openxcvr_unified_control_plan" => "const openxcvr_unified_control_plan *",
                "openxcvr_unified_options" => "const openxcvr_unified_options *",
                "openxcvr_unified_transport" => "const openxcvr_unified_transport *",
                "openxcvr_unified_bytes" => "const openxcvr_unified_bytes *",
                "openxcvr_unified_page_input" => "const openxcvr_unified_page_input *",
                other => panic!("unknown ConstPtr target {other}"),
            },
            Self::MutPtrPtr(name) => match name {
                "openxcvr_unified_xcvr" => "openxcvr_unified_xcvr **",
                "openxcvr_unified_step" => "openxcvr_unified_step **",
                "openxcvr_unified_procedure" => "openxcvr_unified_procedure **",
                "openxcvr_unified_error" => "openxcvr_unified_error **",
                "openxcvr_unified_control_plan" => "openxcvr_unified_control_plan **",
                "openxcvr_unified_live_transport" => "openxcvr_unified_live_transport **",
                other => panic!("unknown MutPtrPtr target {other}"),
            },
            Self::MutU8Ptr => "uint8_t *",
            Self::ConstU8Ptr => "const uint8_t *",
            Self::ConstU16Ptr => "const uint16_t *",
            Self::MutBoolPtr => "bool *",
            Self::MutSizePtr => "size_t *",
            Self::MutCharPtrPtr => "char **",
        }
    }

    /// Render as a Python `ctypes` expression (using `C` for `ctypes`).
    pub fn python_ctypes(self) -> &'static str {
        match self {
            Self::Void => "None",
            Self::Bool => "C.c_bool",
            Self::U8 => "C.c_uint8",
            Self::U16 => "C.c_uint16",
            Self::U32 => "C.c_uint32",
            Self::I32 => "C.c_int32",
            Self::U64 => "C.c_uint64",
            Self::Size => "C.c_size_t",
            Self::CStr => "C.c_char_p",
            Self::VoidPtr => "C.c_void_p",
            Self::MutPtr(_) => "C.c_void_p",
            Self::ConstPtr("openxcvr_unified_options") => "C.POINTER(Options)",
            Self::ConstPtr("openxcvr_unified_transport") => "C.POINTER(Transport)",
            Self::ConstPtr("openxcvr_unified_bytes") => "C.POINTER(Bytes)",
            Self::ConstPtr("openxcvr_unified_page_input") => "C.POINTER(PageInput)",
            Self::ConstPtr(_) => "C.c_void_p",
            Self::MutPtrPtr(_) => "C.POINTER(C.c_void_p)",
            Self::MutU8Ptr | Self::ConstU8Ptr => "C.c_void_p",
            Self::ConstU16Ptr => "C.POINTER(C.c_uint16)",
            Self::MutBoolPtr => "C.POINTER(C.c_bool)",
            Self::MutSizePtr => "C.POINTER(C.c_size_t)",
            Self::MutCharPtrPtr => "C.POINTER(C.c_void_p)",
        }
    }
}

/// One client-callable Unified FFI entry point (`openxcvr_unified_<suffix>`).
#[derive(Debug, Clone, Copy)]
pub struct AbiFunction {
    pub suffix: &'static str,
    pub ret: AbiType,
    pub params: &'static [AbiType],
    pub python: bool,
    pub php: bool,
    pub go: bool,
}

impl AbiFunction {
    /// Full C symbol name.
    pub fn symbol(&self) -> String {
        format!("openxcvr_unified_{}", self.suffix)
    }

    /// Render a single C prototype line for PHP `FFI::cdef`.
    pub fn c_prototype(&self) -> String {
        let params = if self.params.is_empty() {
            "void".to_string()
        } else {
            self.params
                .iter()
                .map(|p| p.c_decl())
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "{} openxcvr_unified_{}({params});",
            self.ret.c_decl(),
            self.suffix
        )
    }
}

const XCVR: AbiType = AbiType::MutPtr("openxcvr_unified_xcvr");
const CONST_XCVR: AbiType = AbiType::ConstPtr("openxcvr_unified_xcvr");
const XCVR_OUT: AbiType = AbiType::MutPtrPtr("openxcvr_unified_xcvr");
const STEP: AbiType = AbiType::MutPtr("openxcvr_unified_step");
const STEP_OUT: AbiType = AbiType::MutPtrPtr("openxcvr_unified_step");
const PROC: AbiType = AbiType::MutPtr("openxcvr_unified_procedure");
const CONST_PROC: AbiType = AbiType::ConstPtr("openxcvr_unified_procedure");
const PROC_OUT: AbiType = AbiType::MutPtrPtr("openxcvr_unified_procedure");
const ERR: AbiType = AbiType::MutPtr("openxcvr_unified_error");
const CONST_ERR: AbiType = AbiType::ConstPtr("openxcvr_unified_error");
const ERR_OUT: AbiType = AbiType::MutPtrPtr("openxcvr_unified_error");
const PLAN: AbiType = AbiType::MutPtr("openxcvr_unified_control_plan");
const CONST_PLAN: AbiType = AbiType::ConstPtr("openxcvr_unified_control_plan");
const PLAN_OUT: AbiType = AbiType::MutPtrPtr("openxcvr_unified_control_plan");
const LIVE_TX: AbiType = AbiType::MutPtr("openxcvr_unified_live_transport");
const LIVE_TX_OUT: AbiType = AbiType::MutPtrPtr("openxcvr_unified_live_transport");
const OPTS: AbiType = AbiType::ConstPtr("openxcvr_unified_options");
const TX: AbiType = AbiType::ConstPtr("openxcvr_unified_transport");
const BYTES: AbiType = AbiType::ConstPtr("openxcvr_unified_bytes");
const PAGE_IN: AbiType = AbiType::ConstPtr("openxcvr_unified_page_input");
const READ_REQ: AbiType = AbiType::MutPtr("openxcvr_unified_read_request");

/// Fixed client-callable Unified FFI functions (in canonical handshake/open/query order).
/// Area-specific `openxcvr_unified_read_<call>_json` functions are appended dynamically
/// from [`LoweredUnified::callable_areas`].
pub const CLIENT_FUNCTIONS: &[AbiFunction] = &[
    // Handshake (first in Go symbol table after open_path for dyld identification).
    AbiFunction {
        suffix: "abi_version",
        ret: AbiType::U32,
        params: &[],
        python: true,
        php: true,
        go: true,
    },
    // Direct opens
    AbiFunction {
        suffix: "open_path",
        ret: AbiType::I32,
        params: &[AbiType::CStr, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_bytes",
        ret: AbiType::I32,
        params: &[AbiType::ConstU8Ptr, AbiType::Size, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_transport",
        ret: AbiType::I32,
        params: &[TX, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: false,
        go: true,
    },
    AbiFunction {
        suffix: "open_pages",
        ret: AbiType::I32,
        params: &[PAGE_IN, AbiType::Size, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_eeprom",
        ret: AbiType::I32,
        params: &[AbiType::CStr, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_i2c",
        ret: AbiType::I32,
        params: &[AbiType::U32, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_i2c_path",
        ret: AbiType::I32,
        params: &[AbiType::CStr, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_kmod",
        ret: AbiType::I32,
        params: &[AbiType::U32, OPTS, XCVR_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    // Live transports
    AbiFunction {
        suffix: "open_eeprom_transport",
        ret: AbiType::I32,
        params: &[AbiType::CStr, OPTS, LIVE_TX_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_i2c_transport",
        ret: AbiType::I32,
        params: &[AbiType::U32, OPTS, LIVE_TX_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "open_i2c_path_transport",
        ret: AbiType::I32,
        params: &[AbiType::CStr, OPTS, LIVE_TX_OUT, ERR_OUT],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "transport_read",
        ret: AbiType::I32,
        params: &[
            LIVE_TX,
            AbiType::U8,
            AbiType::U8,
            AbiType::U8,
            AbiType::U8,
            AbiType::MutU8Ptr,
            AbiType::Size,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "transport_write",
        ret: AbiType::I32,
        params: &[
            LIVE_TX,
            AbiType::U8,
            AbiType::U8,
            AbiType::U8,
            AbiType::U8,
            AbiType::ConstU8Ptr,
            AbiType::Size,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "transport_close",
        ret: AbiType::Void,
        params: &[LIVE_TX],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "close",
        ret: AbiType::Void,
        params: &[XCVR],
        python: true,
        php: true,
        go: true,
    },
    // Core JSON queries
    AbiFunction {
        suffix: "get_standard_json",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "read_summary_json",
        ret: AbiType::I32,
        params: &[XCVR, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "list_capabilities_json",
        ret: AbiType::I32,
        params: &[XCVR, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "check_support_json",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::I32,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "get_value_json",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::I32,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "error_to_json",
        ret: AbiType::I32,
        params: &[CONST_ERR, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "error_free",
        ret: AbiType::Void,
        params: &[ERR],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "string_free",
        ret: AbiType::Void,
        params: &[AbiType::VoidPtr],
        python: true,
        php: true,
        go: true,
    },
    // Underneath field / raw page / family JSON + step entry points
    AbiFunction {
        suffix: "read_field_json",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::CStr,
            AbiType::U16,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_field",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::CStr, AbiType::U16, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "read_field_clearing_json",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::CStr,
            AbiType::U16,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_field_clearing",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::CStr, AbiType::U16, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "read_raw_page_json",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::U8,
            AbiType::CStr,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_raw_page",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::U8, AbiType::CStr, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "read_raw_page_clearing_json",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::U8,
            AbiType::CStr,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_raw_page_clearing",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::U8, AbiType::CStr, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "read_family_json",
        ret: AbiType::I32,
        params: &[XCVR, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_family",
        ret: AbiType::I32,
        params: &[CONST_XCVR, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "read_family_clearing_json",
        ret: AbiType::I32,
        params: &[XCVR, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_family_clearing",
        ret: AbiType::I32,
        params: &[CONST_XCVR, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    // Control plans
    AbiFunction {
        suffix: "plan_control",
        ret: AbiType::I32,
        params: &[
            XCVR,
            AbiType::I32,
            AbiType::U16,
            AbiType::U8,
            PLAN_OUT,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_control",
        ret: AbiType::I32,
        params: &[
            CONST_XCVR,
            AbiType::I32,
            AbiType::U16,
            AbiType::U8,
            STEP_OUT,
            ERR_OUT,
        ],
        python: false,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "finish_control",
        ret: AbiType::I32,
        params: &[STEP, PLAN_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "control_plan_to_json",
        ret: AbiType::I32,
        params: &[CONST_PLAN, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "control_plan_check",
        ret: AbiType::I32,
        params: &[
            CONST_PLAN,
            BYTES,
            AbiType::Size,
            AbiType::MutBoolPtr,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "control_plan_free",
        ret: AbiType::Void,
        params: &[PLAN],
        python: true,
        php: true,
        go: true,
    },
    // Procedures
    AbiFunction {
        suffix: "begin_firmware_update",
        ret: AbiType::I32,
        params: &[
            CONST_XCVR,
            AbiType::ConstU8Ptr,
            AbiType::Size,
            PROC_OUT,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_select_application",
        ret: AbiType::I32,
        params: &[
            CONST_XCVR,
            AbiType::U8,
            AbiType::ConstU16Ptr,
            AbiType::Size,
            PROC_OUT,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "begin_diagnostics",
        ret: AbiType::I32,
        params: &[
            CONST_XCVR,
            AbiType::ConstU16Ptr,
            AbiType::Size,
            PROC_OUT,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "procedure_next_json",
        ret: AbiType::I32,
        params: &[CONST_PROC, AbiType::MutCharPtrPtr, AbiType::MutSizePtr],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "procedure_report",
        ret: AbiType::I32,
        params: &[
            PROC,
            AbiType::I32,
            AbiType::ConstU8Ptr,
            AbiType::Size,
            AbiType::U64,
            ERR_OUT,
        ],
        python: true,
        php: true,
        go: true,
    },
    AbiFunction {
        suffix: "procedure_free",
        ret: AbiType::Void,
        params: &[PROC],
        python: true,
        php: true,
        go: true,
    },
    // Stepper API (used by PHP transport-callback-free FFI and C/Go)
    AbiFunction {
        suffix: "begin_open",
        ret: AbiType::I32,
        params: &[OPTS, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "begin_summary",
        ret: AbiType::I32,
        params: &[CONST_XCVR, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "begin_latched_flags",
        ret: AbiType::I32,
        params: &[CONST_XCVR, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "begin_read_area",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::I32, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "begin_get_value",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::I32, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "begin_check_support",
        ret: AbiType::I32,
        params: &[CONST_XCVR, AbiType::I32, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "begin_list_capabilities",
        ret: AbiType::I32,
        params: &[CONST_XCVR, STEP_OUT, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "step_next",
        ret: AbiType::I32,
        params: &[STEP, READ_REQ, AbiType::MutBoolPtr, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "step_supply",
        ret: AbiType::I32,
        params: &[STEP, AbiType::ConstU8Ptr, AbiType::Size, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "step_supply_failure",
        ret: AbiType::I32,
        params: &[STEP, AbiType::CStr, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "finish_open",
        ret: AbiType::I32,
        params: &[
            STEP,
            XCVR_OUT,
            AbiType::MutCharPtrPtr,
            AbiType::MutSizePtr,
            ERR_OUT,
        ],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "finish_json",
        ret: AbiType::I32,
        params: &[STEP, AbiType::MutCharPtrPtr, AbiType::MutSizePtr, ERR_OUT],
        python: false,
        php: true,
        go: false,
    },
    AbiFunction {
        suffix: "step_free",
        ret: AbiType::Void,
        params: &[STEP],
        python: false,
        php: true,
        go: true,
    },
];

/// C struct and opaque handle typedefs for PHP `FFI::cdef`.
pub const PHP_TYPEDEFS: &[&str] = &[
    "typedef struct openxcvr_unified_xcvr openxcvr_unified_xcvr;",
    "typedef struct openxcvr_unified_step openxcvr_unified_step;",
    "typedef struct openxcvr_unified_procedure openxcvr_unified_procedure;",
    "typedef struct openxcvr_unified_error openxcvr_unified_error;",
    "typedef struct openxcvr_unified_control_plan openxcvr_unified_control_plan;",
    "typedef struct { size_t size; bool assume_nearest_revision; bool acknowledge_startup_interrupt; } openxcvr_unified_options;",
    "typedef struct openxcvr_unified_live_transport openxcvr_unified_live_transport;",
    "typedef struct { const uint8_t *data; size_t len; } openxcvr_unified_bytes;",
    "typedef struct { const char *label; openxcvr_unified_bytes bytes; } openxcvr_unified_page_input;",
    "typedef struct { size_t size; uint8_t slave_addr; uint8_t page; uint8_t bank; uint8_t offset; size_t len; } openxcvr_unified_read_request;",
];

/// Render the full PHP `FFI::cdef` declaration string for a lowered unified model.
pub fn php_cdef_declarations(lowered: &LoweredUnified<'_>) -> String {
    let mut out = String::new();
    for line in PHP_TYPEDEFS {
        out.push_str(line);
        out.push('\n');
    }
    for func in CLIENT_FUNCTIONS.iter().filter(|f| f.php) {
        let mut proto = func.c_prototype();
        // `string_free` takes `char *` in C/PHP FFI (`void *` in Python ctypes).
        if func.suffix == "string_free" {
            proto = "void openxcvr_unified_string_free(char *);".to_string();
        }
        out.push_str(&proto);
        out.push('\n');
    }
    for area in lowered.callable_areas().filter(|a| a.direct_c_export) {
        out.push_str(&format!(
            "int32_t openxcvr_unified_read_{}_json(openxcvr_unified_xcvr *, char **, size_t *);\n",
            area.area.call
        ));
    }
    out
}

/// Ordered list of symbol suffixes (without `openxcvr_unified_`) required by Go's `dlsym` loader.
/// `open_path` comes first so macOS dyld verification can resolve it immediately, followed by
/// `abi_version` so the ABI handshake executes before binding the remaining symbols.
pub fn go_required_symbol_suffixes(lowered: &LoweredUnified<'_>) -> Vec<String> {
    let mut names = Vec::new();
    names.push("open_path".to_string());
    names.push("abi_version".to_string());
    for func in CLIENT_FUNCTIONS
        .iter()
        .filter(|f| f.go && f.suffix != "open_path" && f.suffix != "abi_version")
    {
        names.push(func.suffix.to_string());
    }
    for area in lowered.callable_areas().filter(|a| a.direct_c_export) {
        names.push(format!("read_{}_json", area.area.call));
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn client_functions_are_unique_and_include_abi_version() {
        let mut seen = BTreeSet::new();
        for f in CLIENT_FUNCTIONS {
            assert!(seen.insert(f.suffix), "duplicate ABI suffix: {}", f.suffix);
            assert!(
                !f.suffix.is_empty()
                    && f.suffix
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "invalid ABI suffix: {}",
                f.suffix
            );
        }
        let abi = CLIENT_FUNCTIONS
            .iter()
            .find(|f| f.suffix == "abi_version")
            .expect("abi_version present");
        assert!(abi.python && abi.php && abi.go);
        assert_eq!(abi.ret, AbiType::U32);
        assert!(abi.params.is_empty());
    }
}
