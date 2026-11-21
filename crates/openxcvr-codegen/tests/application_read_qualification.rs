//! Every constituent carries its own revision's read-effect authority.
use openxcvr_codegen::{
    ir::{
        pages::ReadEffectMetadata,
        version::{applicable_revs, resolve_field_for_rev, Rev},
    },
    parser::pages::load_page_schema,
};

#[test]
fn lower_application_constituents_have_revision_local_authority_only() {
    let schema = load_page_schema(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schemas/cmis/lower-memory.yaml"),
    )
    .unwrap();
    for (rev, source) in [
        (Rev::V3_0, "CMIS 3.0 (CMIS3p0_Third_Party_Spec)"),
        (Rev::V4_0, "CMIS 4.0 (CMIS4p0_Third_Party_Spec)"),
        (Rev::V5_0, "CMIS 5.0 (CMIS5p0_Third_Party_Spec)"),
        (Rev::V5_1, "CMIS 5.1 (CMIS5p1_Third_Party_Spec)"),
        (Rev::V5_2, "OIF-CMIS-05.2"),
        (Rev::V5_3, "OIF-CMIS-05.3"),
        (Rev::V5_4, "OIF-CMIS-05.4"),
    ] {
        let mut coverage = [0u8; 33];
        let mut constituents = 0;
        for field in &schema.fields {
            if !applicable_revs(field, Rev::CMIS_ALL).contains(&rev) {
                continue;
            }
            let resolved = resolve_field_for_rev(field, rev);
            let bits = resolved.bit_coverage().unwrap();
            if !bits.iter().any(|(b, _)| (85..=117).contains(b)) {
                continue;
            }
            assert!(bits.iter().all(|(b, _)| (85..=117).contains(b)));
            let media_type = field.name == "media_type";
            if media_type {
                assert_eq!(
                    bits,
                    std::collections::BTreeMap::from([(85, 0xff)]),
                    "MediaType {rev:?}"
                );
            } else {
                assert!(bits.iter().all(|(b, _)| (86..=117).contains(b)));
            }
            constituents += bits.len();
            for (byte, mask) in bits {
                coverage[(byte - 85) as usize] |= mask;
            }

            let metadata = &resolved.metadata;
            if rev == Rev::V3_0 && !media_type {
                // The byte-85 citation grants no authority to descriptor bits.
                assert_eq!(
                    metadata.read_effect,
                    Some(ReadEffectMetadata::Unknown),
                    "{} {rev:?}",
                    field.name
                );
                assert!(
                    metadata
                        .read_effect_provenance
                        .as_ref()
                        .is_none_or(serde_norway::Value::is_null),
                    "{} {rev:?}",
                    field.name
                );
                continue;
            }
            let flat_gid = field.name == "host_interface_gid_flat_app";
            if rev == Rev::V5_4 && !media_type && !flat_gid {
                // The inherited classic-byte census has independent citations
                // through 5.3; the new conditional flat GID is 5.4-only.
                continue;
            }
            if flat_gid {
                assert_eq!(rev, Rev::V5_4);
                assert!(resolved.present_when.is_some());
            }
            assert_eq!(
                metadata.read_effect,
                Some(ReadEffectMetadata::None),
                "{} {rev:?}",
                field.name
            );
            let provenance = metadata.read_effect_provenance.as_ref().unwrap();
            assert_eq!(
                provenance["source"].as_str(),
                Some(source),
                "{} {rev:?}",
                field.name
            );
            for key in ["section", "table", "row", "basis"] {
                assert!(!provenance[key].as_str().unwrap().is_empty());
            }
            let page = &provenance["pdf_page"];
            assert!(
                page.as_u64().is_some_and(|p| p > 0)
                    || page.as_sequence().is_some_and(|p| !p.is_empty())
            );
            if rev == Rev::V3_0 {
                assert_eq!(provenance["section"].as_str(), Some("§1.7.2.7"));
                assert_eq!(provenance["table"].as_str(), Some("Tables 25 and 26"));
                assert_eq!(provenance["row"].as_str(), Some("85 Module Type Encoding"));
                assert_eq!(page.as_u64(), Some(53));
            }
        }
        // MediaType and 8 * 5 classic constituents, plus eight qualified
        // conditional interpretations of 5.4 flat descriptor byte 3.
        assert_eq!(constituents, 41 + 8 * usize::from(rev == Rev::V5_4));
        assert_eq!(coverage, [0xff; 33]);
    }
}
