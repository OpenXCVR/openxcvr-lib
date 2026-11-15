//! Every generated unified binding is a real catalog field at that revision.

use openxcvr::catalog;
use openxcvr::core::field_catalog::row_in_window;
use openxcvr::core::rev::{Family, Rev};
use openxcvr::generated::unified::{
    bindings, Area, Binding, Concept, ConceptKind, Counterpart, DateCode, EntryCode, Enumerated,
    FormFactor, Identity, Role, Standard, FAMILIES,
};

fn _identity_shape(
    i: &Identity,
) -> (
    &Standard,
    Option<&Enumerated<FormFactor>>,
    Option<&String>,
    Option<&DateCode>,
) {
    (
        &i.standard,
        i.form_factor.as_ref(),
        i.vendor_name.as_ref(),
        i.date_code.as_ref(),
    )
}

fn _date_code_shape(d: &DateCode) -> (Option<&u64>, Option<&u64>, Option<&u64>, Option<&String>) {
    (
        d.year.as_ref(),
        d.month.as_ref(),
        d.day.as_ref(),
        d.lot.as_ref(),
    )
}

fn unified_name(binding: &Binding, code: u64) -> Option<&str> {
    let entries = binding
        .entries
        .iter()
        .chain(binding.variants.iter().flat_map(|case| case.entries.iter()));
    for entry in entries {
        let hit = match entry.code {
            EntryCode::Single(value) => value == code,
            EntryCode::Range { start, end } => (start..=end).contains(&code),
        };
        if hit {
            return match entry.unified {
                Some(Counterpart::Value(name)) => Some(name),
                Some(Counterpart::None) | None => None,
            };
        }
    }
    None
}

#[test]
fn identity_shape_is_the_vocabulary() {
    let _ = _identity_shape;
    let _ = _date_code_shape;
}

#[test]
fn concept_names_round_trip_and_records_list_their_members() {
    let mut names = std::collections::BTreeSet::new();
    for concept in Concept::ALL {
        assert!(
            names.insert(concept.name()),
            "duplicate concept name {}",
            concept.name()
        );
        assert_eq!(Concept::from_name(concept.name()), Some(*concept));
        assert!(
            concept.area().concepts().contains(concept),
            "{} is missing from its area",
            concept.name()
        );
    }
    assert_eq!(Concept::from_name("not_a_concept"), None);
    assert_eq!(Concept::DateCodeYear.record(), Some(Concept::DateCode));
    assert_eq!(Concept::DateCode.record(), None);
    assert_eq!(
        Concept::DateCode.members(),
        &[
            Concept::DateCodeYear,
            Concept::DateCodeMonth,
            Concept::DateCodeDay,
            Concept::DateCodeLot,
        ]
    );
    assert_eq!(Area::Identity.name(), "identity");
    assert_eq!(Area::Identity.call(), "identity");
    assert!(Area::Identity.concepts().contains(&Concept::VendorName));
}

#[test]
fn every_binding_matches_the_family_catalog_at_its_revision() {
    assert!(!FAMILIES.is_empty(), "unified binding tables are empty");
    let families = [Family::Cmis, Family::Sff8636, Family::Sff8472];
    let mut checked = 0usize;
    for family in families {
        let catalog = catalog::family_catalog(family).expect("catalog");
        assert!(!catalog.supported_revs.is_empty());
        for rev in catalog.supported_revs {
            let rows = bindings(family, *rev)
                .unwrap_or_else(|| panic!("{family:?} {} has no binding table", rev.as_str()));
            for binding in rows {
                checked += 1;
                let matches = catalog
                    .rows
                    .iter()
                    .filter(|row| {
                        row.page_id == binding.page_id
                            && row.name == binding.field
                            && row_in_window(row, *rev)
                    })
                    .count();
                assert_eq!(
                    matches,
                    1,
                    "{family:?} {} {}.{} concept {} matched {matches} catalog rows",
                    rev.as_str(),
                    binding.page_id,
                    binding.field,
                    binding.concept.name(),
                );
                assert_eq!(
                    binding.role.is_some(),
                    binding.concept.composite().is_some(),
                    "{} role does not follow composite",
                    binding.concept.name()
                );
                let has_entries = !binding.entries.is_empty()
                    || binding.variants.iter().any(|case| !case.entries.is_empty());
                let expects = binding.concept.kind() == ConceptKind::Enumeration
                    || binding.role == Some(Role::Scale);
                assert_eq!(
                    has_entries,
                    expects,
                    "{family:?} {} {} entries",
                    rev.as_str(),
                    binding.concept.name()
                );
            }
            assert!(
                rows.iter()
                    .any(|binding| binding.concept == Concept::VendorName),
                "vendor_name is not bound at {family:?} {}",
                rev.as_str()
            );
        }
    }
    assert!(checked > 0, "no unified bindings were checked");
    assert!(bindings(
        Family::Cmis,
        Rev {
            family: Family::Cmis,
            major: 9,
            minor: 9
        }
    )
    .is_none());
}

#[test]
fn form_factor_codes_match_sff8024_and_date_code_is_bound() {
    let cmis = bindings(Family::Cmis, Rev::CMIS_5_3).expect("cmis 5.3 bindings");
    let cmis_form = cmis
        .iter()
        .find(|binding| binding.concept == Concept::FormFactor)
        .expect("cmis form_factor");
    assert_eq!(unified_name(cmis_form, 0x18), Some("qsfp_dd"));
    assert_eq!(unified_name(cmis_form, 0x19), Some("osfp"));

    let sff8636 = bindings(Family::Sff8636, Rev::SFF8636_2_5).expect("sff-8636 2.5 bindings");
    let sff8636_form = sff8636
        .iter()
        .find(|binding| binding.concept == Concept::FormFactor)
        .expect("sff-8636 form_factor");
    assert_eq!(unified_name(sff8636_form, 0x11), Some("qsfp28_sff8636"));

    let sff8472 = catalog::family_catalog(Family::Sff8472).expect("sff-8472");
    for rev in sff8472.supported_revs {
        let rows = bindings(Family::Sff8472, *rev).expect("sff-8472 bindings");
        for concept in [
            Concept::DateCodeYear,
            Concept::DateCodeMonth,
            Concept::DateCodeDay,
            Concept::DateCodeLot,
        ] {
            assert!(
                rows.iter().any(|binding| binding.concept == concept),
                "{} is not bound at {}",
                concept.name(),
                rev.as_str()
            );
        }
    }
}
