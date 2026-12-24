//! Shared schema lowering for field and page catalogs.
//!
//! Revision spans: for each field and each family revision the effective
//! field is resolved with `ir::version::resolve_field_for_rev`, then
//! consecutive revisions with the same emitted metadata collapse into
//! one row bounded by `since`/`until` (`since` inclusive, `until`
//! exclusive). A rename therefore resolves as a plain name lookup.
use std::collections::BTreeMap;

use crate::expr::compute;
pub use crate::ir::catalog::{
    catalog_info_from_pages, spec_family, CatalogPageInfo, SpecFamily, SPEC_FAMILIES,
};
use crate::ir::catalog::{page_locations, PageLocation};
use crate::ir::field_meta::{FieldEncoding, FieldVariants, VariantWhen};
use crate::ir::pages::{
    Access, ChangeSourceMetadata, FieldType, PageField, PageSchema, ReadEffectMetadata,
    ReservedInstanceRange,
};
pub use crate::ir::presence::{EmittedLoc, EmittedPresence};
pub use crate::ir::unified::EmittedBindingLsb;
use crate::ir::version::{applicable_revs, resolve_field_for_rev, Rev};

// ─── lsb_units parsing ───────────────────────────────────────────────────────

/// (numerator, denominator) of a decimal or `a/b` literal.
fn parse_number(token: &str) -> Option<(u64, u64)> {
    if let Some((a, b)) = token.split_once('/') {
        let a: u64 = a.parse().ok()?;
        let b: u64 = b.parse().ok()?;
        if b == 0 {
            return None;
        }
        return Some((a, b));
    }
    if let Some((int_part, frac)) = token.split_once('.') {
        let int: u64 = if int_part.is_empty() {
            0
        } else {
            int_part.parse().ok()?
        };
        let frac_digits = frac.len() as u32;
        let frac: u64 = if frac.is_empty() {
            0
        } else {
            frac.parse().ok()?
        };
        let den = 10u64.checked_pow(frac_digits)?;
        return Some((int * den + frac, den));
    }
    let value: u64 = token.parse().ok()?;
    Some((value, 1))
}

