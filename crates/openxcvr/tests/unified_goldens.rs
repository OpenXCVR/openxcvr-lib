//! Unified canonical-JSON goldens, one per fixture and area (spec §9 Parity).
//!
//! The corpus under `tests/golden/unified/` is generated output of the Rust
//! core, never hand-written: `tools/regen-unified-goldens.sh` writes it, and
//! this file running normally (the verification command in the repository
//! validation list) is the read-only check — a missing, extra or stale golden
//! fails. Each language's wrapper opens the same fixture, serializes its typed
//! result back to canonical JSON and compares these exact bytes; nothing here
//! is edited to make a test pass.
//!
//! Corpus rule, derived from the fixtures as they grow: every capture opens
//! strictly, except that an SFF capture whose compliance byte is 0x00
//! (unspecified) opens only under the explicit `assume_nearest_revision`
//! opt-in, and a capture the core refuses (an unknown revision such as the
//! anomalous CMIS 0x05 byte) contributes the typed strict-open error instead
//! of an area result. SFF-8472 byte 5 is the defined 11.0 revision, not an
//! anomalous one; only the open result decides.
// Fixture discovery is shared with the §9 correctness test; this binary
// uses only the corpus walk, so its family-oracle helpers stay unused here.
#[allow(dead_code)]
#[path = "support/independent.rs"]
mod independent;

#[path = "../src/xcvr/json/control_plan.rs"]
mod control_wire;

#[path = "support/procedure_goldens.rs"]
mod procedure_goldens;

use independent::{family_name, fixtures, Fixture};
use openxcvr::{
    core::{
        rev::{Family, Rev},
        transport::Transport,
    },
    xcvr::controls::ControlLanes,
    xcvr::{json, open_path, Area, Concept, ErrorKind, OpenOptions, Page, Standard, Value, Xcvr},
    ModuleError,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// `tools/regen-unified-goldens.sh` sets this to `write`.
const WRITE_MODE: &str = "OPENXCVR_UNIFIED_GOLDENS";

fn golden_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/unified")
}

/// The canonical bytes this fixture contributes to the corpus.
enum Outcome {
    /// One result per implemented area, from the same open.
    Opened {
        areas: Vec<(Area, String)>,
        summary: String,
    },
    /// The typed error of the refused strict open.
    Rejected(String),
}

fn opened(mut handle: Xcvr, context: &str) -> Outcome {
    let standard = handle.standard();
    let identity = handle
        .identity()
        .unwrap_or_else(|e| panic!("{context}: expected identity, actual {e:?}"));
    let media = handle
        .media()
        .unwrap_or_else(|e| panic!("{context}: expected media, actual {e:?}"));
    let encode = |area: Area, provenance, values: &[(Concept, Value)]| {
        assert_eq!(
            provenance,
            standard,
            "{context}: {} must retain the open's provenance",
            area.name()
        );
        json::area(area, provenance, values)
            .unwrap_or_else(|e| panic!("{context}: expected {} JSON, actual {e:?}", area.name()))
    };
    let readings = match handle.readings() {
        Ok(readings) => encode(Area::Readings, readings.standard, &readings.values()),
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected readings error {e:?}"),
    };
    let health = match handle.health() {
        Ok(health) => encode(Area::Health, health.standard, &health.values()),
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected health error {e:?}"),
    };
    let status = match handle.status() {
        Ok(result) => encode(Area::Status, result.standard, &result.values()),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Unsupported
                    | ErrorKind::NotSupplied
                    | ErrorKind::StateChangingRead
                    | ErrorKind::InvalidData
            ) =>
        {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected status error {e:?}"),
    };
    let latched_flags = match handle.latched_flags() {
        Ok(result) => encode(Area::LatchedFlags, result.standard, &result.values()),
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected latched flags error {e:?}"),
    };
    let vdm = match handle.vdm() {
        Ok(result) => encode(Area::Monitoring, result.standard, &result.values()),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Unsupported | ErrorKind::NotSupplied | ErrorKind::StateChangingRead
            ) =>
        {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected monitoring error {e:?}"),
    };
    let firmware = match handle.firmware() {
        Ok(result) => encode(Area::Firmware, result.standard, &result.values()),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Unsupported | ErrorKind::NotSupplied | ErrorKind::StateChangingRead
            ) =>
        {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected firmware error {e:?}"),
    };
    let summary = match handle.summary() {
        Ok(value) => {
            json::summary(&value).unwrap_or_else(|e| panic!("{context}: summary encoding: {e:?}"))
        }
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Unsupported
                    | ErrorKind::NotSupplied
                    | ErrorKind::StateChangingRead
                    | ErrorKind::InvalidData
            ) =>
        {
            json::error(&e)
        }
        Err(e) => panic!("{context}: unexpected summary error {e:?}"),
    };
    Outcome::Opened {
        summary,
        areas: vec![
            (
                Area::Identity,
                encode(Area::Identity, identity.standard, &identity.values()),
            ),
            (
                Area::Media,
                encode(Area::Media, media.standard, &media.values()),
            ),
            (Area::Readings, readings),
            (Area::Health, health),
            (Area::Status, status),
            (Area::LatchedFlags, latched_flags),
            (Area::Monitoring, vdm),
            (Area::Firmware, firmware),
        ],
    }
}

