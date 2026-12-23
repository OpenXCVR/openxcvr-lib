use openxcvr_codegen::emitters::rust::{pages::emit_page, per_rev::emit_page_per_rev};
use openxcvr_codegen::ir::version::Rev;
use openxcvr_codegen::parser::pages::parse_page_schema;

fn page(fields: &str) -> openxcvr_codegen::ir::pages::PageSchema {
    parse_page_schema(&format!("schema: openxcvr.page.v2\nkind: page\nid: CmisLowerMemory\ntitle: Synthetic\npage_address: lower\nsize_bytes: 128\nfields:\n{fields}")).unwrap()
}

#[test]
fn explicit_none_qualifies_but_ro_alone_unknown_and_absent_do_not() {
    let output = emit_page(&page("  - { name: safe, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: 'synthetic test authority' }\n  - { name: unmarked, offset: 1, type: u8, access: ro }\n  - { name: unknown, offset: 2, type: u8, access: unknown }\n  - { name: latched, offset: 3, type: u8, access: ro_cor }\n"));
    assert!(output.contains("pub fn read_classifications()"), "{output}");
    assert!(
        output.contains(
            "0 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
        ),
        "{output}"
    );
    assert!(
        output.contains("1 => ByteClassification::from_masks(0x00, 0xff, 0x00, 0x00, &[]"),
        "{output}"
    );
    assert!(
        output.contains("2 => ByteClassification::from_masks(0x00, 0xff, 0x00, 0x00, &[]"),
        "{output}"
    );
    assert!(output.contains("3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::ClearOnRead]"), "{output}");
    assert!(
        output.contains("4..=127 => ByteClassification::from_masks(0x00, 0x00, 0xff, 0x00, &[]"),
        "{output}"
    );
}

#[test]
fn constituent_coverage_is_unioned_not_intersected_and_effects_survive() {
    let output = emit_page(&page("  - { name: safe_low, offset: 0, type: u4, bit_offset: 0, access: ro, read_effect: none, read_effect_provenance: 'synthetic test authority' }\n  - { name: safe_high, offset: 0, type: u4, bit_offset: 4, access: ro, read_effect: none, read_effect_provenance: 'synthetic test authority' }\n  - { name: flag, offset: 1, type: bool, access: ro_cor, read_effect_scope: byte }\n  - { name: sibling, offset: 1, type: u7, bit_offset: 1, access: ro }\n  - { name: wo, offset: 2, type: u8, access: wo }\n"));
    assert!(
        output.contains(
            "0 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
        ),
        "{output}"
    );
    assert!(output.contains("1 => ByteClassification::from_masks(0xff, 0xfe, 0x00, 0x00, &[ReadEffect::ClearOnRead]"), "{output}");
    assert!(
        output.contains("2 => ByteClassification::from_masks(0x00, 0x00, 0x00, 0xff, &[]"),
        "{output}"
    );
}

#[test]
fn conflicting_field_assertions_never_qualify_a_byte() {
    let output = emit_page(&page("  - { name: safe, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: 'synthetic test authority' }\n  - { name: flag, offset: 0, type: u8, access: ro_cor }\n"));
    assert!(
        output.contains("&[ReadEffect::None, ReadEffect::ClearOnRead]"),
        "{output}"
    );
    // Execute the actual emitted table with the consumer's predicate, rather
    // than merely checking that a restrictive effect appears somewhere in text.
    let start = output.find("    pub fn read_classifications()").unwrap();
    let end = start + output[start..].find("\n    }\n").unwrap() + "\n    }\n".len();
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("conflict.rs");
    std::fs::write(&source, format!("{}\nfn main() {{ let table = read_classifications(); assert!(!table[0].is_qualified_none()); }}", &output[start..end])).unwrap();
    trybuild::TestCases::new().pass(&source);
}

