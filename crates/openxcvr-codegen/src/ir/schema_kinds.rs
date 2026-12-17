//! Single source of truth for schema namespace identifiers and shared literal
//! parsing across `ir`, `parser`, `validator`, `lower`, and `emitters`.

/// Recognised page schema namespace strings.
pub const PAGE_SCHEMAS: &[&str] = &["openxcvr.page.v1", "openxcvr.page.v2"];

/// Recognised enum schema namespace strings.
pub const ENUM_SCHEMAS: &[&str] = &["openxcvr.enum.v2"];

/// Recognised state-machine schema namespace strings.
pub const STATE_MACHINE_SCHEMAS: &[&str] =
    &["openxcvr.state_machine.v1", "openxcvr.state_machine.v2"];

/// Recognised index (`_index.yaml`) schema namespace strings.
pub const INDEX_SCHEMAS: &[&str] = &["openxcvr.schema_index.v1", "openxcvr.cdb_command_index.v1"];

pub const CDB_COMMAND_SCHEMA: &str = "openxcvr.cdb_command.v1";
pub const TOM_MESSAGE_SCHEMA: &str = "openxcvr.tom_message.v1";
pub const UNIFIED_VOCABULARY_SCHEMA: &str = "openxcvr.unified_vocabulary.v1";
pub const UNIFIED_AREA_SCHEMA: &str = "openxcvr.unified_area.v1";

/// Parse an unsigned integer literal in decimal or `0x`/`0X` hex form.
/// Rejects signs, whitespace inside digits, and empty strings.
pub fn parse_u64_literal(text: &str) -> Result<u64, String> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("bad hex literal {text:?}"));
        }
        u64::from_str_radix(hex, 16).map_err(|e| format!("bad hex literal {text:?}: {e}"))
    } else if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        Err(format!("bad integer literal {text:?}"))
    } else {
        text.parse::<u64>()
            .map_err(|e| format!("bad integer literal {text:?}: {e}"))
    }
}

/// Parse a byte-hex label with trailing `h`/`H` suffix (e.g. `"00h"`, `"03h"`).
pub fn parse_hex_h_u8(label: &str) -> Option<u8> {
    let trimmed = label.trim();
    let digits = trimmed
        .strip_suffix('h')
        .or_else(|| trimmed.strip_suffix('H'))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(digits, 16).ok()
}

/// Lexically normalize `.` and `..` components in a path without filesystem I/O.
pub(crate) fn normalize_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut normalized = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}