fn reduce(num: u64, den: u64) -> (u64, u64) {
    match gcd(num, den) {
        0 => (num, den),
        gcd => (num / gcd, den / gcd),
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// A unit token and its SI-prefix factor, matched as a prefix of the text
/// following the numeric part of `lsb_units`.
fn unit_prefix(rest: &str) -> Option<(&'static str, u64, u64, usize)> {
    const TABLE: &[(&str, &str, u64, u64)] = &[
        ("degC", "Celsius", 1, 1),
        ("deg C", "Celsius", 1, 1),
        ("dBm", "DecibelMilliwatt", 1, 1),
        ("dB", "Decibel", 1, 1),
        ("GHz", "Hertz", 1_000_000_000, 1),
        ("MHz", "Hertz", 1_000_000, 1),
        ("kHz", "Hertz", 1_000, 1),
        ("Hz", "Hertz", 1, 1),
        ("uV", "Volt", 1, 1_000_000),
        ("mV", "Volt", 1, 1_000),
        ("V", "Volt", 1, 1),
        ("uW", "Watt", 1, 1_000_000),
        ("mW", "Watt", 1, 1_000),
        ("W", "Watt", 1, 1),
        ("uA", "Ampere", 1, 1_000_000),
        ("mA", "Ampere", 1, 1_000),
        ("A", "Ampere", 1, 1),
        ("nm", "Meter", 1, 1_000_000_000),
        ("km", "Meter", 1_000, 1),
        ("mm", "Meter", 1, 1_000),
        ("ms", "Second", 1, 1_000),
        ("ns", "Second", 1, 1_000_000_000),
        ("m", "Meter", 1, 1),
        ("s", "Second", 1, 1),
        ("MBd", "Baud", 1_000_000, 1),
        ("kBd", "Baud", 1_000, 1),
        ("Bd", "Baud", 1, 1),
    ];
    TABLE
        .iter()
        .find(|entry| rest.starts_with(entry.0))
        .map(|entry| (entry.1, entry.2, entry.3, entry.0.len()))
}

/// Parse an `lsb_units` declaration for the raw catalog's 32-bit representation.
pub(crate) fn parse_lsb(text: &str) -> Result<(u32, u32, &'static str, Option<String>), String> {
    let (num, den, unit, note) = parse_lsb_wide(text)?;
    let num = u32::try_from(num).map_err(|_| format!("lsb numerator overflow in {text:?}"))?;
    let den = u32::try_from(den).map_err(|_| format!("lsb denominator overflow in {text:?}"))?;
    Ok((num, den, unit, note))
}

/// Parse an exact SI rational before narrowing to the receiving format.
/// Everything after the unit token is retained as the caveat note.
pub(crate) fn parse_lsb_wide(
    text: &str,
) -> Result<(u64, u64, &'static str, Option<String>), String> {
    let text = text.trim();
    let (number, rest) = match text.split_once(char::is_whitespace) {
        Some((head, tail)) => match parse_number(head) {
            Some(number) => (number, tail.trim_start()),
            // No numeric prefix: the value is a raw count; the whole text is
            // the caveat (for example "repetitions (0=stop, 7=continuous)").
            None => return Ok((1, 1, "Count", Some(text.to_string()))),
        },
        None => match parse_number(text) {
            Some(number) => (number, ""),
            None => return Ok((1, 1, "Count", Some(text.to_string()))),
        },
    };
    let Some((unit, prefix_num, prefix_den, token_len)) = unit_prefix(rest) else {
        return Err(format!("unknown unit in lsb_units {text:?}"));
    };
    let trailing = rest[token_len..].trim();
    let note_len = (!trailing.is_empty()).then(|| trailing.to_string());
    let num = number
        .0
        .checked_mul(prefix_num)
        .ok_or_else(|| format!("lsb numerator overflow in {text:?}"))?;
    let den = number
        .1
        .checked_mul(prefix_den)
        .ok_or_else(|| format!("lsb denominator overflow in {text:?}"))?;
    let (num, den) = reduce(num, den);
    Ok((num, den, unit, note_len))
}

// ─── scaling model shared by both emitters ──────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedScaled {
    pub signed: bool,
    pub num: u32,
    pub den: u32,
    pub unit: &'static str,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EmittedScaling {
    None,
    Scaled(EmittedScaled),
    Linear {
        internal: EmittedScaled,
        slope: EmittedLoc,
        offset: EmittedLoc,
    },
    Polynomial {
        internal: EmittedScaled,
        coefficients: [EmittedLoc; 5],
    },
    Other {
        kind: String,
    },
    /// An F16-scaled row (CMIS/SFF-8636 F16 decimal diagnostic values):
    /// the unit comes from the schema's `unit:` through the closed f16
    /// table, never from `encoding:`, field names or tags. The value is
    /// the `Unit` variant name.
    F16 {
        unit: &'static str,
    },
}

fn scaled_from_encoding(encoding: &FieldEncoding) -> Result<EmittedScaled, String> {
    let structured = encoding
        .as_structured()
        .ok_or_else(|| format!("encoding must be a mapping: {encoding:?}"))?;
    let kind = structured
        .kind
        .as_deref()
        .ok_or_else(|| format!("encoding without kind: {encoding:?}"))?;
    if kind != "scaled_signed" && kind != "scaled_unsigned" {
        return Err(format!("expected scaled encoding, got {kind:?}"));
    }
    let lsb_units = encoding
        .lsb_units_str()
        .ok_or_else(|| format!("scaled encoding without lsb_units: {encoding:?}"))?;
    let (num, den, unit, note) = parse_lsb(lsb_units)?;
    Ok(EmittedScaled {
        signed: kind == "scaled_signed",
        num,
        den,
        unit,
        note,
    })
}

/// Derive the scaling of an f16be field without `variants` (Stage 2 D2):
/// the unit is schema-owned — `unit:` from the closed table below. An
/// `encoding:` alongside f16be, a missing unit, or a unit outside the
/// table is a generation error naming the field and the accepted units;
/// nothing is inferred from field names, tags or the kind alone.
fn f16_scaling(field: &PageField) -> Result<EmittedScaling, String> {
    if field.encoding.is_some() {
        return Err(format!(
            "field {}: f16be takes its unit from `unit:`, not `encoding:`",
            field.name
        ));
    }
    let Some(unit) = field.unit.as_deref() else {
        return Err(format!(
            "field {}: f16be requires a `unit:` from the closed table (accepted: \"ratio\")",
            field.name
        ));
    };
    let unit = match unit {
        "ratio" => "Ratio",
        other => {
            return Err(format!(
                "field {}: f16be unit {other:?} is not in the closed table (accepted: \"ratio\")",
                field.name
            ))
        }
    };
    Ok(EmittedScaling::F16 { unit })
}

/// Resolve a field reference like `external_calibration_linear_term[4]`
/// within one page schema to a byte location.
fn resolve_field_ref(page: &PageLocation, reference: &str) -> Result<EmittedLoc, String> {
    let (name, instance) = match reference.strip_suffix(']') {
        Some(head) => {
            let (name, index) = head
                .rsplit_once('[')
                .ok_or_else(|| format!("malformed field reference {reference:?}"))?;
            let index: i64 = index
                .parse()
                .map_err(|_| format!("malformed instance in {reference:?}"))?;
            (name, Some(index))
        }
        None => (reference, None),
    };
    let field = page
        .schema
        .fields
        .iter()
        .find(|f| f.name == name)
        .ok_or_else(|| format!("unknown field reference {reference:?}"))?;
    let offset = field.resolve_offset(instance)?;
    let len = u16::try_from(field.size_bytes.unwrap_or(1)).unwrap_or(u16::MAX);
    Ok(EmittedLoc {
        address: page.address,
        page: page.page,
        offset: u16::try_from(offset).map_err(|_| format!("offset overflow in {reference:?}"))?,
        len,
    })
}

/// Full variant resolution needs the discriminator's page location, which
/// `variant_plan` defers. This struct carries the unresolved path for the
/// driver-level lookup.
pub(crate) struct VariantPlan<'a> {
    pub discriminator_path: &'a str,
    pub internal: Option<&'a FieldEncoding>,
    pub external: Option<&'a FieldEncoding>,
}