fn outcome(fixture: &Fixture) -> Outcome {
    let context = format!(
        "{} ({} revision byte 0x{:02X})",
        fixture.stem.display(),
        family_name(fixture.family),
        fixture.revision_byte()
    );
    match open_path(&fixture.stem, OpenOptions::default()) {
        Ok(handle) => {
            assert!(
                !handle.standard().assumed,
                "{context}: a strict open never assumes"
            );
            opened(handle, &context)
        }
        Err(error) => {
            assert_eq!(
                error.kind(),
                ErrorKind::UnknownRevision,
                "{context}: unexpected strict open failure"
            );
            // 0x00 is a defined "unspecified compliance" code in both SFF
            // families: successful decoding requires the explicit opt-in of
            // spec §3. Every other unknown revision is refused outright.
            let unspecified = fixture.family != Family::Cmis && fixture.revision_byte() == 0;
            if unspecified {
                let handle = open_path(
                    &fixture.stem,
                    OpenOptions::default().with_assume_nearest_revision(true),
                )
                .unwrap_or_else(|e| panic!("{context}: expected opt-in open, actual {e:?}"));
                assert!(
                    handle.standard().assumed,
                    "{context}: unspecified compliance must decode as assumed"
                );
                opened(handle, &context)
            } else {
                Outcome::Rejected(json::error(&error))
            }
        }
    }
}

// The area corpus still walks every fixture. These three explicit cases add
// low-level output shapes, refusals, and whole-window truncation behavior.
fn low_level_goldens(fixture: &Fixture, stem: &str) -> Vec<(&'static str, String)> {
    let (name, page) = match stem {
        "fboss-cmis-5-3-osfp-800g-zr-bias-reserved" => ("module_state_changed_flag", Page::Lower),
        "synthetic-sff8636-rev2-12" => ("data_not_ready", Page::Lower),
        "synthetic-sff8472-rev12-5" => ("vendor_name", Page::A2),
        _ => return vec![],
    };
    let mut handle =
        open_path(&fixture.stem, OpenOptions::default()).expect("strict low-level fixture open");
    let canonical = |value: Result<String, _>| value.unwrap_or_else(|error| json::error(&error));
    vec![
        (
            "field",
            canonical(handle.field(name, None).and_then(|v| json::field(&v))),
        ),
        (
            "field_clearing",
            canonical(
                handle
                    .field_clearing(name, None)
                    .and_then(|v| json::field(&v)),
            ),
        ),
        (
            "raw_page",
            canonical(handle.raw_page(0, page).and_then(|v| json::raw_page(&v))),
        ),
        (
            "raw_page_clearing",
            canonical(
                handle
                    .raw_page_clearing(0, page)
                    .and_then(|v| json::raw_page(&v)),
            ),
        ),
        (
            "family",
            canonical(handle.family_pages().and_then(|v| json::page_set(&v))),
        ),
        (
            "family_clearing",
            canonical(
                handle
                    .family_pages_clearing()
                    .and_then(|v| json::page_set(&v)),
            ),
        ),
    ]
}