#[test]
fn the_lower_table_resolves_only_the_requested_revision_overrides() {
    let schema = page("  - name: f\n    offset: 0\n    type: u8\n    access: ro\n    read_effect: none\n    read_effect_provenance: 'synthetic test authority'\n    changed_in:\n      - { rev: '5.3', access: unknown, read_effect: unknown }\n  - { name: gone, offset: 1, type: u8, access: ro, read_effect: none, read_effect_provenance: 'synthetic test authority', until: '5.3' }\n");
    let output = emit_page(&schema);
    assert!(
        output.contains("0 => ByteClassification::from_masks(0x00, 0xff, 0x00, 0x00, &[]"),
        "{output}"
    );
    assert!(
        output.contains("1..=127 => ByteClassification::from_masks(0x00, 0x00, 0xff, 0x00, &[]"),
        "{output}"
    );
    let earlier = emit_page_per_rev(&schema, Rev::V5_2);
    assert!(
        earlier.contains("CMIS 5.2 per-byte classification"),
        "{earlier}"
    );
    for offset in [0, 1] {
        assert!(
            earlier.contains(&format!(
            "{offset} => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
        )),
            "{earlier}"
        );
    }
    let v53 = emit_page_per_rev(&schema, Rev::V5_3);
    assert!(
        v53.contains("0 => ByteClassification::from_masks(0x00, 0xff, 0x00, 0x00, &[]"),
        "{v53}"
    );
    assert!(
        v53.contains("1..=127 => ByteClassification::from_masks(0x00, 0x00, 0xff, 0x00, &[]"),
        "{v53}"
    );
    assert!(!emit_page_per_rev(&schema, Rev::V3_0).contains("pub fn read_classifications()"));
}

#[test]
fn upper_page_table_indices_are_page_relative() {
    let mut schema =
        page("  - { name: safe, offset: 128, type: u8, access: ro, read_effect: none, read_effect_provenance: 'synthetic test authority' }\n");
    schema.id = "CmisPage00hAdministrative".into();
    schema.page_address = "00h".into();
    let output = emit_page(&schema);
    assert!(
        output.contains(
            "0 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
        ),
        "{output}"
    );
}

#[test]
fn a_conflicting_readable_flag_cannot_turn_into_passive_none() {
    let output = emit_page(&page("  - { name: conflict, offset: 0, type: u8, access: ro, flags: { is_readable: false }, read_effect: none, read_effect_provenance: 'synthetic test authority' }\n"));
    assert!(
        output.contains(
            "0 => ByteClassification::from_masks(0xff, 0xff, 0x00, 0x00, &[ReadEffect::None]"
        ),
        "{output}"
    );
}

#[test]
fn uncited_none_is_rejected_in_base_and_revision_metadata() {
    for fields in [
        "  - { name: uncited, offset: 0, type: u8, access: ro, read_effect: none }\n",
        "  - { name: uncited, offset: 0, type: u8, access: ro, changed_in: [{ rev: '5.3', read_effect: none }] }\n",
        "  - { name: uncited, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: null }\n",
        "  - { name: uncited, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: {} }\n",
        "  - { name: uncited, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: '' }\n",
        "  - { name: uncited, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: [] }\n",
        "  - { name: cleared, offset: 0, type: u8, access: ro, read_effect: none, read_effect_provenance: 'synthetic authority', changed_in: [{ rev: '5.3', read_effect_provenance: null }] }\n",
    ] {
        let yaml = format!("schema: openxcvr.page.v2\nkind: page\nid: Synthetic\ntitle: Synthetic\npage_address: lower\nsize_bytes: 128\nfields:\n{fields}");
        let error = parse_page_schema(&yaml).expect_err("uncited none must fail closed");
        assert!(error.to_string().contains("read_effect_provenance"), "{error}");
    }
}

#[test]
fn revision_40_classification_uses_40_metadata_not_a_53_override() {
    let schema = page("  - { name: changed, offset: 0, type: u8, access: ro, changed_in: [{ rev: '5.3', read_effect: none, read_effect_provenance: 'synthetic test authority' }] }\n");
    let output = emit_page_per_rev(&schema, Rev::V4_0);
    assert!(output.contains("CMIS 4.0 per-byte classification"));
    assert!(output.contains("0 => ByteClassification::from_masks(0x00, 0xff, 0x00, 0x00, &[]"));
    assert!(!output.contains("ReadEffect::None"));
    let output = emit_page(&schema);
    assert!(output.contains("ReadEffect::None"));
}

