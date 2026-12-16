//! Fail-closed kernel read classification over revision-resolved page fields.
use std::fmt::Write;

use crate::ir::pages::{Access, ChangeSourceMetadata, PageSchema, ReadEffectMetadata};
use crate::ir::version::{applicable_revs, resolve_field_for_rev, Family, Rev};

const FAMILIES: [Family; 3] = [Family::Cmis, Family::Sff8636, Family::Sff8472];
const SAFE: u8 = 8;
const IDENTITY: u8 = 1;
const STATIC: u8 = 2;
const DOM: u8 = 3;
const VDM: u8 = 4;
const VOLATILE: u8 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Region {
    addr: u8,
    page: u8,
    base: u8,
}

const fn lower(addr: u8) -> Region {
    Region {
        addr,
        page: 0,
        base: 0,
    }
}

const fn upper(page: u8) -> Region {
    Region {
        addr: 0x50,
        page,
        base: 128,
    }
}

const fn dom_candidate(family: Family) -> (Region, u8, u8) {
    match family {
        Family::Cmis => (lower(0x50), 14, 12),
        Family::Sff8636 => (lower(0x50), 22, 36),
        Family::Sff8472 => (lower(0x51), 96, 10),
    }
}

fn regions(family: Family) -> Vec<Region> {
    match family {
        Family::Cmis => std::iter::once(lower(0x50))
            .chain((0..=4).chain(0x20..=0x2b).map(upper))
            .collect(),
        Family::Sff8636 => vec![lower(0x50), upper(0), upper(3)],
        Family::Sff8472 => vec![lower(0x50), lower(0x51)],
    }
}

fn schema_for(pages: &[PageSchema], region: Region, family: Family) -> anyhow::Result<&PageSchema> {
    let address = match (family, region) {
        (Family::Sff8472, Region { addr: 0x50, .. }) => "A0h".into(),
        (Family::Sff8472, _) => "A2h".into(),
        (_, Region { base: 0, .. }) => "lower".into(),
        _ => format!("{:02X}h", region.page),
    };
    let mut matches = pages
        .iter()
        .filter(|p| p.page_select.is_none() && p.page_address.eq_ignore_ascii_case(&address));
    match (matches.next(), matches.next()) {
        (Some(page), None) => Ok(page),
        _ => anyhow::bail!("expected one base page for {family:?} {address}"),
    }
}

#[derive(Clone, Copy, Default)]
struct Byte {
    coverage: u8,
    unsafe_field: bool,
    dynamic: bool,
    non_dynamic: bool,
    control_or_status: bool,
    non_telemetry: bool,
    reserved_or_vendor: bool,
    non_ro: bool,
}

fn static_class(family: Family, region: Region, off: u8) -> Option<u8> {
    match (family, region.addr, region.page, off) {
        (Family::Cmis | Family::Sff8636, 0x50, 0, 128..=255)
        | (Family::Sff8472, 0x50, 0, 0..=127) => Some(IDENTITY),
        (Family::Cmis, 0x50, 1..=4 | 0x20..=0x23 | 0x28..=0x2b, 128..=255)
        | (Family::Sff8636, 0x50, 3, 128..=229)
        | (Family::Sff8472, 0x51, 0, 0..=70 | 75..=94) => Some(STATIC),
        _ => None,
    }
}

