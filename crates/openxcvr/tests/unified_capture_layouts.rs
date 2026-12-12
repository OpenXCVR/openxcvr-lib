//! One `open_path` test per capture layout in spec section 3.
//!
//! Every layout is built here from the corpus with explicit offsets. Nothing
//! under `tests/fixtures/captures/` is a committed copy. CMIS nominal
//! wavelength is on Page 01h; SFF-8636 CLEI is on Page 02h. Per-page ethtool
//! text writes Page 00h last, so ignoring `Page:` and appending upper blocks
//! linearly fails vendor identity too.

use openxcvr::{
    core::rev::Rev,
    xcvr::{
        open_path,
        pure::{Reason, Support},
        Concept, ErrorKind, OpenOptions, Value,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const CMIS: &str = "cmis/fboss-cmis-4-0-osfp-2x400g-dr4";
const QSFP: &str = "sff-8636/synthetic-sff8636-rev2-11";
const SFP: &str = "sff-8472/finisar-ftlx8571d3bcl-mup0wb0";

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "openxcvr-layouts-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(rel)
}

fn slices(stem: &Path) -> Vec<(String, Vec<u8>)> {
    let prefix = format!("{}.", stem.file_name().unwrap().to_str().unwrap());
    let mut found = Vec::new();
    for entry in fs::read_dir(stem.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let Some(label) = rest.strip_suffix(".bin") else {
            continue;
        };
        if label.contains('.') {
            continue;
        }
        found.push((label.to_string(), fs::read(&path).unwrap()));
    }
    found.sort();
    found
}

fn part<'a>(parts: &'a [(String, Vec<u8>)], label: &str) -> &'a [u8] {
    parts
        .iter()
        .find(|(name, _)| name == label)
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .as_slice()
}

fn page_no(label: &str) -> Option<u8> {
    let hex = label.strip_prefix("page-")?.strip_suffix('h')?;
    (hex.len() == 2)
        .then(|| u8::from_str_radix(hex, 16).ok())
        .flatten()
}

fn write_stem(dir: &Path, stem_name: &str, parts: &[(String, Vec<u8>)]) {
    for (label, bytes) in parts {
        fs::write(dir.join(format!("{stem_name}.{label}.bin")), bytes).unwrap();
    }
}

/// Lower 128, then page `n` at `128 * (n + 1)`. `pages` must be contiguous
/// from 00h or the allocation below is too small.
fn dense_paged(parts: &[(String, Vec<u8>)], pages: &[u8]) -> Vec<u8> {
    let mut image = vec![0u8; 128 * (1 + pages.len())];
    let lower = part(parts, "lower");
    assert_eq!(lower.len(), 128);
    image[..128].copy_from_slice(lower);
    for &n in pages {
        let bytes = part(parts, &format!("page-{n:02x}h"));
        assert_eq!(bytes.len(), 128);
        let start = 128 * (usize::from(n) + 1);
        image[start..start + 128].copy_from_slice(bytes);
    }
    image
}

/// `optoe_translate_offset`: lower at `0..128`, upper page `n` at
/// `128 + n * 128`. Missing pages stay zero.
fn kernel_paged(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut image = vec![0u8; 128 + 256 * 128];
    assert_eq!(image.len(), 32_896);
    image[..128].copy_from_slice(part(parts, "lower"));
    for (label, bytes) in parts {
        let Some(n) = page_no(label) else {
            continue;
        };
        assert_eq!(bytes.len(), 128);
        let start = 128 + usize::from(n) * 128;
        image[start..start + 128].copy_from_slice(bytes);
    }
    image
}

/// A0h at `0..256` (a short corpus file leaves the rest zero) and A2h at
/// `256..512`.
fn sfp_512(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut image = vec![0u8; 512];
    let a0 = part(parts, "a0h");
    let a2 = part(parts, "a2h");
    assert!(a0.len() <= 256 && a2.len() <= 256);
    image[..a0.len()].copy_from_slice(a0);
    image[256..256 + a2.len()].copy_from_slice(a2);
    image
}

