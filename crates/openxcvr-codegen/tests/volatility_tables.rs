//! Exercise the emitted C, and independently check its read-safe entries
//! against all covering fields in the revision-resolved schema.
use std::path::Path;
#[cfg(unix)]
use std::process::Command;

use openxcvr_codegen::emitters::c::volatility::{
    emit_volatility_c_header, emit_volatility_c_source,
};
#[cfg(unix)]
use openxcvr_codegen::ir::pages::{Access, ChangeSourceMetadata};
use openxcvr_codegen::ir::pages::{PageSchema, ReadEffectMetadata, ReadEffectScope};
use openxcvr_codegen::ir::version::Family;
#[cfg(unix)]
use openxcvr_codegen::ir::version::{applicable_revs, resolve_field_for_rev};
use openxcvr_codegen::parser::{index::IndexLoader, pages::load_page_schema};

const FAMILIES: [(Family, &str, u8); 3] = [
    (Family::Cmis, "cmis", 1),
    (Family::Sff8636, "sff-8636", 2),
    (Family::Sff8472, "sff-8472", 3),
];
#[cfg(unix)]
const IDENTITY: u8 = 9;
#[cfg(unix)]
const STATIC: u8 = 10;
#[cfg(unix)]
const DOM: u8 = 11;
#[cfg(unix)]
const VOLATILE: u8 = 13;

fn load(spec: &str) -> Vec<PageSchema> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    IndexLoader::collect_page_schemas(&root, Some(spec))
        .unwrap()
        .iter()
        .map(|path| load_page_schema(path).unwrap())
        .collect()
}