pub(crate) fn variant_plan(variants: &FieldVariants) -> Result<VariantPlan<'_>, String> {
    let discriminator_path = variants
        .discriminator_field()
        .ok_or_else(|| format!("variants without discriminator.field: {variants:?}"))?;
    let cases = variants
        .sequence_cases()
        .ok_or_else(|| format!("variants without cases: {variants:?}"))?;
    let mut internal = None;
    let mut external = None;
    for case in cases {
        if case.non_mapping {
            return Err(format!("variant case must be a mapping: {case:?}"));
        }
        let Some(VariantWhen::Value { value, .. }) = &case.when else {
            return Err(format!("variant case without when.value: {case:?}"));
        };
        match value.as_bool() {
            Some(false) => internal = case.encoding.as_ref(),
            Some(true) => external = case.encoding.as_ref(),
            None => return Err(format!("variant when.value must be boolean: {case:?}")),
        }
    }
    Ok(VariantPlan {
        discriminator_path,
        internal,
        external,
    })
}

// ─── row derivation ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct DerivedRow {
    pub name: String,
    pub display_name: Option<String>,
    pub page_id: String,
    pub page_label: String,
    pub address: u8,
    pub page: u8,
    pub banked: bool,
    pub offset: u16,
    pub len: u16,
    pub bit_offset: u8,
    pub bit_width: u16,
    pub kind: &'static str,
    pub enum_ref: Option<String>,
    pub scaling: EmittedScaling,
    pub access: &'static str,
    pub read_effects: Vec<&'static str>,
    pub change_source: Option<&'static str>,
    pub instances: Option<EmittedInstances>,
    pub reserved_instances: Option<ReservedInstanceRange>,
    pub since: Option<Rev>,
    pub until: Option<Rev>,
    pub renamed_from: Option<(String, String)>,
    pub aliased_to: Vec<(String, String)>,
    pub tags: Vec<String>,
    pub category: Option<String>,
    pub unit: Option<String>,
    pub discriminator: Option<(String, EmittedLoc, u8)>,
    /// Field-level presence, classified from `present_when` (B1).
    pub presence: EmittedPresence,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmittedInstances {
    pub index: String,
    pub first: i64,
    pub last: i64,
    pub offsets: Vec<i64>,
    pub bit_offsets: Vec<i64>,
}

fn access_kind(access: Option<Access>) -> &'static str {
    match access {
        Some(Access::Ro) | None => "Ro",
        Some(Access::Rw) => "Rw",
        Some(Access::Rww) => "Rww",
        Some(Access::Wo) => "Wo",
        Some(Access::WoSc) => "WoSc",
        Some(Access::RoCor) => "RoCor",
        Some(Access::Unknown) => "Unknown",
    }
}