/// `ethtool.c` `dump_hex`: `Offset\\t\\tValues`, `------\\t\\t------`, then
/// `\\n0x%04x:\\t\\t` and `%02x ` per byte.
fn dump_hex(data: &[u8], offset: usize) -> String {
    let mut out = String::from("Offset\t\tValues\n------\t\t------");
    for (index, byte) in data.iter().enumerate() {
        if index % 16 == 0 {
            out.push_str(&format!("\n0x{:04x}:\t\t", offset + index));
        }
        out.push_str(&format!("{byte:02x} "));
    }
    out.push('\n');
    out
}

fn push_form2(out: &mut String, header: &str, data: &[u8], offset: usize) {
    out.push_str(header);
    out.push('\n');
    out.push_str(&dump_hex(data, offset));
    out.push('\n');
}

/// Page 00h is written last. A parser that ignores `Page:` and appends upper
/// blocks in order stores some other page where page 00h belongs.
fn form2_paged(parts: &[(String, Vec<u8>)], bank: bool) -> String {
    let mut uppers: Vec<&(String, Vec<u8>)> = parts
        .iter()
        .filter(|(label, _)| page_no(label).is_some())
        .collect();
    uppers.sort_by_key(|(label, _)| page_no(label).unwrap());
    if let Some(index) = uppers.iter().position(|(label, _)| label == "page-00h") {
        let page00 = uppers.remove(index);
        uppers.push(page00);
    }
    let mut text = String::new();
    let lower_header = if bank {
        "Bank: 0x0\nPage: 0x0\n"
    } else {
        "Page: 0x0\n"
    };
    push_form2(&mut text, lower_header, part(parts, "lower"), 0);
    for (label, bytes) in uppers {
        let n = page_no(label).unwrap();
        let header = if bank {
            format!("Bank: 0x0\nPage: 0x{n:x}\n")
        } else {
            format!("Page: 0x{n:x}\n")
        };
        push_form2(&mut text, &header, bytes, 0x80);
    }
    text
}

fn form2_sfp(parts: &[(String, Vec<u8>)]) -> String {
    let mut text = String::new();
    push_form2(
        &mut text,
        "I2C Address: 0x50\nPage: 0x0\n",
        part(parts, "a0h"),
        0,
    );
    push_form2(
        &mut text,
        "I2C Address: 0x51\nPage: 0x0\n",
        part(parts, "a2h"),
        0,
    );
    text
}

/// CRLF, trailing spaces, uppercase hex, and offsets without `0x`.
fn lenient_form1(canonical: &str) -> String {
    let mut lines: Vec<String> = canonical
        .split('\n')
        .map(|line| {
            if let Some(rest) = line.strip_prefix("0x") {
                let (offset, values) = rest.split_once(':').expect("data line");
                format!("{offset}:\t\t{} ", values.trim().to_ascii_uppercase())
            } else if line.is_empty() {
                String::new()
            } else {
                format!("{line}  ")
            }
        })
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    text
}

fn assert_same(stem: &Path, layout: &Path, exact: bool) {
    let mut oracle = open_path(stem, OpenOptions::default())
        .unwrap_or_else(|error| panic!("stem {}: {error}", stem.display()));
    let mut opened = open_path(layout, OpenOptions::default())
        .unwrap_or_else(|error| panic!("layout {}: {error}", layout.display()));
    assert_eq!(opened.standard(), oracle.standard(), "{}", layout.display());
    assert_eq!(opened.identity().unwrap(), oracle.identity().unwrap());
    for &concept in Concept::ALL {
        let name = concept.name();
        match oracle.get(concept) {
            Ok(value) => {
                let actual = opened
                    .get(concept)
                    .unwrap_or_else(|error| panic!("{name}: {error}"));
                assert_eq!(actual, value, "{name}");
            }
            Err(error) if exact => {
                let actual = opened.get(concept).expect_err(name);
                assert_eq!(
                    actual.kind(),
                    error.kind(),
                    "{name}: oracle {error}; layout {actual}"
                );
            }
            Err(_) => {}
        }
    }
}

fn assert_clei_on_page_02h(stem: &Path, layout: &Path) {
    let mut oracle = open_path(stem, OpenOptions::default()).unwrap();
    let mut opened = open_path(layout, OpenOptions::default()).unwrap();
    let value = oracle
        .get(Concept::Clei)
        .expect("SFF-8636 CLEI is page 02h");
    assert!(
        matches!(value.value, Value::Text(ref text) if !text.is_empty()),
        "{value:?}"
    );
    assert_eq!(opened.get(Concept::Clei).unwrap(), value);
}