#[test]
fn module_state_supplied_accessor_is_emitted_for_real_cmis4_schema() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema =
        openxcvr_codegen::parser::pages::load_page_schema(&root.join("cmis/lower-memory.yaml"))
            .unwrap();
    let output = emit_page_per_rev(&schema, Rev::V4_0);
    assert!(output.contains("pub const MODULE_STATE_RANGE: (usize, usize) = (3, 1);"));
    assert!(output.contains("pub fn decode_module_state_supplied(bytes: &[u8], offset: usize) -> Result<CmisModuleState, openxcvr_core::supplied::SpanError>"));
    assert!(output.contains("field_bytes(bytes, offset, 3, 1)?"));
    assert!(output.contains("3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Dynamic)"));
    let output53 = emit_page(&schema);
    // Independently qualified CMIS 5.3 status is now passive, while the
    // neighboring summary bytes keep their original unknown/uncovered masks.
    assert!(output53.contains("3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Dynamic)"));
    assert!(
        output53.contains("4..=7 => ByteClassification::from_masks(0x00, 0x0f, 0xf0, 0x00, &[]")
    );
    assert!(!output53.contains("CMIS4p0"));
}

#[test]
fn cmis4_status_requires_each_source_qualified_constituent() {
    use openxcvr_codegen::ir::{pages::ReadEffectMetadata, version::resolve_field_for_rev};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema =
        openxcvr_codegen::parser::pages::load_page_schema(&root.join("cmis/lower-memory.yaml"))
            .unwrap();
    for name in [
        "reserved_module_status_cmis4",
        "module_state",
        "interrupt_deasserted",
    ] {
        let field = schema.fields.iter().find(|f| f.name == name).unwrap();
        let qualified = resolve_field_for_rev(field, Rev::V4_0);
        assert_eq!(
            qualified.metadata.read_effect,
            Some(ReadEffectMetadata::None)
        );
        // The source name and section are recorded on every constituent,
        // not inferred from a decoder or a read-only access token.
        let provenance = format!("{:?}", qualified.metadata.read_effect_provenance);
        assert!(
            provenance.contains("CMIS4p0_Third_Party_Spec"),
            "{name}: {provenance}"
        );
        let mut unknown = schema.clone();
        let uncertain = unknown.fields.iter_mut().find(|f| f.name == name).unwrap();
        uncertain.changed_in = None;
        uncertain.metadata.read_effect = Some(ReadEffectMetadata::Unknown);
        uncertain.metadata.read_effect_provenance = None;
        let output = emit_page_per_rev(&unknown, Rev::V4_0);
        assert!(
            !output.contains(
                "3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
            ),
            "unknown {name} must deny full-byte admission"
        );
        let mut missing = schema.clone();
        missing.fields.retain(|f| f.name != name);
        let output = emit_page_per_rev(&missing, Rev::V4_0);
        assert!(
            !output.contains(
                "3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
            ),
            "missing {name} must deny full-byte admission"
        );
    }
}