fn read_effect_kind(effect: ReadEffectMetadata) -> &'static str {
    match effect {
        ReadEffectMetadata::None => "None",
        ReadEffectMetadata::ClearOnRead => "ClearOnRead",
        ReadEffectMetadata::AcknowledgeStartupInterrupt => "AcknowledgeStartupInterrupt",
        ReadEffectMetadata::Unknown => "Unknown",
        ReadEffectMetadata::WriteOnly => "WriteOnly",
    }
}

/// Model the SFF-8472 calibration-variant shape: a boolean
/// discriminator bit elsewhere in the map selecting between a scaled
/// internal encoding and an external-calibration encoding (linear
/// slope/offset or a degree-4 polynomial). Returns `Ok(None)` for any other
/// variant shape, which the caller catalogs as an undecodable union.
/// A modeled calibration variant: the scaling plus its discriminator bit
/// (field path, byte location, bit index).
pub(crate) type ModeledVariants = (EmittedScaling, Option<(String, EmittedLoc, u8)>);

fn calibration_variants(
    page: &PageLocation,
    field: &PageField,
    variants: &FieldVariants,
    pages: &[PageLocation],
) -> Result<Option<ModeledVariants>, String> {
    let plan = match variant_plan(variants) {
        Ok(plan) => plan,
        Err(_) => return Ok(None),
    };
    let (disc_page, disc_field) = match plan.discriminator_path.split_once('.') {
        Some(parts) => parts,
        None => return Ok(None),
    };
    let Some(internal_encoding) = plan.internal else {
        return Ok(None);
    };
    let internal = match scaled_from_encoding(internal_encoding) {
        Ok(internal) => internal,
        Err(_) => return Ok(None),
    };
    let Some(external_encoding) = plan.external else {
        return Ok(None);
    };
    let Some(external_map) = external_encoding.as_structured() else {
        return Ok(None);
    };
    if external_map.kind.as_deref() != Some("external_calibration") {
        return Ok(None);
    }
    // Resolve the discriminator bit: a single-bit field in another page.
    let disc_page = match pages.iter().find(|p| p.schema.id == disc_page) {
        Some(page) => page,
        None => return Ok(None),
    };
    let disc_field = match disc_page
        .schema
        .fields
        .iter()
        .find(|f| f.name == disc_field)
    {
        Some(field) => field,
        None => return Ok(None),
    };
    let Some(bit) = disc_field.bit_offset else {
        return Ok(None);
    };
    let Some(offset) = disc_field.offset else {
        return Ok(None);
    };
    let disc_loc = EmittedLoc {
        address: disc_page.address,
        page: disc_page.page,
        offset: match u16::try_from(offset) {
            Ok(offset) => offset,
            Err(_) => return Err(format!("discriminator offset overflow for {}", field.name)),
        },
        len: 1,
    };
    let scaling =
        if external_map.formula.as_deref() == Some("poly4") {
            let coefficients = match &external_map.coefficients {
                Some(Ok(refs)) => refs,
                Some(Err(reason)) => return Err(format!("field {}: {reason}", field.name)),
                None => return Err(format!("field {}: poly4 without coefficients", field.name)),
            };
            if coefficients.len() != 5 {
                return Err(format!(
                    "field {}: poly4 needs exactly 5 coefficients",
                    field.name
                ));
            }
            let mut locs = Vec::with_capacity(5);
            for reference in coefficients {
                locs.push(
                    resolve_field_ref(page, reference)
                        .map_err(|e| format!("field {}: {}", field.name, e))?,
                );
            }
            EmittedScaling::Polynomial {
                internal,
                coefficients: [locs[0], locs[1], locs[2], locs[3], locs[4]],
            }
        } else {
            let slope = external_map.slope_field.as_deref().ok_or_else(|| {
                format!("field {}: external case without slope_field", field.name)
            })?;
            let offset = external_map.offset_field.as_deref().ok_or_else(|| {
                format!("field {}: external case without offset_field", field.name)
            })?;
            EmittedScaling::Linear {
                internal,
                slope: resolve_field_ref(page, slope)
                    .map_err(|e| format!("field {}: {}", field.name, e))?,
                offset: resolve_field_ref(page, offset)
                    .map_err(|e| format!("field {}: {}", field.name, e))?,
            }
        };
    Ok(Some((
        scaling,
        Some((plan.discriminator_path.to_string(), disc_loc, bit as u8)),
    )))
}

