//! Schema-derived CMIS VDM observable-type storage classification and Tx-bias
//! scaling metadata (`ir::cmis_scaling`).
//!
//! Pure IR planner (zero disk I/O): extracts the VDM X16 sample storage class
//! (`i16`, `f16`, `u16`) directly from `CmisPage24hVdmSamples1To64` (cross-checked
//! against Pages 25h-27h when present) and validates the 2-bit
//! `tx_bias_current_scaling_factor` multiplier table against
//! `CmisPage01hAdvertising` and `CmisPage11hLaneStatus`.

use anyhow::{bail, Result};

use crate::ir::field_meta::{VariantCase, VariantWhen};
use crate::ir::pages::{FieldEncoding, PageSchema};

/// Storage representation of a CMIS VDM 16-bit sample register (Pages 24h-27h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VdmStorage {
    U16,
    I16,
    F16,
}

impl VdmStorage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::U16 => "u16",
            Self::I16 => "i16",
            Self::F16 => "f16",
        }
    }

    pub const fn c_enum_variant(self) -> &'static str {
        match self {
            Self::U16 => "OPENXCVR_CMIS_VDM_STORAGE_U16",
            Self::I16 => "OPENXCVR_CMIS_VDM_STORAGE_I16",
            Self::F16 => "OPENXCVR_CMIS_VDM_STORAGE_F16",
        }
    }

    fn from_wire_type(wire: &str) -> Result<Self> {
        match wire {
            "u16be" => Ok(Self::U16),
            "i16be" => Ok(Self::I16),
            "f16be" => Ok(Self::F16),
            other => bail!("unsupported VDM sample variant wire type {other:?}"),
        }
    }
}

/// Consolidated schema-derived CMIS VDM storage and Tx-bias scaling plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmisScalingPlan {
    /// Coalesced non-default (`I16` / `F16`) inclusive byte ranges in ascending
    /// order; every other `0x00..=0xFF` observable type has storage `U16`.
    pub vdm_non_u16_ranges: Vec<(u8, u8, VdmStorage)>,
    /// Valid `(code, multiplier)` pairs for `TxBiasCurrentScalingFactor`
    /// (`0 => 1`, `1 => 2`, `2 => 4`; reserved `3` maps to absent/invalid).
    pub tx_bias_multipliers: Vec<(u8, u8)>,
    /// Base laser-bias increment in microamperes (`2` uA -> `0.002` mA).
    pub tx_bias_base_ua: u32,
}

impl CmisScalingPlan {
    pub fn resolve_vdm_storage(&self, observable_type: u8) -> VdmStorage {
        for &(lo, hi, storage) in &self.vdm_non_u16_ranges {
            if observable_type >= lo && observable_type <= hi {
                return storage;
            }
        }
        VdmStorage::U16
    }

    pub fn resolve_tx_bias_multiplier(&self, code: u8) -> Option<u8> {
        self.tx_bias_multipliers
            .iter()
            .find_map(|&(k, mult)| (k == code).then_some(mult))
    }
}

const VDM_SAMPLE_PAGES: &[&str] = &[
    "CmisPage24hVdmSamples1To64",
    "CmisPage25hVdmSamples65To128",
    "CmisPage26hVdmSamples129To192",
    "CmisPage27hVdmSamples193To256",
];