// Deliberately synthetic wire bytes: the control registers are not reliable
// test targets in captures, which can already have the requested value.
struct ControlModule(BTreeMap<(u8, u8, u8, u8), u8>);
impl Transport for ControlModule {
    fn read(&mut self, a: u8, p: u8, b: u8, o: u8, dest: &mut [u8]) -> Result<(), ModuleError> {
        assert!(
            self.0
                .keys()
                .any(|&(addr, page, bank, _)| (addr, page, bank) == (a, p, b)),
            "unexpected read: {a}/{p}/{b}/{o}"
        );
        for (i, byte) in dest.iter_mut().enumerate() {
            *byte = self.0.get(&(a, p, b, o + i as u8)).copied().unwrap_or(0);
        }
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("planning must not write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("planning must not probe")
    }
}

fn control_goldens(family: Family) -> Vec<(&'static str, String)> {
    type Cell = ((u8, u8, u8, u8), u8);
    type Readbacks = [Option<(&'static [u8], &'static [u8])>; 3];
    let (cells, readbacks): (&[Cell], Readbacks) = match family {
        Family::Cmis => (
            &[
                ((0x50, 0, 0, 0), 0x18),
                ((0x50, 0, 0, 1), 0x53),
                ((0x50, 0, 0, 3), 6),
                ((0x50, 0, 0, 26), 0x70),
                ((0x50, 1, 0, 142), 1),
                ((0x50, 1, 0, 155), 2),
                ((0x50, 0x10, 0, 130), 5),
                ((0x50, 0x10, 1, 130), 8),
            ],
            [
                Some((&[5, 8], &[255, 255])),
                Some((&[0x70], &[0x60])),
                Some((&[0x70, 6], &[0x40, 6])),
            ],
        ),
        Family::Sff8636 => (
            &[
                ((0x50, 0, 0, 0), 0x11),
                ((0x50, 0, 0, 1), 0x0a),
                ((0x50, 0, 0, 86), 0xa5),
                ((0x50, 0, 0, 93), 3),
                ((0x50, 0, 0, 195), 0x10),
                ((0x50, 0, 0, 221), 1),
            ],
            [
                Some((&[0xa5], &[0xa7])),
                Some((&[3], &[1])),
                Some((&[3], &[0])),
            ],
        ),
        Family::Sff8472 => (
            &[
                ((0x50, 0, 0, 0), 3),
                ((0xa0, 0, 0, 92), 0x40),
                ((0xa0, 0, 0, 93), 0x40),
                ((0xa0, 0, 0, 94), 0x0a),
                ((0xa2, 0, 0, 110), 0x98),
            ],
            [Some((&[0x98], &[0xd8])), None, None],
        ),
        _ => unreachable!(),
    };
    let mut handle = openxcvr::open_transport(
        ControlModule(cells.iter().copied().collect()),
        OpenOptions::default(),
    )
    .unwrap();
    let lanes = if family == Family::Sff8636 {
        ControlLanes::Lane(2)
    } else {
        ControlLanes::All
    };
    let cases = [
        (
            "tx_disable",
            Concept::TxDisableControl,
            handle.plan_tx_disable(lanes, true),
        ),
        (
            "low_power",
            Concept::LowPowerControl,
            handle.plan_low_power(false),
        ),
        ("reset", Concept::SoftwareResetControl, handle.plan_reset()),
    ];
    let readback = |values: &[u8]| values.iter().map(|&byte| vec![byte]).collect::<Vec<_>>();
    if family == Family::Sff8636 {
        let plan = handle.plan_tx_disable(ControlLanes::Lane(1), true).unwrap();
        assert!(
            !plan.check(&readback(&[0xa5])),
            "already satisfied at acquisition"
        );
    }
    cases
        .into_iter()
        .zip(readbacks)
        .map(|((name, concept, result), evidence)| {
            let canonical = match (result, evidence) {
                (Ok(plan), Some((before, after))) => {
                    assert!(plan.check(&readback(after)), "{family:?}/{name}");
                    assert!(!plan.check(&readback(before)), "{family:?}/{name}");
                    control_wire::encode(concept, &plan).unwrap()
                }
                (Err(e), None) => {
                    assert_eq!(e.kind(), ErrorKind::Unsupported);
                    assert_eq!(e.subject(), Some(concept.name()));
                    json::error(&e)
                }
                (result, _) => panic!("{family:?}/{name}: unexpected {result:?}"),
            };
            (name, canonical)
        })
        .collect()
}

fn writing_requested() -> bool {
    std::env::var(WRITE_MODE).ok().as_deref() == Some("write")
}

struct CorpusFault {
    kind: &'static str,
    path: PathBuf,
    detail: String,
}

fn require_golden(result: Result<(), CorpusFault>) {
    if let Err(fault) = result {
        panic!(
            "{}: {} ({})",
            fault.path.display(),
            fault.detail,
            fault.kind
        );
    }
}

fn commit_golden(path: &Path, expected: &str, write: bool) -> Result<(), CorpusFault> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(CorpusFault {
                kind: "unrelated",
                path: path.to_path_buf(),
                detail: "expected a regular golden file; left in place".into(),
            });
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("{}: {e}", path.display()),
    }
    if write {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|e| panic!("{}: {e}", parent.display()));
        }
        fs::write(path, expected).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }
    let committed = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(source) => {
            return Err(CorpusFault {
                kind: "missing",
                path: path.to_path_buf(),
                detail: format!(
                    "{source}; regenerate with tools/regen-unified-goldens.sh and commit the result"
                ),
            });
        }
    };
    if committed != expected.as_bytes() {
        return Err(CorpusFault {
            kind: "stale",
            path: path.to_path_buf(),
            detail: format!(
                "got {}, want {}; read-only check left the file unchanged. Regenerate with tools/regen-unified-goldens.sh (never edit it)",
                String::from_utf8_lossy(&committed),
                expected
            ),
        });
    }
    Ok(())
}

