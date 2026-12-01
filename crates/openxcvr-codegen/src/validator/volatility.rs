use std::collections::BTreeMap;

use anyhow::{bail, ensure};

use crate::ir::pages::{
    page_base, Access, PageField, PageSchema, ReadEffectMetadata, ReadEffectScope,
};
use crate::ir::version::{applicable_revs, resolve_field_for_rev};

use super::pages::{field_spans, is_sub_byte};

/// Opt-in D1 volatility gate.
///
/// Mirrors `tools/validate-schemas.py --volatility=<family>` over the typed
/// schemas the codegen loads: every field carries an access marking and
/// `flags.is_dynamic` after template/include/override resolution at every
/// applicable revision, every constituent bit of every defined byte is
/// covered (a whole-byte decoding container is not independent evidence that
/// fills missing child markings), overlapping semantic markings agree,
/// bit bounds are valid, explicit read-effect metadata carries a scope (and
/// a provenance citation when byte-scoped), a field's access and explicit
/// read effect never contradict, a byte-scoped physical effect never
/// coexists with an explicit side-effect-free neighbour, and the retired
/// `behavior.latching` spelling is rejected.
///
/// # Documented deviation: retired access spellings
///
/// The retired access spellings (`cor`, `rw_nv`, `rw_v`, `rw_triggered`,
/// `rw_with_state_guard`, `implementation_defined`) are invisible to this
/// gate: `Access` deserializes them through `#[serde(alias = …)]`
/// (`crates/openxcvr-codegen/src/ir/pages.rs:159-180`, `Access::Rw` aliases
/// `rw_nv`/`rw_triggered`/`rw_v`/`rw_with_state_guard`, `Access::RoCor`
/// aliases `cor`, `Access::Unknown` aliases `implementation_defined`), so
/// serde normalizes every alias to its canonical variant before the typed
/// `PageField.access`/`explicit_access` (`src/parser/pages.rs:213` sets the
/// latter from the already-deserialized value) reaches this function. A
/// scratch test in the fix round fed all five spellings through
/// `parse_page_schema` + `validate_volatility` and every one passed. This
/// cannot be repaired inside the validator: the raw spelling is gone from
/// the typed IR, and re-scanning raw YAML here would add a second schema
/// view beside the typed one. **The Python gate
/// (`tools/validate-schemas.py --volatility=…`) is the authority for the
/// retired-access-spelling rule until task 19 removes the serde aliases**;
/// `behavior.latching` (raw `serde_norway::Value`) is and remains checked here.
/// Not wired into `main` yet: task 19 makes the pass mandatory.
pub fn validate_volatility(schemas: &[PageSchema]) -> anyhow::Result<()> {
    for schema in schemas {
        let base = page_base(schema);
        let size = i64::from(schema.size_bytes.unwrap_or(128));
        for field in &schema.fields {
            if field
                .behavior
                .as_ref()
                .and_then(|b| b.get("latching"))
                .is_some()
            {
                bail!(
                    "{}.{}: retired marking spelling behavior.latching",
                    schema.id,
                    field.name
                );
            }
            for span in field_spans(schema, field)? {
                ensure!(
                    span.bit_start + span.bit_width <= 8,
                    "{}.{}: invalid bit bounds {}..{}",
                    schema.id,
                    field.name,
                    span.bit_start,
                    span.bit_start + span.bit_width - 1
                );
            }
        }
        // Defined byte range: lower pages from byte 0; other pages from
        // their first covered byte (mirrors the Python gate's --gaps
        // semantics — a page whose fields start later defines nothing before
        // them).
        let mut any_covered: BTreeMap<i64, u8> = BTreeMap::new();
        for field in &schema.fields {
            for (byte, mask) in field.bit_coverage().map_err(anyhow::Error::msg)? {
                *any_covered.entry(i64::from(byte)).or_default() |= mask;
            }
        }
        let lower = schema.page_address.eq_ignore_ascii_case("lower");
        let lo = if lower {
            0
        } else {
            any_covered.keys().next().copied().unwrap_or(base)
        };
        let family_revs =
            crate::ir::version::family_revs_for_spec(schema.spec.as_ref().map(|s| s.id.as_str()));
        for rev in family_revs {
            let resolved: Vec<PageField> = schema
                .fields
                .iter()
                .filter(|f| applicable_revs(f, family_revs).contains(rev))
                .map(|f| resolve_field_for_rev(f, *rev))
                .collect();
            for field in &resolved {
                ensure!(
                    field.access.is_some(),
                    "{}.{}: missing access marking at revision {}",
                    schema.id,
                    field.name,
                    rev.as_str()
                );
                ensure!(
                    field.flags.as_ref().and_then(|f| f.is_dynamic).is_some(),
                    "{}.{}: missing flags.is_dynamic marking at revision {}",
                    schema.id,
                    field.name,
                    rev.as_str()
                );
                // A field's access implies an effect (ro_cor implies
                // ClearOnRead, unknown implies Unknown): an explicit
                // side-effect-free `read_effect: none` on the same field
                // contradicts it (mirrors the Python gate's
                // effect_contradiction rule; the parser rejects this on the
                // raw declaration, the gate holds for the resolved IR too).
                let effects = field.read_effects();
                if effects.contains(&ReadEffectMetadata::None) && effects.len() > 1 {
                    bail!(
                        "{}.{}: access/effect contradiction: explicit read_effect \
                         none conflicts with {:?} at revision {}",
                        schema.id,
                        field.name,
                        effects
                            .iter()
                            .filter(|e| **e != ReadEffectMetadata::None)
                            .collect::<Vec<_>>(),
                        rev.as_str()
                    );
                }
                if let Some(effect) = field.metadata.read_effect {
                    ensure!(
                        field.metadata.read_effect_scope.is_some(),
                        "{}.{}: read_effect {effect:?} requires read_effect_scope at revision {}",
                        schema.id,
                        field.name,
                        rev.as_str()
                    );
                    if field.metadata.read_effect_scope == Some(ReadEffectScope::Byte)
                        && effect != ReadEffectMetadata::None
                        && field.metadata.read_effect_provenance.is_none()
                    {
                        bail!(
                            "{}.{}: byte-scoped read_effect {effect:?} requires a \
                             read_effect_provenance citation at revision {}",
                            schema.id,
                            field.name,
                            rev.as_str()
                        );
                    }
                }
            }
            let mut by_byte: BTreeMap<i64, Vec<&PageField>> = BTreeMap::new();
            for field in &resolved {
                for (byte, _mask) in field.bit_coverage().map_err(anyhow::Error::msg)? {
                    by_byte.entry(i64::from(byte)).or_default().push(field);
                }
            }
            for byte in lo..base + size {
                let Some(fields) = by_byte.get(&byte) else {
                    bail!(
                        "{}: byte {} uncovered at revision {}",
                        schema.id,
                        byte,
                        rev.as_str()
                    );
                };
                let subs: Vec<&PageField> =
                    fields.iter().copied().filter(|f| is_sub_byte(f)).collect();
                if !subs.is_empty() {
                    let mut mask = 0u8;
                    for f in &subs {
                        if let Some(m) = f
                            .bit_coverage()
                            .map_err(anyhow::Error::msg)?
                            .get(&(byte as u32))
                        {
                            mask |= m;
                        }
                    }
                    let holes: Vec<u32> = (0..8).filter(|b| mask >> b & 1 == 0).collect();
                    ensure!(
                        holes.is_empty(),
                        "{}: byte {} bits {:?} uncovered at revision {} \
                         (a whole-byte container is not marking evidence)",
                        schema.id,
                        byte,
                        holes,
                        rev.as_str()
                    );
                }
                // Disagreeing overlapping markings (unconditional fields
                // only; present_when overlays are legal).
                type Mark = (Option<Access>, Option<bool>);
                let mut whole: Option<(Mark, &str)> = None;
                let mut per_bit: [Option<(Mark, &str)>; 8] = [None; 8];
                for f in fields.iter().filter(|f| f.present_when.is_none()) {
                    let mark: Mark = (f.access, f.flags.as_ref().and_then(|fl| fl.is_dynamic));
                    if is_sub_byte(f) {
                        let m = f
                            .bit_coverage()
                            .map_err(anyhow::Error::msg)?
                            .get(&(byte as u32))
                            .copied()
                            .unwrap_or(0);
                        for bit in 0..8u32 {
                            if m >> bit & 1 == 0 {
                                continue;
                            }
                            match per_bit[bit as usize] {
                                Some((prev, prev_name)) if prev != mark => bail!(
                                    "{}: fields {} and {} overlap at byte {} bit {} \
                                     with disagreeing markings at revision {}",
                                    schema.id,
                                    prev_name,
                                    f.name,
                                    byte,
                                    bit,
                                    rev.as_str()
                                ),
                                None => per_bit[bit as usize] = Some((mark, f.name.as_str())),
                                _ => {}
                            }
                        }
                    } else if let Some((prev, prev_name)) = whole {
                        ensure!(
                            prev == mark,
                            "{}: fields {} and {} overlap at byte {} with disagreeing \
                             markings at revision {}",
                            schema.id,
                            prev_name,
                            f.name,
                            byte,
                            rev.as_str()
                        );
                    } else {
                        whole = Some((mark, f.name.as_str()));
                    }
                }
                // A physical byte effect cannot coexist with an explicit
                // side-effect-free assertion on the same byte (the parser
                // enforces this pre-resolution; checked again per revision).
                for f in fields {
                    if f.metadata.read_effect_scope == Some(ReadEffectScope::Byte)
                        && f.read_effects()
                            .iter()
                            .any(|e| *e != ReadEffectMetadata::None)
                    {
                        for other in fields {
                            if other.metadata.read_effect == Some(ReadEffectMetadata::None) {
                                bail!(
                                    "{}.{}: byte-scoped read effect conflicts with explicit \
                                     side-effect-free field {} at byte {} revision {}",
                                    schema.id,
                                    f.name,
                                    other.name,
                                    byte,
                                    rev.as_str()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