fn extract_vdm_table(page_id: &str, cases: &[VariantCase]) -> Result<[VdmStorage; 256]> {
    let mut table: [Option<VdmStorage>; 256] = [None; 256];
    for case in cases {
        let storage =
            VdmStorage::from_wire_type(case.ty.as_deref().ok_or_else(|| {
                anyhow::anyhow!("{page_id}.vdm_sample variant case missing type")
            })?)?;
        let (lo, hi) = match case.when.as_ref() {
            Some(VariantWhen::Value { value, .. }) | Some(VariantWhen::Bare(value)) => {
                let b = value.parse_u8().map_err(|e| {
                    anyhow::anyhow!("{page_id}.vdm_sample variant value invalid: {e}")
                })?;
                (b, b)
            }
            Some(VariantWhen::Range { bounds, .. }) if bounds.len() == 2 => {
                let lo = bounds[0].parse_u8().map_err(|e| {
                    anyhow::anyhow!("{page_id}.vdm_sample variant range start invalid: {e}")
                })?;
                let hi = bounds[1].parse_u8().map_err(|e| {
                    anyhow::anyhow!("{page_id}.vdm_sample variant range end invalid: {e}")
                })?;
                if lo > hi {
                    bail!("{page_id}.vdm_sample variant range [{lo:#04x}, {hi:#04x}] inverted");
                }
                (lo, hi)
            }
            other => {
                bail!("{page_id}.vdm_sample unsupported variant when clause: {other:?}");
            }
        };
        for code in lo..=hi {
            if let Some(prev) = table[usize::from(code)] {
                bail!(
                    "{page_id}.vdm_sample duplicate observable_type {code:#04x}: {prev:?} vs {storage:?}"
                );
            }
            table[usize::from(code)] = Some(storage);
        }
    }
    let mut resolved = [VdmStorage::U16; 256];
    for (idx, slot) in table.into_iter().enumerate() {
        resolved[idx] = slot.ok_or_else(|| {
            anyhow::anyhow!("{page_id}.vdm_sample missing coverage for observable_type {idx:#04x}")
        })?;
    }
    Ok(resolved)
}

fn coalesce_non_u16(table: &[VdmStorage; 256]) -> Vec<(u8, u8, VdmStorage)> {
    let mut out: Vec<(u8, u8, VdmStorage)> = Vec::new();
    for (idx, &storage) in table.iter().enumerate() {
        if storage == VdmStorage::U16 {
            continue;
        }
        let code = idx as u8;
        if let Some(last) = out.last_mut() {
            if last.2 == storage && last.1.checked_add(1) == Some(code) {
                last.1 = code;
                continue;
            }
        }
        out.push((code, code, storage));
    }
    out
}

struct TxBiasScaling {
    multipliers: Vec<(u8, u8)>,
    base_ua: u32,
}

fn extract_tx_bias_scaling(pages: &[PageSchema]) -> Result<Option<TxBiasScaling>> {
    let Some(page01) = pages.iter().find(|p| p.id == "CmisPage01hAdvertising") else {
        return Ok(None);
    };
    let Some(page11) = pages.iter().find(|p| p.id == "CmisPage11hLaneStatus") else {
        return Ok(None);
    };
    let scale_field = page01
        .fields
        .iter()
        .find(|f| f.name == "tx_bias_current_scaling_factor")
        .ok_or_else(|| {
            anyhow::anyhow!("CmisPage01hAdvertising missing field tx_bias_current_scaling_factor")
        })?;
    let width = scale_field.bit_width.unwrap_or(0);
    if width != 2 {
        bail!(
            "CmisPage01hAdvertising.tx_bias_current_scaling_factor expected 2-bit width, got {width}"
        );
    }
    let bias_field = page11
        .fields
        .iter()
        .find(|f| f.name == "laser_bias_tx")
        .ok_or_else(|| anyhow::anyhow!("CmisPage11hLaneStatus missing field laser_bias_tx"))?;
    let lsb_units = match bias_field.encoding.as_ref() {
        Some(FieldEncoding::Structured(enc)) => enc.lsb_units.as_deref().unwrap_or(""),
        _ => "",
    };
    if !lsb_units.contains("2 uA") || !lsb_units.contains("TxBiasCurrentScalingFactor") {
        bail!(
            "CmisPage11hLaneStatus.laser_bias_tx unexpected lsb_units {lsb_units:?}; expected '2 uA ... TxBiasCurrentScalingFactor'"
        );
    }
    // Verify unified binding upper bound matches CMIS Table 8-52 (codes 0..=2 valid, 3 reserved).
    let max_valid_code: u8 = bias_field
        .provides
        .as_ref()
        .and_then(|provides| {
            provides.bindings().find_map(|(_, mapping)| {
                let pw = mapping?.present_when.as_ref()?;
                let text = format!("{pw:?}");
                text.split("tx_bias_current_scaling_factor <= ")
                    .nth(1)
                    .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
                    .and_then(|num| num.parse::<u8>().ok())
            })
        })
        .unwrap_or(2);
    if max_valid_code >= (1u8 << width) {
        bail!(
            "tx_bias_current_scaling_factor max valid code {max_valid_code} exceeds {width}-bit domain"
        );
    }
    let multipliers: Vec<(u8, u8)> = (0..=max_valid_code).map(|c| (c, 1u8 << c)).collect();
    Ok(Some(TxBiasScaling {
        multipliers,
        base_ua: 2,
    }))
}