fn assert_rejected(text: &str, line: usize) {
    let temp = Temp::new();
    let path = temp.write("bad.hex", text);
    let error = match open_path(&path, OpenOptions::default()) {
        Ok(_) => panic!("malformed ethtool text opened"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), ErrorKind::InvalidData, "{error}");
    assert!(error.message().contains(&format!("line {line}")), "{error}");
}

#[test]
fn stem_page_set_matches_cmis_fixture() {
    let stem = fixture(CMIS);
    let parts = slices(&stem);
    let temp = Temp::new();
    let name = stem.file_name().unwrap().to_str().unwrap();
    write_stem(&temp.0, name, &parts);
    assert_same(&stem, &temp.0.join(format!("{name}.lower.bin")), true);
    assert_same(&stem, &temp.0.join(name), true);
}

#[test]
fn a0h_a2h_pair_matches_sff8472_fixture() {
    let stem = fixture(SFP);
    let parts = slices(&stem);
    let temp = Temp::new();
    let name = stem.file_name().unwrap().to_str().unwrap();
    write_stem(&temp.0, name, &parts);
    assert_same(&stem, &temp.0.join(format!("{name}.a0h.bin")), true);
    assert_same(&stem, &temp.0.join(format!("{name}.a2h.bin")), true);
}

#[test]
fn directory_holding_one_capture() {
    let cmis = fixture(CMIS);
    let parts = slices(&cmis);
    let temp = Temp::new();
    let stem_dir = temp.0.join("stem");
    fs::create_dir(&stem_dir).unwrap();
    write_stem(
        &stem_dir,
        cmis.file_name().unwrap().to_str().unwrap(),
        &parts,
    );
    assert_same(&cmis, &stem_dir, true);

    let qsfp = fixture(QSFP);
    let text = form2_paged(&slices(&qsfp), false);
    let text_dir = temp.0.join("ethtool");
    fs::create_dir(&text_dir).unwrap();
    fs::write(text_dir.join("saved.hex"), &text).unwrap();
    assert_same(&qsfp, &text_dir, true);
    assert_clei_on_page_02h(&qsfp, &text_dir);
}

#[test]
fn dense_image_matches_fixture() {
    let qsfp = fixture(QSFP);
    let qsfp_parts = slices(&qsfp);
    let qsfp_image = dense_paged(&qsfp_parts, &[0x00, 0x01, 0x02, 0x03]);
    assert_eq!(qsfp_image.len(), 640);
    let sfp = fixture(SFP);
    let sfp_image = sfp_512(&slices(&sfp));
    assert_eq!(sfp_image.len(), 512);

    let temp = Temp::new();
    let qsfp_path = temp.write("qsfp.bin", &qsfp_image);
    let sfp_path = temp.write("sfp.bin", &sfp_image);
    // These images carry exactly the stem's supplied pages (SFP A0h is
    // zero-padded from 128 to 256, so its error kinds need not match).
    assert_same(&qsfp, &qsfp_path, true);
    assert_clei_on_page_02h(&qsfp, &qsfp_path);
    assert_same(&sfp, &sfp_path, false);
}