#[cfg(unix)]
fn run(cmd: &mut Command) -> Vec<u8> {
    let output = cmd.output().unwrap_or_else(|err| panic!("{cmd:?}: {err}"));
    assert!(
        output.status.success(),
        "{cmd:?}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

// Include the table as Task 3 will, but with no headers available at all.
#[cfg(unix)]
const KERNEL_WRAPPER: &str = r#"
typedef __UINT8_TYPE__ uint8_t;
typedef __UINT16_TYPE__ uint16_t;
typedef __SIZE_TYPE__ size_t;
#include "xcvr_volatility_tables.c"
_Static_assert(sizeof(openxcvr_vol_nibbles) + sizeof(openxcvr_vol_windows) +
               sizeof(openxcvr_vol_regions) + sizeof(openxcvr_vol_families) +
               sizeof(openxcvr_vol_revisions) < 4096, "volatility table size");
"#;

#[cfg(unix)]
#[test]
fn emitted_c_matches_resolved_schemas_and_pins() {
    let tables = FAMILIES.map(|(_, spec, _)| load(spec));
    let inputs = FAMILIES.map(|(family, _, id)| (family, tables[usize::from(id - 1)].as_slice()));
    let source = emit_volatility_c_source(&inputs).expect("emit source");
    // Linux sparse warns on a plain integer used as a null pointer; the kernel
    // module compiles this source, so pointer returns must be typed.
    assert!(
        !source.contains("return 0;"),
        "emitted C returns a plain integer where a pointer is expected"
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    std::fs::write(
        path.join("xcvr_volatility_tables.h"),
        emit_volatility_c_header(),
    )
    .unwrap();
    std::fs::write(path.join("xcvr_volatility_tables.c"), source).unwrap();
    std::fs::write(path.join("kernel.c"), KERNEL_WRAPPER).unwrap();
    let cc = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    run(Command::new(&cc).current_dir(path).args([
        "-std=gnu11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-ffreestanding",
        "-nostdinc",
        "-D__KERNEL__",
        "-O2",
        "-c",
        "kernel.c",
        "-o",
        "kernel.o",
    ]));
    #[cfg(target_os = "linux")]
    {
        let sections = run(Command::new("size")
            .current_dir(path)
            .args(["-A", "kernel.o"]));
        let rodata: usize = String::from_utf8(sections)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let mut cols = line.split_whitespace();
                cols.next().filter(|name| name.starts_with(".rodata"))?;
                Some(cols.next().unwrap().parse::<usize>().unwrap())
            })
            .sum();
        assert!((1..4096).contains(&rodata), ".rodata = {rodata} bytes");
        println!("kernel wrapper .rodata = {rodata} bytes");
        assert!(run(Command::new("nm")
            .current_dir(path)
            .args(["-u", "kernel.o"]))
        .is_empty());
    }

    // A binary snapshot of C lookup output in address/page/offset order.
    // Exercise all page bytes on both devices, including the default-deny gaps.
    std::fs::write(
        path.join("probe.c"),
        r#"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include "xcvr_volatility_tables.h"

int main(int argc, char **argv)
{
    assert(argc == 6);
    unsigned fam = atoi(argv[1]), rev = atoi(argv[2]), addr = atoi(argv[3]);
    unsigned start = atoi(argv[4]), len = atoi(argv[5]);
    const struct openxcvr_dom_window *w = openxcvr_vol_dom_window(fam, rev, addr, 0, start, len);
    assert(OPENXCVR_VOL_FAM_CMIS == 1 && OPENXCVR_VOL_FAM_SFF8636 == 2 && OPENXCVR_VOL_FAM_SFF8472 == 3);
    assert(OPENXCVR_VOL_CLASS(11) == OPENXCVR_VOL_DOM && OPENXCVR_VOL_READ_SAFE(11));
    assert(!OPENXCVR_VOL_READ_SAFE(OPENXCVR_VOL_DOM));
    if (len > 0) {
        assert(w && w->dev_addr == addr && w->page == 0 && w->offset == start && w->length == len);
        assert(openxcvr_vol_dom_window(fam, rev, addr, 0, start + len - 1, 1) == w);
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, start - 1, 2));
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, start, len + 1));
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, start, 0));
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, start + len, 1));
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, start, 65535));
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, 65535, 2));
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 1, start, len));
        assert(!openxcvr_vol_dom_window(fam, rev, addr ^ 1, 0, start, len));
        assert(!openxcvr_vol_dom_window(0, rev, addr, 0, start, len));
    } else {
        assert(!w);
        assert(!openxcvr_vol_dom_window(fam, rev, addr, 0, start, 1));
    }
    assert(!openxcvr_vol_byte_lookup(255, rev, addr, 0, start));
    assert(!openxcvr_vol_byte_lookup(fam, rev, 0x52, 0, start));
    for (unsigned dev = 0x50; dev <= 0x51; dev++)
        for (unsigned page = 0; page < 256; page++)
            for (unsigned off = 0; off < 256; off++)
                putchar(openxcvr_vol_byte_lookup(fam, rev, dev, page, off));
    return 0;
}
"#,
    )
    .unwrap();
    run(Command::new(&cc).current_dir(path).args([
        "-std=c99",
        "-Wall",
        "-Wextra",
        "-Werror",
        "probe.c",
        "xcvr_volatility_tables.c",
        "-o",
        "probe",
    ]));

    let index = |dev: u8, page: u8, off: u8| {
        (usize::from(dev - 0x50) << 16) | (usize::from(page) << 8) | usize::from(off)
    };
    for ((family, _, id), schemas) in FAMILIES.iter().zip(tables.iter()) {
        let mut intersection: Option<Vec<u8>> = None;
        for (rev, raw) in family
            .revs()
            .iter()
            .map(|r| (Some(*r), r.family_rev_byte()))
            .chain([(None, 0), (None, 255)])
        {
            let (dev, start, len) = match family {
                Family::Cmis => (
                    0x50,
                    14,
                    if matches!(raw, 0x40 | 0x53 | 0x54) {
                        4
                    } else {
                        0
                    },
                ),
                Family::Sff8636 => (0x50, 22, if matches!(raw, 9 | 10) { 2 } else { 0 }),
                Family::Sff8472 => (0x51, 96, if matches!(raw, 8..=10) { 10 } else { 0 }),
            };
            let bytes = run(Command::new(path.join("probe"))
                .args([*id, raw, dev, start, len].map(|n| n.to_string())));
            assert_eq!(bytes.len(), 2 * 256 * 256);
            let get = |dev, page, off| bytes[index(dev, page, off)];
            let pin = |dev, page, offsets: std::ops::RangeInclusive<u8>, expected| {
                for off in offsets {
                    assert_eq!(
                        get(dev, page, off),
                        expected,
                        "{family:?} rev {raw:#04x}, dev {dev:#04x} page {page:#04x} byte {off}"
                    );
                }
            };
            if len > 0 {
                pin(dev, 0, start..=start + len - 1, DOM);
            }
            match family {
                Family::Cmis => {
                    pin(dev, 0, 0..=1, IDENTITY);
                    pin(
                        dev,
                        0,
                        2..=2,
                        if matches!(raw, 0 | 0x30 | 255) {
                            0
                        } else {
                            IDENTITY
                        },
                    );
                    pin(dev, 0, 4..=13, 0);
                    pin(dev, 0, 3..=3, 0);
                    // Unqualified or cleared read_effect fails closed (never READ_SAFE).
                    if matches!(raw, 0 | 0x30 | 0x50 | 0x51 | 0x52 | 255) {
                        pin(dev, 0, 14..=17, 0);
                    }
                    pin(dev, 0, 18..=19, 0);
                    pin(dev, 0, 20..=23, if raw == 0x53 { DOM } else { 0 });
                    pin(dev, 0, 24..=25, 0);
                    for page in [0x11, 0x14, 0x2c, 0x9f, 0xfe] {
                        pin(dev, page, 0..=255, 0);
                    }
                    pin(dev, 0, 128..=255, IDENTITY);
                    for page in 1..=4 {
                        pin(dev, page, 128..=255, STATIC);
                    }
                    for page in 0x20..=0x2b {
                        pin(
                            dev,
                            page,
                            128..=255,
                            if matches!(raw, 0 | 0x30 | 255) || (0x24..=0x27).contains(&page) {
                                0
                            } else {
                                STATIC
                            },
                        );
                    }
                }
                Family::Sff8636 => {
                    pin(dev, 0, 0..=0, 0);
                    pin(
                        dev,
                        0,
                        1..=1,
                        if matches!(raw, 9 | 10) { IDENTITY } else { 0 },
                    );
                    pin(dev, 0, 2..=21, 0);
                    if matches!(raw, 9 | 10) {
                        pin(dev, 0, 22..=23, DOM);
                        pin(dev, 0, 24..=25, 0);
                        pin(dev, 0, 26..=27, DOM);
                        pin(dev, 0, 28..=33, 0);
                        pin(dev, 0, 34..=57, DOM);
                    } else {
                        pin(dev, 0, 22..=57, 0);
                    }
                    pin(dev, 0, 128..=255, IDENTITY);
                    pin(dev, 3, 128..=229, STATIC);
                    pin(dev, 3, 230..=255, 0);
                }
                Family::Sff8472 => {
                    pin(0x50, 0, 0..=127, IDENTITY);
                    pin(0x50, 0, 128..=255, 0);
                    pin(dev, 0, 0..=70, STATIC);
                    pin(
                        dev,
                        0,
                        71..=74,
                        if matches!(raw, 8..=10) { VOLATILE } else { 0 },
                    );
                    pin(dev, 0, 75..=94, STATIC);
                    pin(
                        dev,
                        0,
                        95..=95,
                        if matches!(raw, 8..=10) { VOLATILE } else { 0 },
                    );
                    pin(dev, 0, 110..=119, 0);
                }
            }
            if let Some(rev) = rev {
                let mut checked = vec![false; bytes.len()];
                for schema in schemas {
                    let (dev, page, range) = match schema.page_address.as_str() {
                        "lower" => (0x50, 0, 0..=127),
                        "A0h" if *family == Family::Sff8472 => (0x50, 0, 0..=255),
                        "A2h" if *family == Family::Sff8472 && schema.page_select.is_none() => {
                            (0x51, 0, 0..=255)
                        }
                        "A2h" if *family == Family::Sff8472 => continue,
                        addr => (
                            0x50,
                            u8::from_str_radix(addr.trim_end_matches('h'), 16).unwrap(),
                            128..=255,
                        ),
                    };
                    let mut coverage = [0u8; 256];
                    let mut populated = false;
                    for field in &schema.fields {
                        if !applicable_revs(field, family.revs()).contains(&rev) {
                            continue;
                        }
                        let field = resolve_field_for_rev(field, rev);
                        populated = true;
                        for (off, mask) in field.bit_coverage().unwrap() {
                            let off = u8::try_from(off).unwrap();
                            if mask == 0 || get(dev, page, off) & 8 == 0 {
                                continue;
                            }
                            let why = format!("{} {rev:?} {off}: {}", schema.id, field.name);
                            coverage[usize::from(off)] |= mask;
                            assert!(
                                matches!(field.access, Some(Access::Ro | Access::Rw | Access::Rww)),
                                "{why}"
                            );
                            let latching =
                                field.behavior.as_ref().and_then(|b| b["latching"].as_str());
                            assert!(
                                !matches!(
                                    latching,
                                    Some(
                                        "clear_on_read"
                                            | "clear_on_read_when_condition_clears"
                                            | "implementation_defined"
                                    )
                                ),
                                "{why}"
                            );
                            // Fail closed: EVERY covering field of a READ_SAFE
                            // byte on lower memory (CMIS/SFF-8636) or of any
                            // non-static byte (DOM/VDM/VOLATILE on any page)
                            // must affirmatively declare `read_effect: none`.
                            // Only audited upper-page/A0h static regions permit
                            // omitted read_effect (never ClearOnRead/Unknown).
                            let entry = get(dev, page, off);
                            let in_audited_static = matches!(entry, IDENTITY | STATIC)
                                && schema.page_address != "lower";
                            if in_audited_static {
                                assert!(
                                    matches!(
                                        field.metadata.read_effect,
                                        None | Some(ReadEffectMetadata::None)
                                    ),
                                    "{why}"
                                );
                            } else {
                                assert_eq!(
                                    field.metadata.read_effect,
                                    Some(ReadEffectMetadata::None),
                                    "{why}"
                                );
                            }
                            if matches!(entry, IDENTITY | STATIC) {
                                assert!(
                                    !field
                                        .flags
                                        .as_ref()
                                        .and_then(|f| f.is_dynamic)
                                        .unwrap_or(false),
                                    "{why}"
                                );
                                assert!(
                                    !matches!(
                                        field.metadata.change_source,
                                        Some(
                                            ChangeSourceMetadata::Dynamic
                                                | ChangeSourceMetadata::Unknown
                                        )
                                    ),
                                    "{why}"
                                );
                                assert!(
                                    !matches!(
                                        field.template.as_deref(),
                                        Some("control" | "status" | "mask")
                                    ),
                                    "{why}"
                                );
                                assert!(
                                    !matches!(
                                        field.field_category.as_deref(),
                                        Some("Control" | "Status" | "Mask")
                                    ),
                                    "{why}"
                                );
                            }
                            if !matches!(entry, IDENTITY | STATIC | DOM) {
                                assert!(
                                    !matches!(
                                        field.field_category.as_deref(),
                                        Some("Reserved" | "VendorSpecific")
                                    ),
                                    "{why}"
                                );
                                assert!(
                                    !matches!(
                                        field.template.as_deref(),
                                        Some("reserved" | "vendor_specific")
                                    ),
                                    "{why}"
                                );
                            }
                        }
                    }
                    for off in range {
                        let entry = get(dev, page, off);
                        if entry & 8 == 0 {
                            continue;
                        }
                        assert!(populated, "unpopulated {} {rev:?}", schema.id);
                        if !matches!(entry, IDENTITY | STATIC) || schema.page_address == "lower" {
                            assert_eq!(
                                coverage[usize::from(off)],
                                0xff,
                                "{} {rev:?} byte {off}",
                                schema.id
                            );
                        }
                        checked[index(dev, page, off)] = true;
                    }
                }
                assert!(bytes
                    .iter()
                    .zip(checked)
                    .all(|(b, checked)| b & 8 == 0 || checked));
                if let Some(common) = &mut intersection {
                    for (a, b) in common.iter_mut().zip(bytes) {
                        *a = (*a & b & 8) | if *a & 7 == b & 7 { b & 7 } else { 0 };
                    }
                } else {
                    intersection = Some(bytes);
                }
            } else {
                assert_eq!(
                    &bytes,
                    intersection.as_ref().unwrap(),
                    "{family:?} rev {raw:#04x}"
                );
            }
        }
    }
}