#[test]
fn page01_byte142_requires_whole_byte_evidence_from_the_resolved_edition() {
    use openxcvr_codegen::ir::{
        pages::ReadEffectMetadata,
        version::{applicable_revs, resolve_field_for_rev},
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = openxcvr_codegen::parser::pages::load_page_schema(
        &root.join("cmis/page-01h-advertising.yaml"),
    )
    .unwrap();
    let fields: Vec<_> = schema
        .fields
        .iter()
        .filter(|f| f.offset == Some(142))
        .collect();
    for (revision, evidence) in [
        (
            Rev::V3_0,
            Some(("CMIS3p0_Third_Party_Spec", "Table 40", 67)),
        ),
        (
            Rev::V4_0,
            Some(("CMIS4p0_Third_Party_Spec", "Table 8-28", 103)),
        ),
        (
            Rev::V5_0,
            Some(("CMIS5p0_Third_Party_Spec", "Table 8-40", 130)),
        ),
        (
            Rev::V5_1,
            Some(("CMIS5p1_Third_Party_Spec", "Table 8-40", 146)),
        ),
        (Rev::V5_2, Some(("OIF-CMIS-05.2", "Table 8-41", 149))),
        (Rev::V5_3, Some(("OIF-CMIS-05.3", "Table 8-46", 171))),
        (Rev::V5_4, Some(("OIF-CMIS-05.4", "Table 8-47", 197))),
    ] {
        let mut qualified = 0u8;
        for field in fields
            .iter()
            .filter(|f| applicable_revs(f, Rev::CMIS_ALL).contains(&revision))
        {
            let resolved = resolve_field_for_rev(field, revision);
            let Some((source, table, page)) = evidence else {
                assert_ne!(
                    resolved.metadata.read_effect,
                    Some(ReadEffectMetadata::None),
                    "{} {revision:?}",
                    field.name
                );
                continue;
            };
            assert_eq!(
                resolved.metadata.read_effect,
                Some(ReadEffectMetadata::None),
                "{} {revision:?}",
                field.name
            );
            let cite = resolved
                .metadata
                .read_effect_provenance
                .expect("field evidence");
            assert_eq!(cite["source"].as_str(), Some(source));
            assert_eq!(cite["table"].as_str(), Some(table));
            assert!(cite["pdf_page"]
                .as_sequence()
                .unwrap()
                .iter()
                .any(|p| p.as_u64() == Some(page)));
            let bit = field.bit_offset.unwrap();
            let mask = (((1u16 << field.bit_width.unwrap()) - 1) << bit) as u8;
            if mask & 0x80 != 0 {
                assert_eq!(
                    field.name,
                    match revision {
                        Rev::V3_0 => "reserved_pages_supported_high_cmis30",
                        Rev::V4_0 => "reserved_pages_supported_high_cmis40",
                        Rev::V5_0 => "reserved_pages_supported_bit7_cmis50",
                        _ => "network_path_pages_supported",
                    }
                );
            }
            assert_eq!(qualified & mask, 0, "overlap at {revision:?}");
            qualified |= mask;
        }
        assert_eq!(
            qualified,
            if evidence.is_some() { 0xff } else { 0 },
            "{revision:?}"
        );
    }
    for output in [emit_page(&schema), emit_page_per_rev(&schema, Rev::V5_3)] {
        assert!(output.contains("CMIS 5.3 per-byte classification"));
        assert!(output.contains("14 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Static)"));
    }
    let output = emit_page_per_rev(&schema, Rev::V4_0);
    assert!(output.contains("CMIS 4.0 per-byte classification"));
    // Byte 142 is qualified in the existing 4.0 table, not a grant for 141 or 143.
    assert!(output.contains("14 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Static)"));
    assert!(!emit_page_per_rev(&schema, Rev::V3_0).contains("pub fn read_classifications()"));
    for revision in [Rev::V5_0, Rev::V5_1, Rev::V5_2, Rev::V5_4] {
        assert!(emit_page_per_rev(&schema, revision).contains("pub fn read_classifications()"));
    }
}

#[test]
fn page01_capability_and_firmware_effects_have_edition_provenance() {
    use openxcvr_codegen::ir::{
        pages::ReadEffectMetadata,
        version::{applicable_revs, resolve_field_for_rev},
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/cmis");
    for (page, offsets, section, table) in [
        (
            "page-01h-advertising.yaml",
            vec![
                128, 129, 145, 146, 147, 150, 151, 153, 154, 155, 156, 157, 158, 161, 162, 163,
                164, 165, 166,
            ],
            "8.4",
            "Table 8-",
        ),
        ("lower-memory.yaml", vec![39, 40], "8.2.9", "Table 8-15"),
    ] {
        let schema = openxcvr_codegen::parser::pages::load_page_schema(&root.join(page)).unwrap();
        for offset in offsets {
            let fields: Vec<_> = schema
                .fields
                .iter()
                .filter(|f| f.offset == Some(offset))
                .collect();
            assert!(!fields.is_empty(), "{page}: {offset}");
            for field in fields {
                let active_revs = applicable_revs(field, Rev::CMIS_ALL);
                for &revision in Rev::CMIS_ALL {
                    if !active_revs.contains(&revision) {
                        continue;
                    }
                    let resolved = resolve_field_for_rev(field, revision);
                    let cmis4_table = match (page, offset) {
                        ("page-01h-advertising.yaml", 128 | 129) => Some(("§8.4.1", "Table 8-26")),
                        ("page-01h-advertising.yaml", 151) => Some(("§8.4.6", "Table 8-30")),
                        ("lower-memory.yaml", 39 | 40) => Some(("§8.2.8", "Table 8-11")),
                        _ => None,
                    };
                    if revision >= Rev::V5_3 {
                        assert_eq!(
                            resolved.metadata.read_effect,
                            Some(ReadEffectMetadata::None),
                            "{}",
                            field.name
                        );
                        let (source, table) = match (page, offset, revision) {
                            ("page-01h-advertising.yaml", 128 | 129, Rev::V5_4) => {
                                ("OIF-CMIS-05.4", "Table 8-44")
                            }
                            ("page-01h-advertising.yaml", 151, Rev::V5_4) => {
                                ("OIF-CMIS-05.4", "Table 8-50")
                            }
                            ("page-01h-advertising.yaml", 161 | 162, Rev::V5_4)
                                if field.name.contains("_cdr_") =>
                            {
                                ("OIF-CMIS-05.4", "Table 8-54")
                            }
                            ("lower-memory.yaml", _, Rev::V5_4) => {
                                ("OIF-CMIS-05.4", "Tables 8-3 and 8-15")
                            }
                            _ => ("OIF-CMIS-05.3", table),
                        };
                        let provenance = format!("{:?}", resolved.metadata.read_effect_provenance);
                        for citation in [source, section, table, "row", "pdf_page"] {
                            assert!(
                                provenance.contains(citation),
                                "{}: {provenance}",
                                field.name
                            );
                        }
                    } else if let (Rev::V4_0, Some((sec4, tbl4))) = (revision, cmis4_table) {
                        assert_eq!(
                            resolved.metadata.read_effect,
                            Some(ReadEffectMetadata::None),
                            "{} at {revision:?}",
                            field.name
                        );
                        let provenance = format!("{:?}", resolved.metadata.read_effect_provenance);
                        for citation in ["CMIS4p0_Third_Party_Spec", sec4, tbl4, "row", "pdf_page"]
                        {
                            assert!(
                                provenance.contains(citation),
                                "{} at {revision:?}: {provenance}",
                                field.name
                            );
                        }
                    } else if (page, offset) == ("page-01h-advertising.yaml", 151) {
                        let (source, section, table) = match revision {
                            Rev::V3_0 => ("CMIS3p0_Third_Party_Spec", "§1.7.4.6", "Table 42"),
                            Rev::V5_0 => ("CMIS5p0_Third_Party_Spec", "§8.4.6", "Table 8-43"),
                            Rev::V5_1 => ("CMIS5p1_Third_Party_Spec", "§8.4.6", "Table 8-43"),
                            Rev::V5_2 => ("OIF-CMIS-05.2", "§8.4.6", "Table 8-44"),
                            _ => unreachable!("4.0 and 5.3 onwards are checked above"),
                        };
                        assert_eq!(
                            resolved.metadata.read_effect,
                            Some(ReadEffectMetadata::None),
                            "{} at {revision:?}",
                            field.name
                        );
                        let provenance = format!("{:?}", resolved.metadata.read_effect_provenance);
                        for citation in [source, section, table, "row", "pdf_page"] {
                            assert!(
                                provenance.contains(citation),
                                "{} at {revision:?}: {provenance}",
                                field.name
                            );
                        }
                    } else if [
                        "tx_cdr_supported",
                        "tx_cdr_bypass_control_supported",
                        "rx_cdr_supported",
                        "rx_cdr_bypass_control_supported",
                    ]
                    .contains(&field.name.as_str())
                    {
                        // Only the four CDR bits of bytes 161 and 162 are cited
                        // before 5.3; the other bits stay unqualified.
                        let (source, section, table) = match revision {
                            Rev::V3_0 => ("CMIS3p0_Third_Party_Spec", "§1.7.4.10", "Table 46"),
                            Rev::V4_0 => ("CMIS4p0_Third_Party_Spec", "§8.4.10", "Table 8-34"),
                            Rev::V5_0 => ("CMIS5p0_Third_Party_Spec", "§8.4.10", "Table 8-47"),
                            Rev::V5_1 => ("CMIS5p1_Third_Party_Spec", "§8.4.10", "Table 8-47"),
                            Rev::V5_2 => ("OIF-CMIS-05.2", "§8.4.10", "Table 8-48"),
                            _ => unreachable!("5.3 onwards is checked above"),
                        };
                        assert_eq!(
                            resolved.metadata.read_effect,
                            Some(ReadEffectMetadata::None),
                            "{} at {revision:?}",
                            field.name
                        );
                        let provenance = format!("{:?}", resolved.metadata.read_effect_provenance);
                        for citation in [source, section, table, "row", "pdf_page"] {
                            assert!(
                                provenance.contains(citation),
                                "{} at {revision:?}: {provenance}",
                                field.name
                            );
                        }
                    } else if matches!(offset, 39 | 40 | 128 | 129) {
                        let (source, table) = match (page, revision) {
                            ("lower-memory.yaml", Rev::V5_0) => {
                                ("CMIS5p0_Third_Party_Spec", "Table 8-14")
                            }
                            ("lower-memory.yaml", Rev::V5_1) => {
                                ("CMIS5p1_Third_Party_Spec", "Table 8-14")
                            }
                            ("lower-memory.yaml", Rev::V5_2) => ("OIF-CMIS-05.2", "Table 8-15"),
                            (_, Rev::V5_0) => ("CMIS5p0_Third_Party_Spec", "Table 8-37"),
                            (_, Rev::V5_1) => ("CMIS5p1_Third_Party_Spec", "Table 8-37"),
                            (_, Rev::V5_2) => ("OIF-CMIS-05.2", "Table 8-38"),
                            _ => unreachable!("firmware rows start at 4.0"),
                        };
                        assert_eq!(
                            resolved.metadata.read_effect,
                            Some(ReadEffectMetadata::None)
                        );
                        let provenance = format!("{:?}", resolved.metadata.read_effect_provenance);
                        assert!(
                            provenance.contains(source) && provenance.contains(table),
                            "{provenance}"
                        );
                    } else {
                        assert_ne!(
                            resolved.metadata.read_effect,
                            Some(ReadEffectMetadata::None),
                            "{} at {revision:?}",
                            field.name
                        );
                    }
                }
            }
        }
    }

    // Bytes 159 and 160, the module and lane monitor advertisements with their
    // reserved bits, are independently source-qualified across all seven CMIS
    // editions.
    let page01 =
        openxcvr_codegen::parser::pages::load_page_schema(&root.join("page-01h-advertising.yaml"))
            .unwrap();
    let monitor_fields = |offset| -> Vec<_> {
        page01
            .fields
            .iter()
            .filter(|f| f.offset == Some(offset))
            .collect()
    };
    let names = |offset| -> Vec<_> {
        monitor_fields(offset)
            .iter()
            .map(|f| f.name.as_str())
            .collect()
    };
    assert_eq!(
        names(159),
        [
            "custom_mon_supported",
            "aux3_mon_supported",
            "aux2_mon_supported",
            "aux1_mon_supported",
            "vcc_mon_supported",
            "temp_mon_supported",
            "reserved_byte159_bits7_6_cmis40",
            "reserved_byte159_bits7_6_cmis53",
        ]
    );
    assert_eq!(
        names(160),
        [
            "tx_bias_current_scaling_factor",
            "rx_optical_power_mon_supported",
            "tx_optical_power_mon_supported",
            "tx_bias_mon_supported",
            "reserved_byte160_bits7_5_cmis53",
        ]
    );
    for (revision, source, section, table, pdf_pages) in [
        (
            Rev::V3_0,
            "CMIS3p0_Third_Party_Spec",
            "§1.7.4; §1.7.4.9",
            "Table 45",
            &[64u64, 71, 72][..],
        ),
        (
            Rev::V4_0,
            "CMIS4p0_Third_Party_Spec",
            "§8.4; §8.4.9",
            "Table 8-33",
            &[100u64, 106, 107][..],
        ),
        (
            Rev::V5_0,
            "CMIS5p0_Third_Party_Spec",
            "§8.4; §8.4.9",
            "Table 8-46",
            &[128u64, 134][..],
        ),
        (
            Rev::V5_1,
            "CMIS5p1_Third_Party_Spec",
            "§8.4; §8.4.9",
            "Table 8-46",
            &[144u64, 150][..],
        ),
        (
            Rev::V5_2,
            "OIF-CMIS-05.2",
            "§8.4; §8.4.9",
            "Table 8-47",
            &[147u64, 153][..],
        ),
        (
            Rev::V5_3,
            "OIF-CMIS-05.3",
            "§8.4; §8.4.9",
            "Table 8-52",
            &[168u64, 176][..],
        ),
        (
            Rev::V5_4,
            "OIF-CMIS-05.4",
            "§8.4; §8.4.9",
            "Table 8-53",
            &[195u64, 202][..],
        ),
    ] {
        for (offset, row) in [
            (159, "159 bits 7:0, including Reserved 7:6"),
            (160, "160 bits 7:0, including Reserved 7:5"),
        ] {
            let mut qualified = 0u8;
            for field in monitor_fields(offset) {
                if !applicable_revs(field, Rev::CMIS_ALL).contains(&revision) {
                    continue;
                }
                let resolved = resolve_field_for_rev(field, revision);
                assert_eq!(
                    resolved.metadata.read_effect,
                    Some(ReadEffectMetadata::None),
                    "{} at {revision:?}",
                    field.name
                );
                let cite = resolved
                    .metadata
                    .read_effect_provenance
                    .expect("provenance");
                assert_eq!(
                    cite["source"].as_str(),
                    Some(source),
                    "{} at {revision:?}",
                    field.name
                );
                assert_eq!(
                    cite["section"].as_str(),
                    Some(section),
                    "{} at {revision:?}",
                    field.name
                );
                assert_eq!(
                    cite["table"].as_str(),
                    Some(table),
                    "{} at {revision:?}",
                    field.name
                );
                assert_eq!(
                    cite["row"].as_str(),
                    Some(row),
                    "{} at {revision:?}",
                    field.name
                );
                let pages: Vec<_> = cite["pdf_page"]
                    .as_sequence()
                    .expect("pdf_page sequence")
                    .iter()
                    .map(|p| p.as_u64().expect("u64 pdf_page"))
                    .collect();
                assert_eq!(pages, pdf_pages, "{} at {revision:?}", field.name);
                assert!(
                    cite["basis"].as_str().is_some_and(|b| !b.is_empty()),
                    "{} at {revision:?}",
                    field.name
                );
                let bit = field.bit_offset.expect("bit_offset");
                let width = field.bit_width.expect("bit_width");
                let mask = (((1u16 << width) - 1) << bit) as u8;
                assert_eq!(qualified & mask, 0, "overlap at {revision:?}");
                qualified |= mask;
            }
            assert_eq!(qualified, 0xff, "{offset} at {revision:?}");
        }
    }

    for output in [emit_page(&page01), emit_page_per_rev(&page01, Rev::V5_3)] {
        assert!(output.contains("25..=38 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Static)"));
    }
    let output_v40 = emit_page_per_rev(&page01, Rev::V4_0);
    assert!(output_v40.contains(
        "31 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Static)"
    ));
    assert!(output_v40.contains("32 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Static)"));
    // CMIS 4.0 Table 8-34: only the two CDR bits of byte 161 are cited, so the
    // byte as a whole is still not qualified.
    assert!(output_v40.contains(
        "33 => ByteClassification::from_masks(0x03, 0x7c, 0x80, 0x00, &[ReadEffect::None], ChangeSource::Static)"
    ));
    assert!(!emit_page_per_rev(&page01, Rev::V3_0).contains("pub fn read_classifications()"));
    for revision in [Rev::V5_0, Rev::V5_1, Rev::V5_2, Rev::V5_4] {
        assert!(emit_page_per_rev(&page01, revision).contains("pub fn read_classifications()"));
    }
}

#[test]
fn cmis53_status_qualification_is_revision_isolated_and_requires_all_constituents() {
    use openxcvr_codegen::ir::{
        pages::ReadEffectMetadata,
        version::{applicable_revs, resolve_field_for_rev},
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema =
        openxcvr_codegen::parser::pages::load_page_schema(&root.join("cmis/lower-memory.yaml"))
            .unwrap();
    let names = [
        "reserved_module_status_cmis53",
        "module_state",
        "interrupt_deasserted",
    ];
    for name in names {
        let field = schema.fields.iter().find(|f| f.name == name).unwrap();
        let qualified = resolve_field_for_rev(field, Rev::V5_3);
        assert_eq!(
            qualified.metadata.read_effect,
            Some(ReadEffectMetadata::None)
        );
        let provenance = format!("{:?}", qualified.metadata.read_effect_provenance);
        assert!(provenance.contains("OIF-CMIS-05.3"), "{name}: {provenance}");
        assert!(provenance.contains("Table 8-6"), "{name}: {provenance}");
        assert_eq!(
            qualified.flags.as_ref().unwrap().is_dynamic,
            Some(name != names[0])
        );
        assert_eq!(qualified.flags.as_ref().unwrap().is_writable, Some(false));
        assert_eq!(
            qualified.flags.as_ref().unwrap().is_ever_writable,
            Some(false)
        );
        if name == names[0] {
            assert_eq!(
                applicable_revs(field, Rev::CMIS_ALL),
                [Rev::V5_3, Rev::V5_4].into_iter().collect()
            );
        } else {
            assert_eq!(
                resolve_field_for_rev(field, Rev::V4_0).metadata.read_effect,
                Some(ReadEffectMetadata::None)
            );
        }
        // Low-bit None cannot fake absent high-bit coverage: deleting any
        // one constituent must deny the physical byte.
        let mut missing = schema.clone();
        missing.fields.retain(|f| f.name != name);
        assert!(!emit_page(&missing).contains(
            " 3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
        ));
        let mut unknown = schema.clone();
        let uncertain = unknown.fields.iter_mut().find(|f| f.name == name).unwrap();
        uncertain.changed_in = None;
        uncertain.metadata.read_effect = Some(ReadEffectMetadata::Unknown);
        uncertain.metadata.read_effect_provenance = None;
        assert!(!emit_page(&unknown).contains(
            " 3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"
        ));
    }
    for (rev, source, table) in [
        (Rev::V5_0, "CMIS5p0_Third_Party_Spec", "Table 8-5"),
        (Rev::V5_1, "CMIS5p1_Third_Party_Spec", "Table 8-5"),
        (Rev::V5_2, "OIF-CMIS-05.2", "Table 8-6"),
        (Rev::V5_4, "OIF-CMIS-05.4", "Table 8-6"),
    ] {
        let reserved = if rev < Rev::V5_3 {
            "reserved_module_status_cmis50_to52"
        } else {
            names[0]
        };
        for name in [reserved, names[1], names[2]] {
            let field = schema.fields.iter().find(|f| f.name == name).unwrap();
            let resolved = resolve_field_for_rev(field, rev);
            assert_eq!(
                resolved.metadata.read_effect,
                Some(ReadEffectMetadata::None)
            );
            let provenance = format!("{:?}", resolved.metadata.read_effect_provenance);
            assert!(
                provenance.contains(source)
                    && provenance.contains(table.trim_start_matches("Table ")),
                "{rev:?} {name}: {provenance}"
            );
        }
        let output = emit_page_per_rev(&schema, rev);
        assert!(output.contains(
            "3 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::None], ChangeSource::Dynamic)"
        ));
    }
    let output = emit_page(&schema);
    assert!(!output.contains("pub reserved_module_status_cmis53:"));
    assert!(!output.contains("pub fn set_reserved_module_status_cmis53"));
    assert!(!output.contains("pub fn decode_reserved_module_status_cmis53"));
}