/// Derive every revision-span row of one field.
pub(crate) fn derive_field_rows(
    page: &PageLocation,
    field: &PageField,
    family: &SpecFamily,
    pages: &[PageLocation],
    classified: &BTreeMap<(String, String), EmittedPresence>,
) -> Result<Vec<DerivedRow>, String> {
    let presence = classified
        .get(&(page.schema.id.clone(), field.name.clone()))
        .cloned()
        .unwrap_or(EmittedPresence::Unconditional);
    if family.single_rev() {
        return Ok(vec![derive_row(page, field, pages, &presence)?]);
    }
    let revisions = family.rev_domain();
    let applicable = applicable_revs(field, revisions);
    let mut rows: Vec<DerivedRow> = Vec::new();
    for (index, &rev) in revisions.iter().enumerate() {
        if !applicable.contains(&rev) {
            continue;
        }
        check_span_prerequisite(&page.schema.id, field, &presence, rev)?;
        let resolved = resolve_field_for_rev(field, rev);
        let mut row = derive_row(page, &resolved, pages, &presence)?;
        // Compare all emitted metadata before adding span boundaries. Equal
        // names alone cannot coalesce different permissions/effects/types.
        let since = (index != 0).then_some(rev);
        let until = revisions.get(index + 1).copied();
        if let Some(last) = rows.last_mut() {
            let mut unbounded = last.clone();
            unbounded.since = None;
            unbounded.until = None;
            if last.until == Some(rev) && unbounded == row {
                last.until = until;
                continue;
            }
        }
        row.since = since;
        row.until = until;
        rows.push(row);
    }
    Ok(rows)
}

/// Derive one fully resolved field, shared by Rust and C catalogs.
fn derive_row(
    page: &PageLocation,
    field: &PageField,
    pages: &[PageLocation],
    presence: &EmittedPresence,
) -> Result<DerivedRow, String> {
    // Instances.
    let instances = field
        .instances
        .as_ref()
        .map(|inst| {
            let count = (inst.end - inst.start + 1) as usize;
            let mut offsets = Vec::with_capacity(count);
            let mut bit_offsets = Vec::with_capacity(count);
            for index in inst.start..=inst.end {
                offsets.push(field.resolve_offset(Some(index))?);
                let bit = match &field.bit_offset_expr {
                    Some(expr) => compute(expr, &inst.index, index)?,
                    None => i64::from(field.bit_offset.unwrap_or(0)),
                };
                bit_offsets.push(bit);
            }
            Ok::<_, String>(EmittedInstances {
                index: inst.index.clone(),
                first: inst.start,
                last: inst.end,
                offsets,
                bit_offsets,
            })
        })
        .transpose()?;

    // Scaling (with variants resolved against the whole schema set).
    let (scaling, discriminator) = match &field.variants {
        None => {
            let scaling = if field.ty == FieldType::F16Be {
                f16_scaling(field)?
            } else {
                match &field.encoding {
                    None => EmittedScaling::None,
                    Some(FieldEncoding::Plain(kind)) => {
                        EmittedScaling::Other { kind: kind.clone() }
                    }
                    Some(enc @ FieldEncoding::Structured(structured)) => {
                        match structured.kind.as_deref() {
                            // A kindless encoding mapping (for example
                            // `valid_range`) declares constraints, not
                            // scaling: the raw code is the value, like the
                            // page decoders.
                            None => EmittedScaling::None,
                            Some("scaled_signed" | "scaled_unsigned") => {
                                EmittedScaling::Scaled(scaled_from_encoding(enc)?)
                            }
                            Some(kind) => EmittedScaling::Other {
                                kind: kind.to_string(),
                            },
                        }
                    }
                }
            };
            (scaling, None)
        }
        Some(variants) => {
            // Only the SFF-8472 calibration-variant shape (boolean
            // discriminator, scaled internal case, external_calibration
            // external case) is modeled; every other variant shape (numeric
            // polymorphic dispatch, bitmap unions) is cataloged as an
            // undecodable union instead of a fabricated scaling.
            match calibration_variants(page, field, variants, pages) {
                Ok(Some(resolved)) => resolved,
                Ok(None) => (
                    EmittedScaling::Other {
                        kind: "variants".to_string(),
                    },
                    None,
                ),
                Err(e) => return Err(e),
            }
        }
    };

    let read_effects: Vec<&'static str> = field
        .read_effects()
        .into_iter()
        .map(read_effect_kind)
        .collect();
    let change_source = field.change_source().map(|source| match source {
        ChangeSourceMetadata::Static => "Static",
        ChangeSourceMetadata::Dynamic => "Dynamic",
        ChangeSourceMetadata::Unknown => "Unknown",
    });
    let renamed_from = field
        .renamed_from
        .as_ref()
        .map(|r| (r.rev.as_str().to_string(), r.old_name.clone()));
    let aliased_to: Vec<(String, String)> = field
        .aliased_to
        .as_ref()
        .map(|aliases| {
            aliases
                .iter()
                .map(|a| (a.rev.as_str().to_string(), a.new_name.clone()))
                .collect()
        })
        .unwrap_or_default();
    let base_offset = field
        .resolve_offset(field.instances.as_ref().map(|instances| instances.start))
        .map_err(|e| format!("field {}: {}", field.name, e))?;
    let base_bit_offset = match &field.bit_offset_expr {
        Some(expr) => {
            let var = field
                .instances
                .as_ref()
                .map(|i| i.index.as_str())
                .unwrap_or("");
            compute(
                expr,
                var,
                field.instances.as_ref().map(|i| i.start).unwrap_or(0),
            )
            .map_err(|e| format!("field {}: {}", field.name, e))?
        }
        None => i64::from(field.bit_offset.unwrap_or(0)),
    };
    let len = u16::try_from(field.size_bytes.unwrap_or(1)).unwrap_or(u16::MAX);

    let checked_offset =
        u16::try_from(base_offset).map_err(|_| format!("field {}: offset overflow", field.name))?;
    let checked_bit_offset = u8::try_from(base_bit_offset.max(0))
        .map_err(|_| format!("field {}: bit offset overflow", field.name))?;
    let checked_bit_width = u16::try_from(field.effective_bit_width())
        .map_err(|_| format!("field {}: bit width overflow", field.name))?;

    Ok(DerivedRow {
        name: field.name.clone(),
        display_name: field.display_name.clone(),
        page_id: page.schema.id.clone(),
        page_label: page.schema.page_address.clone(),
        address: page.address,
        page: page.page,
        banked: page.banked,
        offset: checked_offset,
        len,
        bit_offset: checked_bit_offset,
        bit_width: checked_bit_width,
        kind: field.ty.catalog_kind_name(),
        enum_ref: field.enum_ref.clone(),
        scaling,
        access: access_kind(field.access),
        read_effects,
        change_source,
        instances,
        reserved_instances: field.reserved_instance_range()?,
        since: None,
        until: None,
        renamed_from,
        aliased_to,
        tags: field.tags.clone(),
        category: field.field_category.clone(),
        unit: field.unit.clone(),
        discriminator,
        presence: presence.clone(),
    })
}

