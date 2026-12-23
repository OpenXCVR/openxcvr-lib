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
                assert!(
                    binding.role.is_none() || binding.concept.composite().is_some(),
                    "{} has a role but is not composite",
                    binding.concept.name()
                );
                let has_entries = !binding.entries.is_empty()
                    || binding.variants.iter().any(|case| !case.entries.is_empty());
                // SFF-8472 12.3–12.5a Table 5-3 advertises a set of media
                // claims, not one scalar code. All other enumerations and
                // scale operands still require enum entries.
                // SFF-8636 Table 6-20 entries already name a media class, so
                // the technology over the same code is stated as claims too.
                let expects_evidence = (family == Family::Sff8472
                    && *rev >= Rev::SFF8472_12_3
                    && binding.concept == Concept::MediaType)
                    || (family == Family::Sff8636 && binding.concept == Concept::MediaTechnology);
                // Application IDs stay raw counts, but their source tables
                // provide a name when the code and edition allow one.
                let application_id = matches!(
                    binding.concept,
                    Concept::ApplicationsHostInterfaceCode
                        | Concept::ApplicationsMediaInterfaceCode
                );
                // The raw power class codes are labelled with the class each one
                // denotes, which must be the code plus the binding's offset.
                let power_class = binding.concept == Concept::PowerClass;
                if power_class {
                    assert_eq!(binding.entries.len(), 8);
                    for entry in binding.entries {
                        let EntryCode::Single(code) = entry.code else {
                            panic!("power class range")
                        };
                        let class = code + u64::from(binding.count_offset);
                        assert_eq!(entry.name, format!("power_class_{class}"));
                    }
                } else {
                    assert_eq!(binding.count_offset, 0);
                }
                let expects_entries = (binding.concept.kind() == ConceptKind::Enumeration
                    || binding.role == Some(Role::Scale)
                    || application_id
                    || power_class)
                    && !expects_evidence;
                let description = format!("{family:?} {} {}", rev.as_str(), binding.concept.name());
                assert_eq!(
                    !binding.evidence.is_empty(),
                    expects_evidence,
                    "{description} evidence"
                );
                if binding.concept.kind() == ConceptKind::Flag {
                    // A Boolean field may also label 0 and 1 in the family
                    // schema. Unified status decodes the Boolean, not the label.
                    assert!(binding.variants.is_empty(), "{description}");
                    assert!(
                        binding
                            .entries
                            .iter()
                            .all(|entry| matches!(entry.code, EntryCode::Single(0 | 1))),
                        "{description} Boolean entries"
                    );
                } else {
                    assert_eq!(has_entries, expects_entries, "{description} entries");
                }
                if expects_evidence {
                    assert!(
                        binding.variants.is_empty() && binding.discriminator.is_none(),
                        "{description} must not choose a scalar variant"
                    );
                }
            }
            let mut concepts: Vec<Concept> = rows.iter().map(|binding| binding.concept).collect();
            concepts.sort_by_key(|concept| concept.name());
            concepts.dedup();
            for concept in concepts {
                let group: Vec<_> = rows
                    .iter()
                    .filter(|binding| binding.concept == concept)
                    .collect();
                let directs = group
                    .iter()
                    .filter(|binding| binding.role.is_none())
                    .count();
                if concept.composite().is_none() {
                    assert_eq!(
                        directs,
                        group.len(),
                        "{family:?} {} {} is not composite",
                        rev.as_str(),
                        concept.name()
                    );
                    continue;
                }
                // One direct form, or the composed roles, never both.
                assert!(
                    (directs == 1 && group.len() == 1) || directs == 0,
                    "{family:?} {} {} mixes a direct form with composed roles",
                    rev.as_str(),
                    concept.name()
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

#[test]
fn application_members_bind_revisioned_basic_and_normalized_slot_groups() {
    use catalog::{FieldQuery, LaneSelection};
    for family in [Family::Cmis, Family::Sff8472, Family::Sff8636] {
        for &rev in catalog::family_catalog(family).unwrap().supported_revs {
            let bound: Vec<_> = bindings(family, rev)
                .unwrap()
                .iter()
                .filter(|b| b.concept.record() == Some(Concept::Applications))
                .collect();
            if family != Family::Cmis {
                assert!(bound.is_empty(), "{rev:?}");
                continue;
            }
            let normalized = rev >= Rev::CMIS_5_3;
            let groups = rev == Rev::CMIS_5_4;
            assert_eq!(
                bound.len(),
                8 + 4 * usize::from(normalized) + 3 * usize::from(groups),
                "{rev:?}"
            );
            let mut pages = vec![("CmisLowerMemory", 8, 0), ("CmisPage01hAdvertising", 7, 1)];
            if normalized {
                pages.push(("CmisPage1ChNormalizedApplicationDescriptors", 15, 0x1c));
            }
            for member in [
                Concept::ApplicationsHostInterfaceCode,
                Concept::ApplicationsMediaInterfaceCode,
                Concept::ApplicationsHostLaneCount,
                Concept::ApplicationsMediaLaneCount,
            ] {
                for &(id, n, page) in &pages {
                    let rows: Vec<_> = bound
                        .iter()
                        .filter(|b| b.concept == member && b.page_id == id)
                        .collect();
                    let [binding] = rows.as_slice() else {
                        panic!("{rev:?} {id} must bind {member:?} once")
                    };
                    let entries = catalog::resolve(
                        rev,
                        &FieldQuery {
                            pattern: binding.field,
                            lane: LaneSelection::All,
                            page: Some(id),
                            bank: 0,
                        },
                    )
                    .unwrap();
                    assert_eq!(entries.len(), n);
                    for (slot, entry) in entries.iter().enumerate() {
                        assert_eq!(entry.lane, Some(slot as u16 + 1));
                        assert_eq!(entry.range().page, page);
                    }
                }
            }
        }
    }
}