fn corpus_owned(name: &str) -> bool {
    matches!(
        name,
        "control.tx_disable.json" | "control.low_power.json" | "control.reset.json"
    ) || (name.starts_with("stepper.") && name.ends_with(".json"))
        || name.ends_with(".identity.json")
        || name.ends_with(".media.json")
        || name.ends_with(".readings.json")
        || name.ends_with(".health.json")
        || name.ends_with(".status.json")
        || name.ends_with(".latched_flags.json")
        || name.ends_with(".monitoring.json")
        || name.ends_with(".firmware.json")
        || name.ends_with(".summary.json")
        || name.ends_with(".open-error.json")
        || [
            ".field.json",
            ".field_clearing.json",
            ".raw_page.json",
            ".raw_page_clearing.json",
            ".family.json",
            ".family_clearing.json",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

fn list_dir(dir: &Path) -> Vec<(String, fs::FileType)> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => panic!("{}: {e}", dir.display()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let file_name = entry.file_name();
        let name = file_name
            .to_str()
            .unwrap_or_else(|| panic!("{}: non-UTF-8 golden name", dir.display()))
            .to_owned();
        let file_type = entry
            .file_type()
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        names.push((name, file_type));
    }
    names.sort_by(|left, right| left.0.cmp(&right.0));
    names
}

/// Read-only mode rejects every unexpected name and deletes nothing. Write
/// mode prunes only regular recognized area and strict-open goldens
/// files in this directory, then refuses anything else without removing it.
fn reconcile_dir(dir: &Path, expected: &[String], write: bool) -> Result<(), CorpusFault> {
    if write {
        for (name, file_type) in list_dir(dir) {
            if expected.iter().any(|item| item == &name)
                || !corpus_owned(&name)
                || !file_type.is_file()
            {
                continue;
            }
            let stale = dir.join(&name);
            fs::remove_file(&stale).unwrap_or_else(|e| panic!("{}: {e}", stale.display()));
            eprintln!("pruned stale golden {}", stale.display());
        }
    }
    for (name, file_type) in list_dir(dir) {
        if expected.iter().any(|item| item == &name) {
            continue;
        }
        let path = dir.join(&name);
        if corpus_owned(&name) && (file_type.is_file() || !write) {
            return Err(CorpusFault {
                kind: "extra",
                path,
                detail: format!("{name} matches no fixture; read-only check does not remove it"),
            });
        }
        let why = if corpus_owned(&name) {
            format!("{name} is not a regular file; left in place")
        } else {
            format!("{name} is not a corpus golden; left in place")
        };
        return Err(CorpusFault {
            kind: "unrelated",
            path,
            detail: why,
        });
    }
    Ok(())
}

fn require_real_dir_if_present(path: &Path) {
    match fs::symlink_metadata(path) {
        Ok(metadata) => assert!(
            metadata.is_dir(),
            "{}: not a real directory",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("{}: {e}", path.display()),
    }
}

fn check_family(family: Family) {
    let corpus = fixtures(family);
    let root = golden_root();
    let dir = root.join(family_name(family));
    require_real_dir_if_present(&root);
    require_real_dir_if_present(&dir);
    let write = writing_requested();
    let mut expected = Vec::new();
    let mut areas = 0usize;
    let mut summaries = 0usize;
    let mut low_level = 0usize;
    let mut rejected = 0usize;
    for fixture in &corpus {
        let stem = fixture
            .stem
            .file_name()
            .and_then(|n| n.to_str())
            .expect("UTF-8 fixture stem");
        let mut check = |suffix, bytes: &str| {
            let name = format!("{stem}.{suffix}.json");
            require_golden(commit_golden(&dir.join(&name), bytes, write));
            expected.push(name);
        };
        for (suffix, value) in low_level_goldens(fixture, stem) {
            check(suffix, &value);
            low_level += 1;
        }
        match outcome(fixture) {
            Outcome::Opened {
                areas: results,
                summary,
            } => {
                check("summary", &summary);
                summaries += 1;
                for (area, bytes) in results {
                    check(area.name(), &bytes);
                    areas += 1;
                }
            }
            Outcome::Rejected(bytes) => {
                check("open-error", &bytes);
                rejected += 1;
            }
        }
    }
    for (name, bytes) in control_goldens(family) {
        let name = format!("control.{name}.json");
        require_golden(commit_golden(&dir.join(&name), &bytes, write));
        expected.push(name);
    }
    if family == Family::Cmis {
        for (name, bytes) in procedure_goldens::sequences() {
            require_golden(commit_golden(&dir.join(&name), &bytes, write));
            expected.push(name);
        }
    }
    require_golden(reconcile_dir(&dir, &expected, write));
    eprintln!(
        "unified goldens {}: {} fixtures, {} area results, {} summaries, {} low-level outcomes, {} refused opens",
        family_name(family),
        corpus.len(),
        areas,
        summaries,
        low_level,
        rejected
    );
}

#[test]
fn cmis_unified_goldens() {
    check_family(Family::Cmis);
}

#[test]
fn sff8636_unified_goldens() {
    check_family(Family::Sff8636);
}

#[test]
fn sff8472_unified_goldens() {
    check_family(Family::Sff8472);
}

/// The corpus root holds this directory's documents and per-family golden
/// directories only.
#[test]
fn corpus_root_holds_no_stray_files() {
    let root = golden_root();
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        // The per-family tests already demand their directories; an absent
        // root cannot hold stray files.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => panic!("{}: {e}", root.display()),
    };
    for entry in entries {
        let name = entry.unwrap().file_name();
        let name = name.to_str().expect("golden names are UTF-8");
        let known = name == "README.md"
            || (["cmis", "sff-8636", "sff-8472"].contains(&name)
                && fs::symlink_metadata(root.join(name))
                    .map(|m| m.is_dir())
                    .unwrap_or(false));
        assert!(known, "{}: unexpected corpus entry {name}", root.display());
    }
}

/// Synthetic count, not a date read from a module. `date_code.year` is only
/// the count-typed carrier shared with the other language vectors.
#[test]
fn synthetic_count_above_two53_encodes_exact_binary64_integer() {
    let standard = Standard {
        family: Family::Cmis,
        reported_revision: 0x53,
        decoded_revision: Rev::CMIS_5_3,
        assumed: false,
    };
    let encoded = json::concept(Concept::DateCodeYear, standard, &Value::Count(1u64 << 60))
        .unwrap_or_else(|error| panic!("synthetic Count(1<<60) encode: {error:?}"));
    assert_eq!(
        encoded,
        "{\"concept\":\"date_code.year\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"5.3\",\"family\":\"cmis\",\"reported_revision\":83},\"value\":1152921504606847000}",
        "wire spelling of synthetic Value::Count(1<<60); typed value is 1152921504606846976, not a module date"
    );
}

fn scratch_root() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "openxcvr-unified-golden-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(false)
        .create(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    path
}

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn case_dir(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    dir
}

fn file_bytes(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Same reconciliation the corpus uses, pointed at an isolated directory.
/// Read-only calls must not mutate. Write mode may delete only regular
/// corpus-owned names. The mode argument is explicit, so an inherited
/// `OPENXCVR_UNIFIED_GOLDENS=write` does not force a write here; the shell
/// `--check` is what clears that variable before cargo.
#[test]
fn reconcile_scratch_reports_stale_missing_and_extra_without_touching_the_corpus() {
    let scratch = scratch_root();
    let _guard = RemoveOnDrop(scratch.clone());
    assert_ne!(
        scratch,
        golden_root(),
        "scratch reconciliation must not use the real corpus"
    );

    let missing = case_dir(&scratch, "missing").join("absent.media.json");
    let missing_fault = commit_golden(&missing, "wanted", false).expect_err("missing golden");
    assert_eq!(missing_fault.kind, "missing", "{}", missing_fault.detail);
    assert!(!missing.exists(), "read-only missing check created a file");
    require_golden(commit_golden(&missing, "wanted", true));
    assert_eq!(file_bytes(&missing), b"wanted");

    let stale_path = case_dir(&scratch, "stale").join("one.media.json");
    fs::write(&stale_path, b"old").unwrap();
    let stale_fault = commit_golden(&stale_path, "new", false).expect_err("stale golden");
    assert_eq!(stale_fault.kind, "stale", "{}", stale_fault.detail);
    assert_eq!(
        file_bytes(&stale_path),
        b"old",
        "read-only stale check rewrote the file"
    );
    require_golden(commit_golden(&stale_path, "new", true));
    assert_eq!(file_bytes(&stale_path), b"new");

    let extra_dir = case_dir(&scratch, "extra");
    let kept = extra_dir.join("kept.identity.json");
    let retired = extra_dir.join("retired.identity.json");
    let retired_error = extra_dir.join("retired.open-error.json");
    let retired_media = extra_dir.join("retired.media.json");
    fs::write(&kept, b"kept").unwrap();
    fs::write(&retired_media, b"media").unwrap();
    fs::write(&retired_error, b"error").unwrap();
    let expected = vec!["kept.identity.json".to_owned()];
    let inherited_write = writing_requested();
    let extra_fault =
        reconcile_dir(&extra_dir, &expected, false).expect_err("read-only extra golden");
    assert_eq!(extra_fault.kind, "extra", "{}", extra_fault.detail);
    assert_eq!(file_bytes(&retired_media), b"media");
    assert_eq!(file_bytes(&retired_error), b"error");
    assert_eq!(
        file_bytes(&kept),
        b"kept",
        "forced read-only mutated the directory (inherited write mode: {inherited_write})"
    );
    fs::write(&retired, b"retired").unwrap();
    require_golden(reconcile_dir(&extra_dir, &expected, true));
    assert!(
        !retired_media.exists(),
        "writer left a retired media golden"
    );
    assert!(!retired.exists(), "writer left a retired identity golden");
    assert!(
        !retired_error.exists(),
        "writer left a retired open-error golden"
    );
    assert_eq!(file_bytes(&kept), b"kept");

    let foreign_dir = case_dir(&scratch, "foreign");
    let notes = foreign_dir.join("notes.txt");
    let also_retired = foreign_dir.join("also.identity.json");
    fs::write(&notes, b"keep me").unwrap();
    fs::write(&also_retired, b"prune me").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("notes.txt", foreign_dir.join("link.media.json"))
        .unwrap_or_else(|e| panic!("symlink: {e}"));
    fs::create_dir(foreign_dir.join("nested.media.json")).unwrap();
    fs::write(
        foreign_dir.join("nested.media.json").join("inside"),
        b"stay",
    )
    .unwrap();
    #[cfg(unix)]
    assert_eq!(
        commit_golden(&foreign_dir.join("link.media.json"), "do not follow", true)
            .expect_err("expected golden cannot be a symlink")
            .kind,
        "unrelated"
    );
    let foreign = reconcile_dir(&foreign_dir, &[], true).expect_err("unrelated entry");
    assert_eq!(foreign.kind, "unrelated", "{}", foreign.detail);
    assert_eq!(file_bytes(&notes), b"keep me");
    assert!(
        !also_retired.exists(),
        "writer should still prune a regular corpus file"
    );
    #[cfg(unix)]
    assert!(
        foreign_dir
            .join("link.media.json")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink(),
        "writer removed a non-regular corpus-named entry"
    );
    assert_eq!(
        file_bytes(&foreign_dir.join("nested.media.json").join("inside")),
        b"stay"
    );
}