#[test]
fn kernel_eeprom_dump_matches_dense_image() {
    let cmis = fixture(CMIS);
    let cmis_parts = slices(&cmis);
    let mut full = kernel_paged(&cmis_parts);
    assert_eq!(full.len(), 32_896);
    let mut truncated = full.clone();
    // Page 00h is `128..256`. The next absent upper page ends the file there.
    truncated.truncate(256);
    assert_eq!(&truncated[..128], part(&cmis_parts, "lower"));
    assert_eq!(&truncated[128..256], part(&cmis_parts, "page-00h"));

    let sfp = fixture(SFP);
    let sfp_image = sfp_512(&slices(&sfp));

    let temp = Temp::new();
    let full_path = temp.write("eeprom-cmis", &full);
    let short_path = temp.write("eeprom-cmis-page00", &truncated);
    let sfp_path = temp.write("eeprom-sfp", &sfp_image);
    // Zero-filled absent pages may decode where the stem reports not-supplied.
    assert_same(&cmis, &full_path, false);
    assert_same(&sfp, &sfp_path, false);

    // Match the short dump against a capture with precisely the same extent,
    // not the full fixture whose real Page 01h supplies the wavelength.
    temp.write("short-reference.lower.bin", part(&cmis_parts, "lower"));
    temp.write(
        "short-reference.page-00h.bin",
        part(&cmis_parts, "page-00h"),
    );
    assert_same(&temp.0.join("short-reference"), &short_path, true);

    let options = OpenOptions::default();
    let concept = Concept::WavelengthNm;
    let mut short = open_path(&short_path, options).unwrap();
    assert_eq!(short.standard().decoded_revision, Rev::CMIS_4_0);
    assert_eq!(
        short.supports(concept).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    let missing = short.get(concept).unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotSupplied);
    assert_eq!(missing.subject(), Some("wavelength_nm"));

    let mut complete = open_path(&full_path, options).unwrap();
    let Value::Quantity(nm) = complete.get(concept).unwrap().value else {
        panic!("expected CMIS 4.0 nominal wavelength");
    };
    assert!((nm - 1311.0).abs() < 1e-8, "{nm} nm");

    // A zero word still occupies Page 01h: the capture supports the concept,
    // although the wire code denotes no wavelength value. It must not be
    // mistaken for the short dump's missing page (or returned as 0 nm).
    full[256 + 10..256 + 12].fill(0);
    let zero_path = temp.write("eeprom-cmis-zero-wavelength", &full);
    let mut zero = open_path(&zero_path, options).unwrap();
    assert_eq!(zero.supports(concept).unwrap(), Support::Supported);
    assert_eq!(
        zero.get(concept).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
}

#[test]
fn ethtool_hex_matches_fixture() {
    let qsfp = fixture(QSFP);
    let qsfp_parts = slices(&qsfp);
    let qsfp_dense = dense_paged(&qsfp_parts, &[0x00, 0x01, 0x02, 0x03]);
    let sfp = fixture(SFP);
    let sfp_parts = slices(&sfp);
    let sfp_dense = sfp_512(&sfp_parts);
    let cmis = fixture(CMIS);
    let cmis_parts = slices(&cmis);

    let temp = Temp::new();
    let form1_qsfp = temp.write("qsfp-linear.hex", dump_hex(&qsfp_dense, 0));
    let form1_sfp = temp.write("sfp-linear.hex", dump_hex(&sfp_dense, 0));
    let form1_lenient = temp.write("sfp-lenient.hex", lenient_form1(&dump_hex(&sfp_dense, 0)));
    let form2_cmis = temp.write("cmis-pages.hex", form2_paged(&cmis_parts, true));
    let form2_qsfp = temp.write("qsfp-pages.hex", form2_paged(&qsfp_parts, false));
    // What ethtool itself prints: 128 bytes of A0h and of A2h (sfpid.c
    // SFF8079_PAGE_SIZE), not the full 256-byte corpus slices.
    let sfp_128: Vec<(String, Vec<u8>)> = sfp_parts
        .iter()
        .map(|(label, data)| (label.clone(), data[..128].to_vec()))
        .collect();
    let form2_sfp = temp.write("sfp-pages.hex", form2_sfp(&sfp_128));

    assert!(
        fs::read_to_string(&form2_cmis)
            .unwrap()
            .contains("Bank: 0x0\nPage: 0x1\n"),
        "CMIS form 2 must name page 01h"
    );
    assert_same(&qsfp, &form1_qsfp, true);
    assert_clei_on_page_02h(&qsfp, &form1_qsfp);
    assert_same(&sfp, &form1_sfp, false);
    assert_same(&sfp, &form1_lenient, false);
    assert_same(&cmis, &form2_cmis, true);
    assert_same(&qsfp, &form2_qsfp, true);
    assert_clei_on_page_02h(&qsfp, &form2_qsfp);
    // A0h and A2h bytes past 128 are not in the text, so error kinds may differ.
    assert_same(&sfp, &form2_sfp, false);
}

fn refused(layout: &Path, accepted: &mut Vec<String>) {
    for options in [
        OpenOptions::default(),
        OpenOptions::default().with_assume_nearest_revision(true),
    ] {
        match open_path(layout, options) {
            Err(error) if error.kind() == ErrorKind::InvalidRequest => {}
            outcome => accepted.push(format!(
                "{} {options:?}: {:?}",
                layout.display(),
                outcome.map(|opened| opened.standard())
            )),
        }
    }
}

#[test]
fn labelled_files_refuse_an_address_model_the_header_contradicts() {
    let temp = Temp::new();
    let mut accepted = Vec::new();
    // Paged memory saved under the SFF-8472 A0h label.
    for (index, stem) in [CMIS, QSFP].into_iter().enumerate() {
        let parts = slices(&fixture(stem));
        let dir = temp.0.join(format!("paged-{index}"));
        fs::create_dir(&dir).unwrap();
        let image = [part(&parts, "lower"), part(&parts, "page-00h")].concat();
        fs::write(dir.join("x.a0h.bin"), &image).unwrap();
        for layout in [dir.join("x.a0h.bin"), dir.join("x"), dir.clone()] {
            refused(&layout, &mut accepted);
        }
        let text = format!(
            "I2C Address: 0x50\nPage: 0x0\n\n{}\n",
            dump_hex(&image[..128], 0)
        );
        refused(
            &temp.write(&format!("paged-{index}.hex"), text),
            &mut accepted,
        );
    }
    // SFF-8472 A0h saved under the paged labels.
    let parts = slices(&fixture(SFP));
    let dir = temp.0.join("sfp");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("x.lower.bin"), part(&parts, "a0h")).unwrap();
    fs::write(dir.join("x.page-00h.bin"), part(&parts, "a2h")).unwrap();
    for layout in [dir.join("x.lower.bin"), dir.join("x"), dir.clone()] {
        refused(&layout, &mut accepted);
    }
    let text = format!("Page: 0x0\n\n{}\n", dump_hex(part(&parts, "a0h"), 0));
    refused(&temp.write("sfp.hex", text), &mut accepted);
    assert!(accepted.is_empty(), "{accepted:#?}");

    // A partial A0h whose header matches still opens.
    let mut a0 = part(&parts, "a0h")[..95].to_vec();
    a0[94] = 0x0A;
    let path = temp.write("partial.a0h.bin", &a0);
    let opened = open_path(&path, OpenOptions::default()).unwrap();
    assert_eq!(opened.standard().decoded_revision, Rev::SFF8472_12_5);
}

