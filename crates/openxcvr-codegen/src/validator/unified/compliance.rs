use std::collections::BTreeSet;

use anyhow::{ensure, Context};

use crate::ir::enums::EnumSchema;
use crate::ir::unified::{
    ComplianceByte, ComplianceName, ComplianceSource, ComplianceTable, ComplianceTest,
    FamilySurface, ResolvedComplianceSource, ResolvedComplianceTest,
};
use crate::ir::version::Rev;
use crate::lower::DerivedRow;
use crate::parser::unified::UnifiedSchemas;

use super::{entry_applies, span_covers, UnifiedFamilyInput};

pub(super) fn compile_family_compliance(
    unified: &UnifiedSchemas,
    family: &UnifiedFamilyInput<'_>,
    rows: &[DerivedRow],
    revisions: &[Rev],
    surface: &mut FamilySurface,
    failures: &mut Vec<String>,
) {
    for table in unified
        .areas
        .iter()
        .flat_map(|area| &area.compliance_tables)
    {
        if table.spec != family.spec {
            continue;
        }
        let mut editions = BTreeSet::new();
        for edition in &table.revisions {
            let Some((index, &rev)) = revisions
                .iter()
                .enumerate()
                .find(|(_, rev)| rev.as_str() == edition)
            else {
                failures.push(format!(
                    "{}: unknown compliance edition {edition}",
                    table.namespace
                ));
                continue;
            };
            if !editions.insert(index) {
                failures.push(format!(
                    "{}: duplicate compliance edition {edition}",
                    table.namespace
                ));
                continue;
            }
            let compiled = &mut surface.revisions[index].compliance;
            for source in &table.sources {
                match compile_compliance(table, source, rows, family.enums, rev) {
                    Ok(row)
                        if !compiled.iter().any(|prior| {
                            prior.at == row.at && prior.namespace == row.namespace
                        }) =>
                    {
                        compiled.push(row)
                    }
                    Ok(_) => failures.push(format!(
                        "{} {edition}: duplicate compliance source at byte {}",
                        table.namespace, source.byte
                    )),
                    Err(error) => failures.push(format!(
                        "{} {edition} byte {}: {error}",
                        table.namespace, source.byte
                    )),
                }
            }
        }
    }
}

/// The standard supplies positive byte-wide read-effect evidence. The catalog
/// must describe the referenced bits and must not contradict that evidence,
/// even through a different field name or an overlapping raw view.
fn compliance_byte(
    rows: &[DerivedRow],
    page_id: &str,
    byte: u8,
    mask: u8,
    rev: Rev,
) -> anyhow::Result<ComplianceByte> {
    let footprints = |row: &DerivedRow| {
        let mut bits = 0;
        let mut cover = |offset: i64, bit: i64| {
            let from = 8 * (offset - i64::from(byte)) + bit;
            for wire_bit in 0..8 {
                if (from..from + i64::from(row.bit_width)).contains(&wire_bit) {
                    bits |= 1 << wire_bit;
                }
            }
        };
        if let Some(instances) = &row.instances {
            for (&offset, &bit) in instances.offsets.iter().zip(&instances.bit_offsets) {
                cover(offset, bit);
            }
        } else {
            cover(i64::from(row.offset), i64::from(row.bit_offset));
        }
        bits
    };
    let mut occupied = 0;
    let mut physical = None;
    let active = || {
        rows.iter()
            .filter(|row| span_covers(row.since, row.until, rev))
    };
    for row in active().filter(|row| row.page_id == page_id) {
        let bits = footprints(row);
        if bits != 0 {
            ensure!(!row.banked, "compliance read cannot select a bank");
            occupied |= bits;
            physical = Some((row.address, row.page));
        }
    }
    ensure!(
        mask != 0 && occupied & mask == mask,
        "compliance bit outside the {page_id}:{byte} catalog footprint"
    );
    let (address, page) = physical.context("no physical compliance byte")?;
    for row in active().filter(|row| row.address == address && row.page == page) {
        if footprints(row) != 0 {
            ensure!(
                row.access != "Wo" && row.read_effects.iter().all(|effect| *effect == "None"),
                "passive compliance read conflicts with {} at {page_id}:{byte}",
                row.name
            );
        }
    }
    Ok(ComplianceByte {
        address,
        page,
        byte,
    })
}

fn compile_compliance(
    table: &ComplianceTable,
    source: &ComplianceSource,
    rows: &[DerivedRow],
    enums: &[EnumSchema],
    rev: Rev,
) -> anyhow::Result<ResolvedComplianceSource> {
    let encoded = source.enum_ref.is_some();
    ensure!(
        encoded == source.bits.is_empty(),
        "expected exactly one of bits or enum_ref"
    );
    let test = |test: &ComplianceTest| -> anyhow::Result<ResolvedComplianceTest> {
        ensure!(test.equals & !test.mask == 0, "selector value outside mask");
        Ok(ResolvedComplianceTest {
            at: compliance_byte(
                rows,
                test.page.as_deref().unwrap_or(&table.page),
                test.byte,
                test.mask,
                rev,
            )?,
            mask: test.mask,
            equals: test.equals,
        })
    };
    let qualifier = source.qualifier.as_ref().map(test).transpose()?;
    let mut mask = if encoded { u8::MAX } else { 0 };
    for (&bit, name) in &source.bits {
        ensure!(bit < 8, "invalid wire bit {bit}");
        mask |= 1 << bit;
        match name {
            ComplianceName::Plain(name) => {
                ensure!(!name.trim().is_empty(), "empty compliance name")
            }
            ComplianceName::Qualified(names) => {
                let qualifier = qualifier
                    .as_ref()
                    .context("qualified compliance name needs a qualifier")?;
                ensure!(
                    qualifier.equals == 0
                        && !names.is_empty()
                        && names.iter().all(
                            |(raw, name)| raw & !qualifier.mask == 0 && !name.trim().is_empty()
                        ),
                    "invalid qualifier name or code"
                );
            }
        }
    }
    let names = if let Some(id) = &source.enum_ref {
        ensure!(
            rows.iter().any(|row| row.page_id == table.page
                && row.offset == u16::from(source.byte)
                && row.len == 1
                && row.bit_width == 8
                && row.instances.is_none()
                && row.enum_ref.as_ref() == Some(id)
                && span_covers(row.since, row.until, rev)),
            "missing one-byte catalog enumeration {id}"
        );
        let schema = enums
            .iter()
            .find(|schema| &schema.id == id)
            .with_context(|| format!("unknown compliance enumeration {id}"))?;
        schema
            .entries
            .iter()
            .filter_map(|entry| {
                let code = u8::try_from(entry.value.as_single()?).ok()?;
                if code == 0
                    || !entry_applies(entry, Some(rev))
                    || entry.name.starts_with("reserved")
                {
                    return None;
                }
                Some((code, entry.description.clone()?))
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(ResolvedComplianceSource {
        at: compliance_byte(rows, &table.page, source.byte, mask, rev)?,
        namespace: table.namespace.clone(),
        bits: source.bits.clone(),
        names,
        when: source.when.iter().map(test).collect::<Result<_, _>>()?,
        direct_when: source.direct_when.as_ref().map(test).transpose()?,
        qualifier,
    })
}