fn project(
    family: Family,
    rev: Rev,
    region: Region,
    page: &PageSchema,
) -> anyhow::Result<[u8; 128]> {
    let mut bytes = [Byte::default(); 128];
    let mut populated = false;
    for field in &page.fields {
        if !applicable_revs(field, &[rev]).contains(&rev) {
            continue;
        }
        let field = resolve_field_for_rev(field, rev);
        let category = field.field_category.as_deref();
        let template = field.template.as_deref();
        let latching = field.behavior.as_ref().and_then(|b| b["latching"].as_str());
        let explicitly_unsafe =
            !matches!(field.access, Some(Access::Ro | Access::Rw | Access::Rww))
                || matches!(
                    latching,
                    Some(
                        "clear_on_read"
                            | "clear_on_read_when_condition_clears"
                            | "implementation_defined"
                    )
                )
                || matches!(
                    field.metadata.read_effect,
                    Some(effect) if effect != ReadEffectMetadata::None
                );
        // Fail closed on omitted or cleared read_effect: non-static bytes may
        // carry OPENXCVR_VOL_READ_SAFE only when every covering field
        // affirmatively declares `read_effect: none` (matching Rust/C catalogs).
        let unsafe_field =
            explicitly_unsafe || field.metadata.read_effect != Some(ReadEffectMetadata::None);
        let dynamic = field.flags.as_ref().and_then(|f| f.is_dynamic) == Some(true)
            || matches!(
                field.metadata.change_source,
                Some(ChangeSourceMetadata::Dynamic | ChangeSourceMetadata::Unknown)
            );
        let control_or_status = matches!(template, Some("control" | "status" | "mask"))
            || matches!(category, Some("Control" | "Status" | "Mask"));
        let telemetry = (category == Some("Telemetry")
            || matches!(
                template,
                Some("telemetry_module" | "telemetry_lane" | "vdm_sample_field")
            ))
            && field.metadata.change_source != Some(ChangeSourceMetadata::Unknown);
        let reserved_or_vendor = matches!(template, Some("reserved" | "vendor_specific"))
            || matches!(category, Some("Reserved" | "VendorSpecific"));
        for (off, mask) in field.bit_coverage().map_err(anyhow::Error::msg)? {
            if mask == 0 || !(u32::from(region.base)..u32::from(region.base) + 128).contains(&off) {
                continue;
            }
            populated = true;
            if static_class(family, region, off as u8).is_some()
                && (explicitly_unsafe || dynamic || control_or_status)
            {
                anyhow::bail!(
                    "{} {} byte {off}: {} is not qualified for an audited static region",
                    page.id,
                    rev.as_str(),
                    field.name
                );
            }
            let byte = &mut bytes[off as usize - usize::from(region.base)];
            byte.coverage |= mask;
            // Even one bit with an unsafe effect disqualifies the byte. This
            // includes byte-scoped effects: never mask them to the field bits.
            byte.unsafe_field |= unsafe_field;
            byte.dynamic |= dynamic;
            byte.non_dynamic |= !dynamic;
            byte.control_or_status |= control_or_status;
            byte.non_telemetry |= !telemetry;
            byte.reserved_or_vendor |= reserved_or_vendor;
            byte.non_ro |= field.access != Some(Access::Ro);
        }
    }
    let mut entries = [0; 128];
    if !populated {
        return Ok(entries);
    }
    let (dom_region, dom_start, dom_len) = dom_candidate(family);
    for (i, (entry, b)) in entries.iter_mut().zip(bytes).enumerate() {
        let off = region.base + i as u8;
        if let Some(cls) = static_class(family, region, off) {
            // Only audited, populated static regions may include MSA padding.
            *entry = cls | SAFE;
            continue;
        }
        if b.coverage != 0xff || b.unsafe_field {
            continue;
        }
        let identity = match (family, region.addr, region.base, off) {
            (Family::Cmis, 0x50, 0, 0..=1) | (Family::Sff8636, 0x50, 0, 0..=1) => true,
            // Deliberately unqualified at 3.0 despite full field coverage.
            (Family::Cmis, 0x50, 0, 2) if rev == Rev::V3_0 => continue,
            (Family::Cmis, 0x50, 0, 2) => true,
            _ => false,
        };
        // SFF-8636 Rev 2.11/2.12 §6.2.4/§6.2.5: the RO reserved/vendor
        // spacer bytes 24–25 and 28–33 are part of the monitor block.
        let dom = region == dom_region && (dom_start..dom_start + dom_len).contains(&off);
        let dom_spacer = dom && family == Family::Sff8636 && matches!(off, 24..=25 | 28..=33);
        if b.reserved_or_vendor && !(identity || dom_spacer) {
            continue;
        }
        let vdm = family == Family::Cmis && (0x24..=0x27).contains(&region.page);
        // SFF-8472 Rev 12.5a §9.5 Table 9-6 / §9.6 Table 9-11: 71–74
        // overlaps part of the external Rx_PWR coefficients. The DSL does
        // not express a byte-level policy for part of a coefficient. Keep
        // those bytes uncached regardless of revision or calibration mode.
        let enhanced_control_alias =
            family == Family::Sff8472 && region == lower(0x51) && (71..=74).contains(&off);
        let cls = if b.control_or_status || b.dynamic && b.non_dynamic || enhanced_control_alias {
            VOLATILE
        } else if identity && !b.dynamic && !b.non_ro {
            IDENTITY
        } else if dom
            && !b.non_ro
            && ((b.dynamic && !b.non_telemetry) || (dom_spacer && !b.dynamic))
        {
            DOM
        } else if vdm && !b.non_ro && b.dynamic && !b.non_telemetry {
            VDM
        } else if b.dynamic {
            VOLATILE
        } else {
            continue;
        };
        *entry = cls | SAFE;
    }
    Ok(entries)
}