/// One revision-span prerequisite check: at `rev`, an Equals prerequisite
/// must be applicable, and a content-multiplexed one must carry a settling
/// bound. Failing either is a generation error naming the field, reference
/// and revision. Single-revision families never call this (their span model
/// has one revision and classification already resolved the reference).
pub(crate) fn check_span_prerequisite(
    page_id: &str,
    field: &PageField,
    presence: &EmittedPresence,
    rev: Rev,
) -> Result<(), String> {
    let equals = match presence {
        EmittedPresence::All(parts) | EmittedPresence::Any(parts) => {
            for p in parts {
                check_span_prerequisite(page_id, field, p, rev)?;
            }
            return Ok(());
        }
        EmittedPresence::Equals(e)
        | EmittedPresence::Compare {
            prerequisite: e, ..
        } => e,
        _ => return Ok(()),
    };
    if !equals.applicable.is_empty() && !equals.applicable.contains(&rev) {
        return Err(format!(
            "{}: field {}: reference {:?} does not apply at revision {} \
             (prerequisite applies at {:?})",
            page_id,
            field.name,
            equals.field,
            rev.as_str(),
            equals
                .applicable
                .iter()
                .map(|r| r.as_str())
                .collect::<Vec<_>>()
        ));
    }
    if let Some(switch) = &equals.content_switch {
        if switch.settling_at(rev).is_none() {
            return Err(format!(
                "{}: field {}: reference {:?} carries a content_switch whose settling bound \
                 does not cover revision {}",
                page_id,
                field.name,
                equals.field,
                rev.as_str()
            ));
        }
    }
    Ok(())
}