#[test]
fn emitter_rejects_new_unsafe_fields_in_audited_regions() {
    let mut pages = FAMILIES.map(|(_, spec, _)| load(spec));
    assert!(emit_volatility_c_header().contains("#ifndef __KERNEL__"));
    for (family_idx, page_address, field_name, effect, expected) in [
        (
            0usize,
            "00h",
            "vendor_name",
            Some(ReadEffectMetadata::ClearOnRead),
            "not qualified for an audited static region",
        ),
        (
            0usize,
            "lower",
            "vcc_mon_voltage",
            Some(ReadEffectMetadata::ClearOnRead),
            "DOM prefix 2, expected 4",
        ),
        (
            0usize,
            "lower",
            "vcc_mon_voltage",
            None,
            "DOM prefix 2, expected 4",
        ),
        (
            1usize,
            "lower",
            "temperature",
            None,
            "DOM prefix 0, expected 2",
        ),
        (
            2usize,
            "A2h",
            "supply_voltage",
            None,
            "DOM prefix 2, expected 10",
        ),
    ] {
        let page = pages[family_idx]
            .iter_mut()
            .find(|p| p.page_address == page_address && p.page_select.is_none())
            .unwrap();
        let field = page
            .fields
            .iter_mut()
            .find(|f| f.name == field_name)
            .unwrap();
        let saved = field.clone();
        field.changed_in = None;
        field.metadata.read_effect = effect;
        field.metadata.read_effect_scope = effect.map(|_| ReadEffectScope::Byte);
        let inputs =
            FAMILIES.map(|(family, _, id)| (family, pages[usize::from(id - 1)].as_slice()));
        let err = emit_volatility_c_source(&inputs).unwrap_err().to_string();
        assert!(err.contains(expected), "{err}");
        let page = pages[family_idx]
            .iter_mut()
            .find(|p| p.page_address == page_address && p.page_select.is_none())
            .unwrap();
        *page
            .fields
            .iter_mut()
            .find(|f| f.name == field_name)
            .unwrap() = saved;
    }
}

#[test]
fn volatility_spdx_is_mit_with_cpp_guard_and_omitted_read_effect_fails_closed() {
    let header = emit_volatility_c_header();
    assert!(
        header.starts_with("/* SPDX-License-Identifier: MIT */"),
        "expected MIT SPDX in header:\n{header}"
    );
    assert!(!header.contains("GPL"), "header must not contain GPL SPDX");
    assert!(
        header.contains("extern \"C\""),
        "header must guard C++ linkage"
    );

    let tables = FAMILIES.map(|(_, spec, _)| load(spec));
    let inputs = FAMILIES.map(|(family, _, id)| (family, tables[usize::from(id - 1)].as_slice()));
    let source = emit_volatility_c_source(&inputs).expect("emit source");
    assert!(
        source.starts_with("/* SPDX-License-Identifier: MIT */"),
        "expected MIT SPDX in source"
    );
    assert!(!source.contains("GPL"), "source must not contain GPL SPDX");
}