#[test]
fn ethtool_hex_refuses_malformed_text() {
    let row = "00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 ";
    assert_rejected(
        &format!("Offset\t\tValues\n------\t\t------\n0x0000:\t\t{row}\n0x0020:\t\t{row}\n"),
        4,
    );
    assert_rejected("Offset\t\tValues\n------\t\t------\n0x0080:\t\t00 \n", 3);
    assert_rejected(
        "Bank: 0x1\nPage: 0x0\n\nOffset\t\tValues\n------\t\t------\n0x0000:\t\t00 \n",
        1,
    );
    assert_rejected("Offset\t\tValues\n------\t\t------\n0x0000:\t\tzz \n", 3);
    assert_rejected(
        "Offset\t\tValues\n------\t\t------\n0x0000:\t\t00 \n\nPage: 0x1\n",
        5,
    );
    // Duplicate page: both blocks are full 128-byte pages, so only the
    // duplicate can be what is refused.
    let page_1 = format!("Page: 0x1\n\n{}\n", dump_hex(&[0u8; 128], 0x80));
    let page_1_again = format!("Page: 0x1\n\n{}\n", dump_hex(&[0x11u8; 128], 0x80));
    assert_rejected(&format!("{page_1}{page_1_again}"), 14);
    // A per-page block that is not exactly one 128-byte page.
    assert_rejected(&format!("Page: 0x0\n\n{}\n", dump_hex(&[0u8; 256], 0)), 5);
    assert_rejected(&format!("Page: 0x3\n\n{}\n", dump_hex(&[0u8; 64], 0x80)), 5);
    assert_rejected(
        &format!(
            "I2C Address: 0x50\nPage: 0x0\n\n{}\n",
            dump_hex(&[0u8; 256], 0)
        ),
        6,
    );
    // An I2C block under a page other than 0x0.
    assert_rejected(
        &format!(
            "I2C Address: 0x50\nPage: 0x1\n\n{}\n",
            dump_hex(&[0u8; 128], 0)
        ),
        2,
    );
}