/// Derive all rows for a spec, pages sorted by schema id for determinism.
/// Presence is classified once for the whole spec (fail-loud on malformed
/// or unresolvable conditions) and threaded into every revision-span row.
pub fn derive_rows(
    schemas: &[PageSchema],
    spec: &str,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<Vec<DerivedRow>, String> {
    let family =
        spec_family(spec).ok_or_else(|| format!("catalog emission does not know spec {spec:?}"))?;
    let mut sorted: Vec<&PageSchema> = schemas.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let pages = page_locations(&sorted.into_iter().cloned().collect::<Vec<_>>(), spec, info)?;
    let classified = crate::presence::classify_presence(&pages, family, info)?;
    let mut rows = Vec::new();
    for page in &pages {
        for field in &page.schema.fields {
            rows.extend(derive_field_rows(page, field, family, &pages, &classified)?);
        }
    }
    Ok(rows)
}

/// Derive page metadata at every decoded revision. Reference widths and
/// applicability are resolved here, never guessed by the runtime.
pub fn derive_pages(
    schemas: &[PageSchema],
    spec: &str,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<Vec<DerivedPage>, String> {
    let family = spec_family(spec).ok_or("unknown page family")?;
    let locations = page_locations(schemas, spec, info)?;
    // Validate cycles with the complete graph, including references absent at
    // some revisions (those revisions are unsupported, not schema errors).
    crate::presence::classify_presence(&locations, family, info)?;
    let mut out: Vec<DerivedPage> = Vec::new();
    let revisions = family.rev_domain();
    for (index, &rev) in revisions.iter().enumerate() {
        let mut pages = locations.clone();
        for p in &mut pages {
            p.schema.fields = p
                .schema
                .fields
                .iter()
                .map(|f| {
                    let mut r = resolve_field_for_rev(f, rev);
                    r.name = f.name.clone();
                    r
                })
                .collect();
        }
        let conditions = crate::presence::classify_presence(&pages, family, info)?;
        for p in &pages {
            let presence = conditions
                .get(&(p.schema.id.clone(), "@page".into()))
                .cloned()
                .unwrap_or(EmittedPresence::Unconditional);
            let presence = applicable_presence(presence, rev);
            let limits = if p.banked {
                let limits =
                    p.schema.bank_limits.as_ref().ok_or_else(|| {
                        format!("{}: banked page without bank_limits", p.schema.id)
                    })?;
                if limits.count != limits.codes.is_empty() {
                    return Err(format!(
                        "{}: bank_limits requires either count or codes",
                        p.schema.id
                    ));
                }
                if let Some(ext) = &limits.extended {
                    Rev::parse(&ext.since).map_err(|_| {
                        format!(
                            "{}: invalid bank_limits.extended.since {:?}",
                            p.schema.id, ext.since
                        )
                    })?;
                    if limits.codes.contains_key(&ext.code) || limits.count {
                        return Err(format!(
                            "{}: ambiguous bank_limits escape code",
                            p.schema.id
                        ));
                    }
                }
                let bank_presence = conditions
                    .get(&(p.schema.id.clone(), "@bank".into()))
                    .cloned()
                    .ok_or_else(|| format!("{}: missing @bank condition", p.schema.id))?;
                let extended = limits
                    .extended
                    .as_ref()
                    .filter(|e| Rev::parse(&e.since).is_ok_and(|since| rev >= since))
                    .map(|e| {
                        let extra_presence = conditions
                            .get(&(p.schema.id.clone(), "@extra".into()))
                            .cloned()
                            .ok_or_else(|| format!("{}: missing @extra condition", p.schema.id))?;
                        Ok::<_, String>((e.code, applicable_presence(extra_presence, rev)))
                    })
                    .transpose()?;
                Some((
                    applicable_presence(bank_presence, rev),
                    limits
                        .codes
                        .iter()
                        .map(|(code, banks)| {
                            banks
                                .at_revision(rev)
                                .map(|banks| banks.map(|banks| (*code, banks)))
                                .map_err(|e| {
                                    format!("{}: bank_limits.codes[{code}]: {e}", p.schema.id)
                                })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                        .into_iter()
                        .flatten()
                        .collect(),
                    limits.count,
                    extended,
                ))
            } else {
                if p.schema.bank_limits.is_some() {
                    return Err(format!("{}: bank_limits on unbanked page", p.schema.id));
                }
                None
            };
            let next = DerivedPage {
                id: p.schema.id.clone(),
                label: p.schema.page_address.clone(),
                address: p.address,
                page: p.page,
                banked: p.banked,
                since: (index != 0).then_some(rev),
                until: revisions.get(index + 1).copied(),
                presence,
                limits,
            };
            if let Some(last) = out.iter_mut().rev().find(|last| last.id == next.id) {
                let mut previous = last.clone();
                previous.since = next.since;
                previous.until = next.until;
                if last.until == next.since && previous == next {
                    last.until = next.until;
                    continue;
                }
            }
            out.push(next);
        }
    }
    Ok(out)
}
/// Emission-time page span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedPage {
    pub id: String,
    pub label: String,
    pub address: u8,
    pub page: u8,
    pub banked: bool,
    pub since: Option<Rev>,
    pub until: Option<Rev>,
    pub presence: EmittedPresence,
    pub limits: Option<DerivedBankLimits>,
}
type DerivedBankLimits = (
    EmittedPresence,
    Vec<(u64, u8)>,
    bool,
    Option<(u64, EmittedPresence)>,
);
fn applicable_presence(p: EmittedPresence, rev: Rev) -> EmittedPresence {
    match p {
        EmittedPresence::Equals(ref e)
        | EmittedPresence::Compare {
            prerequisite: ref e,
            ..
        } if !e.applicable.is_empty() && !e.applicable.contains(&rev) => {
            EmittedPresence::Unsupported {
                expr: format!("{} (reference unavailable at {})", e.field, rev.as_str()),
            }
        }
        EmittedPresence::Any(parts) => EmittedPresence::Any(
            parts
                .into_iter()
                .map(|p| applicable_presence(p, rev))
                .collect(),
        ),
        EmittedPresence::All(parts) => EmittedPresence::All(
            parts
                .into_iter()
                .map(|p| applicable_presence(p, rev))
                .collect(),
        ),
        p => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fraction_decimal_and_prefixed_units() {
        assert_eq!(parse_lsb("1/256 degC").unwrap(), (1, 256, "Celsius", None));
        assert_eq!(parse_lsb("1/256 deg C").unwrap(), (1, 256, "Celsius", None));
        assert_eq!(parse_lsb("100 uV").unwrap(), (1, 10_000, "Volt", None));
        assert_eq!(parse_lsb("0.1 uW").unwrap(), (1, 10_000_000, "Watt", None));
        assert_eq!(parse_lsb("2 uA").unwrap(), (1, 500_000, "Ampere", None));
        assert_eq!(parse_lsb("0.25 W").unwrap(), (1, 4, "Watt", None));
        assert_eq!(
            parse_lsb("0.001 GHz").unwrap(),
            (1_000_000, 1, "Hertz", None)
        );
        assert_eq!(
            parse_lsb("0.01 dBm").unwrap(),
            (1, 100, "DecibelMilliwatt", None)
        );
        assert_eq!(
            parse_lsb("1 ns").unwrap(),
            (1, 1_000_000_000, "Second", None)
        );
        assert_eq!(parse_lsb("10 m").unwrap(), (10, 1, "Meter", None));
        assert_eq!(parse_lsb("1 ms").unwrap(), (1, 1_000, "Second", None));
        assert_eq!(
            parse_lsb("250 MBd").unwrap(),
            (250_000_000, 1, "Baud", None)
        );
    }

    #[test]
    fn preserves_caveats_and_counts() {
        let (num, den, unit, note) =
            parse_lsb("2 uA times TxBiasCurrentScalingFactor (Page 01h:160)").unwrap();
        assert_eq!((num, den, unit), (1, 500_000, "Ampere"));
        assert_eq!(
            note.as_deref(),
            Some("times TxBiasCurrentScalingFactor (Page 01h:160)")
        );
        let (num, den, unit, note) = parse_lsb("repetitions (0=stop, 7=continuous)").unwrap();
        assert_eq!((num, den, unit), (1, 1, "Count"));
        assert_eq!(note.as_deref(), Some("repetitions (0=stop, 7=continuous)"));
    }

    #[test]
    fn unknown_unit_fails_loud() {
        assert!(parse_lsb("3 apples").is_err());
    }

    #[test]
    fn u64be_catalog_kind_is_big_endian() {
        use crate::ir::pages::FieldType;
        assert_eq!(FieldType::U64Be.catalog_kind_name(), "U64Be");
        assert_eq!(FieldType::U64Le.catalog_kind_name(), "U64Le");
    }
}