fn intersect(a: u8, b: u8) -> u8 {
    (a & b & SAFE) | if a & 7 == b & 7 { b & 7 } else { 0 }
}

fn dom_length(family: Family, entries: &[u8; 128]) -> u8 {
    let (_, start, len) = dom_candidate(family);
    entries[usize::from(start)..usize::from(start + len)]
        .iter()
        .take_while(|&&entry| entry == DOM | SAFE)
        .count() as u8
}

/// The internal C table interface shared with the kernel consumer.
pub fn emit_volatility_c_header() -> &'static str {
    r#"/* SPDX-License-Identifier: MIT */
/* Generated by openxcvr-codegen. DO NOT EDIT. */
#ifndef OPENXCVR_VOLATILITY_TABLES_H
#define OPENXCVR_VOLATILITY_TABLES_H

#ifndef __KERNEL__
#include <stdint.h>
#include <stddef.h>
#endif

#ifdef __cplusplus
extern "C" {
#endif

enum openxcvr_vol_family {
    OPENXCVR_VOL_FAM_CMIS = 1,
    OPENXCVR_VOL_FAM_SFF8636 = 2,
    OPENXCVR_VOL_FAM_SFF8472 = 3,
};

enum openxcvr_vol_class {
    OPENXCVR_VOL_UNKNOWN = 0,
    OPENXCVR_VOL_IDENTITY = 1,
    OPENXCVR_VOL_STATIC = 2,
    OPENXCVR_VOL_DOM = 3,
    OPENXCVR_VOL_VDM = 4,
    OPENXCVR_VOL_VOLATILE = 5,
};

struct openxcvr_dom_window {
    uint8_t dev_addr;
    uint8_t page;
    uint16_t offset;
    uint16_t length;
};

/* rev is the raw on-wire byte: CMIS lower byte 1 (e.g. 0x54 = 5.4),
 * SFF-8636 lower byte 1, or SFF-8472 A0h byte 94 (compliance code).
 * Zero or an unmapped byte takes the intersection of supported revisions.
 * dev_addr is the 7-bit I2C address; lower memory is addressed as page 0.
 * READ_SAFE alone does not authorize caching or widening UNKNOWN/VOLATILE.
 */
uint8_t openxcvr_vol_byte_lookup(uint8_t family, uint8_t rev,
                                uint8_t dev_addr, uint8_t page,
                                uint8_t offset);
#define OPENXCVR_VOL_CLASS(entry)     ((entry) & 0x07U)
#define OPENXCVR_VOL_READ_SAFE(entry) (((entry) & 0x08U) != 0)

/* Return the certified window containing the entire nonempty request, or NULL. */
const struct openxcvr_dom_window *
openxcvr_vol_dom_window(uint8_t family, uint8_t rev, uint8_t dev_addr,
                        uint8_t page, uint16_t offset, uint16_t length);

#ifdef __cplusplus
}
#endif

#endif
"#
}

