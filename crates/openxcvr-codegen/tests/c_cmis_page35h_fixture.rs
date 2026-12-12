//! The Rust reader the generator emits for the C-CMIS 1.4 Page 35h schema,
//! compiled and run on the shipped Page 35h capture, decodes the three
//! chromatic-dispersion monitors as signed big-endian values in schema order.
//!
//! The capture is a byte source only: it says nothing about which C-CMIS
//! revision, if any, the captured module implements. The check is that the
//! 1.4 schema's `i32be` rows at 128/132/136 read these bytes correctly.

use openxcvr_codegen::emitters::rust::pages::emit_page as emit_rust_page;
use openxcvr_codegen::ir::pages::FieldType;
use openxcvr_codegen::parser::pages::load_page_schema;
use openxcvr_codegen::validator::validate_pages;
use std::path::PathBuf;
use std::process::Command;

const CD_FIELDS: [(&str, u32); 3] = [
    ("rx_avg_cd_pm", 128),
    ("rx_min_cd_pm", 132),
    ("rx_max_cd_pm", 136),
];

/// First twelve bytes of the capture: -1, -3, 1 as big-endian two's
/// complement. Little-endian, unsigned or reordered reads all differ.
const CD_BYTES: [u8; 12] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfd, 0x00, 0x00, 0x00, 0x01,
];
const EXPECTED: [i64; 3] = [-1, -3, 1];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn c_cmis14_page35h_reader_decodes_fixture_cd_signed_big_endian() {
    let path = repo_root().join("schemas/c-cmis-1.4/page-35h-media-lane-link-pm.yaml");
    let schema =
        load_page_schema(&path).unwrap_or_else(|err| panic!("parse {}: {err}", path.display()));
    validate_pages(std::slice::from_ref(&schema)).expect("page 35h validates");
    for (name, offset) in CD_FIELDS {
        let field = schema
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("schema missing {name}"));
        assert_eq!(field.ty, FieldType::I32Be, "{name} type");
        assert_eq!(field.offset, Some(offset), "{name} offset");
    }

    let fixture = repo_root().join("tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-35h.bin");
    let bytes =
        std::fs::read(&fixture).unwrap_or_else(|err| panic!("read {}: {err}", fixture.display()));
    assert_eq!(bytes.len(), 128, "page 35h capture is one upper page");
    assert_eq!(bytes[..12], CD_BYTES, "capture CD bytes");

    let decoded = compile_and_decode(&emit_rust_page(&schema), &fixture);
    assert_eq!(
        decoded, EXPECTED,
        "rx_avg_cd_pm, rx_min_cd_pm, rx_max_cd_pm"
    );
}

/// Compile the emitted Page 35h reader and run it on the capture file. The
/// expected values are the caller's, from the byte pattern, not a decoder.
fn compile_and_decode(emitted: &str, fixture: &std::path::Path) -> [i64; 3] {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = emitted.replacen("use super::*;\n", "", 1);
    std::fs::write(dir.path().join("page.rs"), page).unwrap();
    let struct_name = emitted
        .lines()
        .find_map(|line| line.strip_prefix("pub struct "))
        .and_then(|rest| rest.split([' ', '{']).next())
        .expect("emitted page struct");
    let main = format!(
        r#"
#[path = "page.rs"]
mod page;
fn main() {{
    let path = std::env::args().nth(1).expect("fixture path");
    let bytes = std::fs::read(path).expect("read fixture");
    let mut buf = [0u8; 128];
    buf.copy_from_slice(&bytes);
    let decoded = page::{struct_name}::decode(&buf);
    println!("{{}} {{}} {{}}", decoded.rx_avg_cd_pm, decoded.rx_min_cd_pm, decoded.rx_max_cd_pm);
}}
"#
    );
    std::fs::write(dir.path().join("main.rs"), main).unwrap();
    let bin = dir.path().join("decode-page35h");
    let compile = Command::new("rustc")
        .args(["--edition", "2021", "-o"])
        .arg(&bin)
        .arg(dir.path().join("main.rs"))
        .output()
        .expect("rustc");
    assert!(
        compile.status.success(),
        "emitted page 35h reader failed to compile:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&bin)
        .arg(fixture)
        .output()
        .expect("run reader");
    assert!(
        run.status.success(),
        "reader failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    let values: Vec<i64> = stdout
        .split_whitespace()
        .map(|value| {
            value
                .parse()
                .unwrap_or_else(|err| panic!("reader output {stdout:?}: {err}"))
        })
        .collect();
    values
        .try_into()
        .unwrap_or_else(|values| panic!("reader printed {values:?}"))
}
