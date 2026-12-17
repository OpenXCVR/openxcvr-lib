//! Raw page encoders are independent of permission to write a module.
use openxcvr_cmis::generated::{
    self, catalog::CATALOG, union::CmisPage14hDiagnosticsResults, CmisPage13hDiagnosticsControl,
};
use openxcvr_core::field_catalog::{resolve, AccessKind, CatalogError, FieldQuery, LaneSelection};
use openxcvr_core::types::management::operations::{
    validate_write, AccessDecision, ByteAccess, WriteRefusal, WriteRequest,
};
use openxcvr_core::types::management::{Range, ReadEffect};
use openxcvr_core::Rev;

fn check_encoder<const N: usize>(
    encode: fn(&mut [u8; 128], [u8; N]),
    decode: fn(&[u8; 128]) -> [u8; N],
    offset: usize,
) {
    let mut buf = [0xa5; 128];
    let value = std::array::from_fn(|i| 0xf0 | i as u8);
    encode(&mut buf, value);
    let mut expected = [0xa5; 128];
    expected[offset..offset + N].copy_from_slice(&value);
    assert_eq!(buf, expected);
    assert_eq!(decode(&buf), value);
}

#[test]
fn page13_monolithic_encoder_preserves_the_rest_of_the_buffer() {
    check_encoder(
        CmisPage13hDiagnosticsControl::set_custom_diagnostics_control,
        |buf| CmisPage13hDiagnosticsControl::decode(buf).custom_diagnostics_control,
        196 - 128,
    );
}

#[test]
fn page14_monolithic_and_revision_encoders_preserve_the_rest_of_the_buffer() {
    check_encoder(
        CmisPage14hDiagnosticsResults::set_custom_diagnostics_selection,
        |buf| CmisPage14hDiagnosticsResults::decode(buf).custom_diagnostics_selection,
        130 - 128,
    );
    macro_rules! check_revision {
        ($($rev:ident),+ $(,)?) => {
            $(
                check_encoder(
                    generated::$rev::CmisPage14hDiagnosticsResults::set_custom_diagnostics_selection,
                    |buf| generated::$rev::CmisPage14hDiagnosticsResults::decode(buf)
                        .custom_diagnostics_selection,
                    130 - 128,
                );
            )+
        };
    }
    check_revision!(v4_0, v5_0, v5_1, v5_2, v5_3, v5_4);
    let v3 = include_str!("../../src/generated/v3_0/CmisPage14hDiagnosticsResults.rs");
    assert!(!v3.contains("custom_diagnostics_selection"));
}

#[test]
fn actual_catalog_refuses_custom_module_writes_without_io() {
    for (name, page_label, page, offset, len) in [
        ("custom_diagnostics_control", "13h", 0x13, 196, 10),
        ("custom_diagnostics_selection", "14h", 0x14, 130, 2),
    ] {
        let query = FieldQuery {
            pattern: name,
            lane: LaneSelection::Unspecified,
            page: Some(page_label),
            bank: 1,
        };
        for &revision in CATALOG.supported_revs {
            let resolved = resolve(&CATALOG, revision, &query);
            if revision == Rev::CMIS_3_0 && page == 0x14 {
                assert!(matches!(resolved, Err(CatalogError::NoMatch { .. })));
                continue;
            }
            // Page 13h already resolves at 3.0 in the legacy catalog. This
            // checks continued refusal, not a claim that CMIS 3.0 defines it.
            let entries = resolved.unwrap();
            let [entry] = entries.as_slice() else {
                panic!("expected one catalog entry for {revision:?} {name}");
            };
            let range = entry.range();
            assert_eq!(
                range,
                Range {
                    address: 0x50,
                    bank: 1,
                    page,
                    offset,
                    len
                }
            );
            assert_eq!(entry.row.access, AccessKind::Unknown);
            assert_eq!(entry.row.read_effects, &[ReadEffect::Unknown]);
            let descriptor = vec![
                ByteAccess {
                    access: entry.row.access
                };
                usize::from(range.len)
            ];
            assert_eq!(
                validate_write(&WriteRequest { range }, &descriptor),
                AccessDecision::Refused(WriteRefusal::UnknownAccessByte { offset }),
                "{revision:?} {name}"
            );
        }
    }
}