/// Emit the three-family table from the complete schema inputs.
pub fn emit_volatility_c_source(inputs: &[(Family, &[PageSchema])]) -> anyhow::Result<String> {
    let mut out = String::from("/* SPDX-License-Identifier: MIT */\n/* Generated by openxcvr-codegen. DO NOT EDIT. */\n#include \"xcvr_volatility_tables.h\"\n\n");
    let mut packed = Vec::<[u8; 64]>::new();
    let mut layouts = Vec::new();
    let mut windows = Vec::new();
    let mut rows = Vec::new();
    let counts = FAMILIES.map(|family| regions(family).len());
    let columns = *counts.iter().max().unwrap();
    let mut first_region = 0;
    for family in FAMILIES {
        let mut input = inputs.iter().filter(|(f, _)| *f == family);
        let pages = input
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing {family:?} input"))?
            .1;
        anyhow::ensure!(input.next().is_none(), "duplicate {family:?} input");
        let regions = regions(family);
        let schemas = regions
            .iter()
            .map(|&r| schema_for(pages, r, family))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let (dom_region, dom_start, expected_len) = dom_candidate(family);
        let dom_index = regions.iter().position(|r| *r == dom_region).unwrap();
        let mut projections = Vec::new();
        for &rev in family.revs() {
            let entries = regions
                .iter()
                .zip(&schemas)
                .map(|(&r, page)| project(family, rev, r, page))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let length = dom_length(family, &entries[dom_index]);
            // Enforce the exact qualified DOM prefix per revision so a schema
            // regression can neither shrink nor unexpectedly alter a certified
            // DOM window without updating the audited table.
            let expected_dom_len = match (family, rev) {
                (Family::Cmis, Rev::V4_0 | Rev::V5_3 | Rev::V5_4) => 4,
                (Family::Sff8636, Rev::Sff8636_2_11 | Rev::Sff8636_2_12) => 2,
                (Family::Sff8472, Rev::Sff8472_12_3 | Rev::Sff8472_12_4 | Rev::Sff8472_12_5) => {
                    expected_len
                }
                _ => 0,
            };
            anyhow::ensure!(
                length == expected_dom_len,
                "{family:?} {}: DOM prefix {length}, expected {expected_dom_len}",
                rev.as_str()
            );
            projections.push((rev.family_rev_byte(), entries));
        }
        let intersection =
            (1..projections.len()).fold(projections[0].1.clone(), |mut common, i| {
                for (a, b) in common.iter_mut().zip(&projections[i].1) {
                    for (a, &b) in a.iter_mut().zip(b) {
                        *a = intersect(*a, b);
                    }
                }
                common
            });
        layouts.push((
            rows.len(),
            projections.len() + 1,
            first_region,
            regions.len(),
        ));
        first_region += regions.len();
        for (rev, entries) in std::iter::once((0, intersection)).chain(projections) {
            let window = (
                dom_region.addr,
                dom_region.page,
                dom_start,
                dom_length(family, &entries[dom_index]),
            );
            let window_id = intern(&mut windows, window);
            let mut indices = Vec::new();
            for bytes in entries {
                let table = std::array::from_fn(|i| bytes[2 * i] | (bytes[2 * i + 1] << 4));
                let id = if table == [0; 64] {
                    0
                } else {
                    intern(&mut packed, table) + 1
                };
                anyhow::ensure!(id <= u8::MAX as usize, "too many unique volatility tables");
                indices.push(id);
            }
            rows.push((rev, window_id, indices));
        }
    }
    // Include the layout, revision indices and windows in the data budget.
    let table_bytes = packed.len() * 64
        + windows.len() * 6
        + rows.len() * (2 + columns)
        + counts.iter().sum::<usize>() * 3
        + layouts.len() * 4;
    anyhow::ensure!(
        table_bytes < 4096,
        "volatility table data is {table_bytes} bytes (limit: <4096)"
    );
    writeln!(
        out,
        "/* {table_bytes} bytes of table payload before compiler alignment. */"
    )?;
    out.push_str("static const uint8_t openxcvr_vol_nibbles[][64] = {\n");
    for table in packed {
        out.push_str("    {\n");
        for line in table.chunks(16) {
            out.push_str("       ");
            for byte in line {
                write!(out, " 0x{byte:02x},")?;
            }
            out.push('\n');
        }
        out.push_str("    },\n");
    }
    out.push_str("};\n\nstatic const struct openxcvr_dom_window openxcvr_vol_windows[] = {\n");
    for (addr, page, start, len) in windows {
        writeln!(out, "    {{ 0x{addr:02x}, 0x{page:02x}, {start}, {len} }},")?;
    }
    out.push_str("};\n\nstatic const struct {\n    uint8_t addr, page, base;\n} openxcvr_vol_regions[] = {\n");
    for Region { addr, page, base } in FAMILIES.into_iter().flat_map(regions) {
        writeln!(out, "    {{ 0x{addr:02x}, 0x{page:02x}, {base} }},")?;
    }
    write!(out, "}};\n\nstatic const struct {{\n    uint8_t first_rev, nrevs, first_region, nregions;\n}} openxcvr_vol_families[] = {{\n")?;
    for (first_rev, nrevs, first_region, nregions) in layouts {
        writeln!(
            out,
            "    {{ {first_rev}, {nrevs}, {first_region}, {nregions} }},"
        )?;
    }
    write!(out, "}};\n\nstruct openxcvr_vol_revision {{\n    uint8_t raw, window, tables[{columns}];\n}};\n\nstatic const struct openxcvr_vol_revision openxcvr_vol_revisions[] = {{\n")?;
    for (rev, window, indices) in rows {
        write!(out, "    {{ 0x{rev:02x}, {window}, {{")?;
        for id in indices {
            write!(out, " {id},")?;
        }
        out.push_str(" } },\n");
    }
    out.push_str(LOOKUPS);
    Ok(out)
}

