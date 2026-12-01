//! The generated matrix describes edition support, not a module's advertisement.
#[allow(dead_code)]
#[path = "support/independent.rs"]
mod independent;

use independent::{family_name, fixtures};
use openxcvr::{
    core::rev::{Family, Rev},
    xcvr::{
        json, open_path,
        pure::{Reason, Support},
        Concept, ErrorKind, OpenOptions,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn matrix(doc: &str, family: Family) -> BTreeMap<(&str, &str), bool> {
    let heading = format!("## {}", family_name(family).to_ascii_uppercase());
    let mut rows = doc
        .lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter(|line| line.starts_with('|'))
        .map(|line| line.trim_matches('|').split('|').map(str::trim));
    let mut header = rows.next().expect("family table header");
    assert_eq!(header.next(), Some("Concept"));
    let revisions: Vec<_> = header.collect();
    assert_eq!(
        revisions,
        Rev::known_for(family)
            .iter()
            .map(Rev::as_str)
            .collect::<Vec<_>>()
    );
    let mut cells = BTreeMap::new();
    for mut row in rows.skip(1) {
        let name = row.next().unwrap().trim_matches('`');
        assert_eq!(row.clone().count(), revisions.len(), "{heading}: {name}");
        for (revision, cell) in revisions.iter().copied().zip(row) {
            let provided = match cell {
                "yes" | "selector-acquired" | "yes + selector-acquired" => true,
                "—" => false,
                _ => panic!("{heading} {revision} {name}: invalid cell {cell:?}"),
            };
            assert!(cells.insert((revision, name), provided).is_none());
        }
    }
    assert_eq!(cells.len(), revisions.len() * Concept::ALL.len());
    cells
}

#[test]
fn support_matrix_matches_all_capture_capabilities() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let doc = fs::read_to_string(root.join("docs/reference/unified/support-matrix.md")).unwrap();
    let mut disagreements = Vec::new();
    for family in [Family::Cmis, Family::Sff8636, Family::Sff8472] {
        let cells = matrix(&doc, family);
        let mut exact_revisions = BTreeSet::new();
        for fixture in fixtures(family) {
            let stem = fixture.stem.file_name().unwrap().to_str().unwrap();
            let opts = OpenOptions::default();
            let mut module = match open_path(&fixture.stem, opts) {
                Ok(module) => module,
                Err(error) => {
                    assert_eq!(error.kind(), ErrorKind::UnknownRevision, "{stem}");
                    if family == Family::Cmis || fixture.revision_byte() != 0 {
                        let golden = root.join(format!(
                            "tests/golden/unified/{}/{stem}.open-error.json",
                            family_name(family)
                        ));
                        assert_eq!(fs::read_to_string(golden).unwrap(), json::error(&error));
                        continue;
                    }
                    open_path(&fixture.stem, opts.with_assume_nearest_revision(true)).unwrap()
                }
            };
            let standard = module.standard();
            let revision = standard.decoded_revision.as_str();
            if !standard.assumed {
                exact_revisions.insert(revision.clone());
            }
            let caps = module
                .capabilities()
                .unwrap_or_else(|e| panic!("{stem}: {e:?}"));
            assert_eq!(caps.len(), Concept::ALL.len(), "{stem}");
            for cap in caps {
                let name = cap.concept.name();
                let provided = cells[&(revision.as_str(), name)];
                let disagrees = match cap.support {
                    Support::Supported => !provided,
                    // Only an exact-edition refusal establishes that the
                    // matrix must not provide the concept. Advertisement
                    // and supplied bytes can differ between physical modules.
                    Support::Unsupported(Reason::FamilyHasNone | Reason::RevisionHasNone) => {
                        provided && !cap.standard.assumed
                    }
                    Support::Unsupported(_) => false,
                };
                if disagrees {
                    disagreements.push(format!(
                        "{stem}: {} {revision} {name}: matrix provided={provided}, capability {:?}",
                        family_name(family),
                        cap.support
                    ));
                }
            }
        }
        for revision in Rev::known_for(family) {
            assert!(
                exact_revisions.contains(&revision.as_str()),
                "no exact capture for {revision:?}"
            );
        }
    }
    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
}
