//! Revision coverage and independent construction-record identity witnesses.
use openxcvr::{
    core::rev::{Family, Rev},
    xcvr::{json, open_path, Area, ErrorKind, OpenOptions},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

fn corpus() -> PathBuf {
    std::env::var_os("OPENXCVR_REVISION_WALK_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures"))
}

// The same suffix grammar as open_path: select one file per stem, including
// captures whose first supplied slice is an upper page rather than lower/A0h.
fn opening_files(dir: &Path) -> BTreeMap<String, PathBuf> {
    let mut files = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    files.sort();
    let mut stems = BTreeMap::new();
    for path in files {
        let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(".bin"))
        else {
            continue;
        };
        let Some((stem, label)) = name.rsplit_once('.') else {
            continue;
        };
        let page = label
            .strip_prefix("page-")
            .and_then(|s| s.strip_suffix('h'));
        if matches!(label, "lower" | "a0h" | "a2h")
            || page.is_some_and(|s| {
                s.len() == 2
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            stems.entry(stem.to_string()).or_insert(path);
        }
    }
    stems
}

fn walk(root: &Path) -> Result<(), String> {
    let mut covered = Vec::new();
    for family in ["cmis", "sff-8636", "sff-8472"] {
        let dir = root.join(family);
        let files = opening_files(&dir);
        // An orphaned record must not silently drop out of the correctness walk.
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if let Some(stem) = path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .strip_suffix(".construction.json")
            {
                if !files.contains_key(stem) {
                    return Err(format!(
                        "{family}/{stem}: construction record has no fixture"
                    ));
                }
            }
        }
        for (stem, path) in files {
            let subject = format!("{family}/{stem}");
            let record_path = dir.join(format!("{stem}.construction.json"));
            let mut handle = match open_path(&path, OpenOptions::default()) {
                Ok(handle) => handle,
                Err(error)
                    if error.kind() == ErrorKind::UnknownRevision && !record_path.exists() =>
                {
                    continue
                }
                Err(error) => return Err(format!("{subject}: open: {error:?}")),
            };
            let standard = handle.standard();
            if standard.assumed {
                return Err(format!("{subject}: assumed revision {standard:?}"));
            }
            let identity = handle
                .identity()
                .map_err(|e| format!("{subject}: identity under {standard:?}: {e:?}"))?;
            covered.push(standard.decoded_revision);
            if record_path.exists() {
                let record: Value =
                    serde_json::from_slice(&std::fs::read(record_path).unwrap()).unwrap();
                let actual_standard: Value =
                    serde_json::from_str(&json::standard(standard).unwrap()).unwrap();
                for key in ["family", "reported_revision", "decoded_revision"] {
                    if actual_standard[key] != record[key] {
                        return Err(format!(
                            "{subject}: {key}: expected {}, actual {}",
                            record[key], actual_standard[key]
                        ));
                    }
                }
                let actual: Value = serde_json::from_str(
                    &json::area(Area::Identity, identity.standard, &identity.values()).unwrap(),
                )
                .unwrap();
                for (concept, expected) in record["expected_identity"].as_object().unwrap() {
                    let actual_value = concept
                        .split('.')
                        .fold(&actual["values"], |v, member| &v[member]);
                    if actual_value != expected {
                        return Err(format!("{subject}: identity.{concept}: expected {expected}, actual {actual_value}; source {}", record["citations"][concept]));
                    }
                }
            }
        }
    }
    let missing = [Family::Cmis, Family::Sff8636, Family::Sff8472]
        .into_iter()
        .flat_map(Rev::known_for)
        .filter(|rev| !covered.contains(rev))
        .map(|rev| format!("{:?} {}", rev.family, rev.as_str()))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!("uncovered revisions: {}", missing.join(", ")));
    }
    Ok(())
}

#[test]
fn every_known_revision_decodes_and_matches_construction() {
    if let Err(error) = walk(&corpus()) {
        panic!("{error}");
    }
}