fn intern<T: PartialEq>(items: &mut Vec<T>, item: T) -> usize {
    items.iter().position(|x| *x == item).unwrap_or_else(|| {
        items.push(item);
        items.len() - 1
    })
}

const LOOKUPS: &str = r#"};

static const struct openxcvr_vol_revision *
openxcvr_vol_resolve_rev(uint8_t family_idx, uint8_t rev)
{
    const struct openxcvr_vol_revision *rows =
        &openxcvr_vol_revisions[openxcvr_vol_families[family_idx].first_rev];
    size_t i;

    if (rev)
        for (i = 1; i < openxcvr_vol_families[family_idx].nrevs; ++i)
            if (rows[i].raw == rev)
                return &rows[i];
    return &rows[0];
}

uint8_t openxcvr_vol_byte_lookup(uint8_t family, uint8_t rev,
                                uint8_t dev_addr, uint8_t page,
                                uint8_t offset)
{
    const struct openxcvr_vol_revision *row;
    uint8_t family_idx, base = offset & 0x80u;
    size_t i, region;

    if (family < OPENXCVR_VOL_FAM_CMIS || family > OPENXCVR_VOL_FAM_SFF8472)
        return OPENXCVR_VOL_UNKNOWN;
    family_idx = family - 1;
    region = openxcvr_vol_families[family_idx].first_region;
    for (i = 0; i < openxcvr_vol_families[family_idx].nregions; ++i, ++region) {
        if (openxcvr_vol_regions[region].addr == dev_addr &&
            openxcvr_vol_regions[region].page == page &&
            openxcvr_vol_regions[region].base == base) {
            uint8_t id, packed;

            row = openxcvr_vol_resolve_rev(family_idx, rev);
            id = row->tables[i];
            if (!id)
                break;
            packed = openxcvr_vol_nibbles[id - 1][(offset & 0x7fu) >> 1];
            return (packed >> ((offset & 1u) * 4u)) & 0x0fu;
        }
    }
    return OPENXCVR_VOL_UNKNOWN;
}

const struct openxcvr_dom_window *
openxcvr_vol_dom_window(uint8_t family, uint8_t rev, uint8_t dev_addr,
                        uint8_t page, uint16_t offset, uint16_t length)
{
    const struct openxcvr_dom_window *window;
    uint16_t delta;

    if (family < OPENXCVR_VOL_FAM_CMIS || family > OPENXCVR_VOL_FAM_SFF8472)
        return (const struct openxcvr_dom_window *)0;
    window = &openxcvr_vol_windows[openxcvr_vol_resolve_rev(family - 1, rev)->window];
    if (!length || window->dev_addr != dev_addr || window->page != page ||
        offset < window->offset)
        return (const struct openxcvr_dom_window *)0;
    delta = offset - window->offset;
    if (delta >= window->length || length > window->length - delta)
        return (const struct openxcvr_dom_window *)0;
    return window;
}
"#;
