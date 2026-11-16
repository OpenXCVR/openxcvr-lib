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

/// A fixture whose purpose is a malformed payload, pinned to its exact outcome.
struct Pinned {
    subject: &'static str,
    /// The opened standard as canonical JSON members: family, reported, decoded.
    standard: (&'static str, u8, &'static str),
    /// The identity read's error kind and structured subject.
    identity_error: (ErrorKind, &'static str),
}

/// `cmis/fboss-cmis-anomalous-qsfpdd-400g-cr8` starts `18 05 80`: a CMIS capture
/// whose revision byte 0x05 is no CMIS revision (tests/fixtures/cmis/README.md;
/// its golden is the CMIS decoders' rejection). The unified API chooses the family
/// exactly as `dispatch_identifier` does: QSFP-DD with byte 1 below 0x40 and not
/// 0x30 is the legacy SFF-8636 map, where 0x05 is SFF-8636 1.5. So the open
/// succeeds and the identity read fails on the date code instead of returning
/// values. This pins today's routing and that failure; it does not endorse the
/// bytes as SFF-8636, and the fixture counts toward no revision's coverage.
const PINNED: &[Pinned] = &[Pinned {
    subject: "cmis/fboss-cmis-anomalous-qsfpdd-400g-cr8",
    standard: ("sff-8636", 0x05, "1.5"),
    identity_error: (ErrorKind::InvalidData, "date_code.year"),
}];

fn check_pinned(pin: &Pinned, path: &Path) -> Result<(), String> {
    let subject = pin.subject;
    let mut handle = open_path(path, OpenOptions::default())
        .map_err(|e| format!("{subject}: pinned fixture: open: {e:?}"))?;
    let standard = handle.standard();
    let actual: Value = serde_json::from_str(&json::standard(standard).unwrap()).unwrap();
    let (family, reported, decoded) = pin.standard;
    if actual["family"] != family
        || actual["reported_revision"] != reported
        || actual["decoded_revision"] != decoded
        || actual["assumed"] != false
    {
        return Err(format!("{subject}: pinned fixture: opened as {actual}"));
    }
    match handle.identity() {
        Err(e) if (e.kind(), e.subject()) == (pin.identity_error.0, Some(pin.identity_error.1)) => {
            Ok(())
        }
        Err(e) => Err(format!("{subject}: pinned fixture: identity error {e:?}")),
        Ok(_) => Err(format!(
            "{subject}: pinned fixture: identity read succeeded"
        )),
    }
}

fn walk(root: &Path) -> Result<(), String> {
    let mut covered = Vec::new();
    let mut pinned_seen = Vec::new();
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
            // Before the UnknownRevision allowance, so a changed open outcome
            // cannot slip past the pin.
            if let Some(pin) = PINNED.iter().find(|pin| pin.subject == subject) {
                if record_path.exists() {
                    return Err(format!(
                        "{subject}: a pinned fixture has a construction record"
                    ));
                }
                check_pinned(pin, &path)?;
                pinned_seen.push(pin.subject);
                continue;
            }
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
    if let Some(pin) = PINNED
        .iter()
        .find(|pin| !pinned_seen.contains(&pin.subject))
    {
        return Err(format!("{}: pinned fixture is missing", pin.subject));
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