/// Derive a [`CmisScalingPlan`] from loaded page schemas.
///
/// Returns `Ok(None)` when the loaded spec is not full CMIS (e.g. SFF-8636,
/// SFF-8472, CMIS-LT, or synthetic test fixtures without VDM + Page 01h/11h).
pub fn plan_from_schemas(pages: &[PageSchema]) -> Result<Option<CmisScalingPlan>> {
    let mut vdm_tables: Vec<(&str, [VdmStorage; 256])> = Vec::new();
    for page in pages {
        if !VDM_SAMPLE_PAGES.contains(&page.id.as_str()) {
            continue;
        }
        let field = page
            .fields
            .iter()
            .find(|f| f.name == "vdm_sample")
            .ok_or_else(|| anyhow::anyhow!("{} missing vdm_sample field", page.id))?;
        let Some(cases) = field.variants.as_ref().and_then(|v| v.sequence_cases()) else {
            // Pages 25h-27h inherit or omit variants if only 24h carries the full table.
            continue;
        };
        vdm_tables.push((page.id.as_str(), extract_vdm_table(&page.id, cases)?));
    }

    let Some((first_page, first_table)) = vdm_tables.first() else {
        return Ok(None);
    };
    for (page_id, table) in &vdm_tables[1..] {
        if table != first_table {
            bail!("{page_id}.vdm_sample variant storage table disagrees with {first_page}");
        }
    }

    let Some(tx_bias) = extract_tx_bias_scaling(pages)? else {
        return Ok(None);
    };

    Ok(Some(CmisScalingPlan {
        vdm_non_u16_ranges: coalesce_non_u16(first_table),
        tx_bias_multipliers: tx_bias.multipliers,
        tx_bias_base_ua: tx_bias.base_ua,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser;
    use std::path::Path;

    #[test]
    fn derives_cmis_vdm_and_tx_bias_plan_from_repo_schemas() {
        let schemas_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
        let page_paths =
            parser::index::IndexLoader::collect_page_schemas(&schemas_dir, Some("cmis")).unwrap();
        let pages: Vec<PageSchema> = page_paths
            .iter()
            .map(|p| parser::pages::load_page_schema(p).unwrap())
            .collect();
        let plan = plan_from_schemas(&pages)
            .unwrap()
            .expect("CMIS schema yields CmisScalingPlan");
        assert_eq!(
            plan.vdm_non_u16_ranges,
            vec![
                (0x02, 0x04, VdmStorage::I16),
                (0x09, 0x1A, VdmStorage::F16),
                (0x54, 0x54, VdmStorage::I16),
            ]
        );
        assert_eq!(plan.resolve_vdm_storage(0x00), VdmStorage::U16);
        assert_eq!(plan.resolve_vdm_storage(0x03), VdmStorage::I16);
        assert_eq!(plan.resolve_vdm_storage(0x10), VdmStorage::F16);
        assert_eq!(plan.resolve_vdm_storage(0x54), VdmStorage::I16);
        assert_eq!(plan.resolve_vdm_storage(0xFF), VdmStorage::U16);
        assert_eq!(plan.tx_bias_multipliers, vec![(0, 1), (1, 2), (2, 4)]);
        assert_eq!(plan.tx_bias_base_ua, 2);
        assert_eq!(plan.resolve_tx_bias_multiplier(0), Some(1));
        assert_eq!(plan.resolve_tx_bias_multiplier(1), Some(2));
        assert_eq!(plan.resolve_tx_bias_multiplier(2), Some(4));
        assert_eq!(plan.resolve_tx_bias_multiplier(3), None);
    }
}
