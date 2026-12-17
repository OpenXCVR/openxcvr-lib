//! Fixture and transport-contract witnesses for the source-plus-standard handle.
use openxcvr::{
    core::{
        error::ModuleError,
        rev::{Family, Rev},
        transport::{BufTransport, Transport},
        types::management::Range,
    },
    xcvr::{
        open_bytes, open_path, open_transport,
        pure::{check_passive, Reason, Support},
        Bytes, Concept, ErrorKind, Identity, OpenOptions, Standard, Xcvr,
    },
    Module, UnifiedModule, VendorInfo,
};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

const CMIS: &str = "cmis/fboss-cmis-5-3-osfp-800g-zr";
const QSFP: &str = "sff-8636/finisar-ftlc9551repm-100g-sr4";
const SFP: &str = "sff-8472/finisar-ftlx8571d3bcl-mup0wb0";
fn fixture(stem: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(stem)
}
fn file(stem: &str, label: &str) -> PathBuf {
    fixture(&format!("{stem}.{label}.bin"))
}
fn load(stem: &str, label: &str) -> Vec<u8> {
    std::fs::read(file(stem, label)).unwrap()
}
fn pages(stem: &str) -> Vec<(String, Vec<u8>)> {
    let prefix = fixture(stem);
    let name = prefix.file_name().unwrap().to_str().unwrap();
    let mut parts = Vec::new();
    for entry in std::fs::read_dir(prefix.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        let filename = path.file_name().unwrap().to_str().unwrap();
        if let Some(label) = filename
            .strip_prefix(&format!("{name}."))
            .and_then(|s| s.strip_suffix(".bin"))
        {
            parts.push((label.into(), std::fs::read(path).unwrap()));
        }
    }
    parts.sort();
    parts
}
fn dense(parts: &[(String, Vec<u8>)]) -> Vec<u8> {
    if let Some((_, base)) = parts.iter().find(|(label, _)| label == "a0h") {
        let mut image = base.clone();
        image.resize(256, 0);
        if let Some((_, diag)) = parts.iter().find(|(label, _)| label == "a2h") {
            image.extend(diag);
        }
        return image;
    }
    let mut image = parts
        .iter()
        .find(|(label, _)| label == "lower")
        .unwrap()
        .1
        .clone();
    image.resize(128, 0);
    for (label, data) in parts.iter().filter(|(label, _)| label.starts_with("page-")) {
        let page = usize::from_str_radix(&label[5..7], 16).unwrap();
        let start = 128 + page * 128;
        image.resize(image.len().max(start + data.len()), 0);
        image[start..start + data.len()].copy_from_slice(data);
    }
    image
}
fn open_pages(parts: &[(String, Vec<u8>)]) -> Xcvr {
    let borrowed = parts
        .iter()
        .map(|(s, b)| (s.as_str(), b.as_slice()))
        .collect::<Vec<_>>();
    open_bytes(Bytes::Pages(&borrowed), OpenOptions::default()).unwrap()
}
fn result(mut h: Xcvr) -> (Standard, Identity) {
    (h.standard(), h.identity().unwrap())
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "openxcvr-unified-handle-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                // Left behind by a killed run whose process ID was reused.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{}: {error}", dir.display()),
            }
        }
    }
    fn copy(&self, stem: &str, name: &str) {
        for (label, data) in pages(stem) {
            std::fs::write(self.0.join(format!("{name}.{label}.bin")), data).unwrap();
        }
        std::fs::write(self.0.join(format!("{name}.md")), b"ignored fixture notes").unwrap();
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn temp_directories_are_unique_and_cleaned_up() {
    let first_path;
    let second_path;
    {
        let first = Temp::new();
        let second = Temp::new();
        assert_ne!(first.0, second.0);
        for dir in [&first.0, &second.0] {
            assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
            assert!(dir.is_dir());
        }
        first_path = first.0.clone();
        second_path = second.0.clone();
    }
    assert!(!first_path.exists());
    assert!(!second_path.exists());
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    slave: u8,
    page: u8,
    bank: u8,
    offset: u8,
    len: usize,
}
#[derive(Default)]
struct Calls {
    reads: Vec<Read>,
    writes: usize,
    probes: usize,
    fail: bool,
}
struct Counting<T> {
    inner: T,
    calls: Rc<RefCell<Calls>>,
}
impl<T: Transport> Transport for Counting<T> {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let mut calls = self.calls.borrow_mut();
        calls.reads.push(Read {
            slave,
            page,
            bank,
            offset,
            len: buf.len(),
        });
        if calls.fail {
            return Err(ModuleError::Io("bus stuck: injected read failure".into()));
        }
        drop(calls);
        self.inner.read(slave, page, bank, offset, buf)
    }
    fn write(&mut self, a: u8, p: u8, b: u8, o: u8, data: &[u8]) -> Result<(), ModuleError> {
        self.calls.borrow_mut().writes += 1;
        self.inner.write(a, p, b, o, data)
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        self.calls.borrow_mut().probes += 1;
        self.inner.probe()
    }
}
// Independent SFP address witness: permits 0x50 only for the initial
// identifier probe and serves A0h and A2h from separate windows.
struct SfpImage {
    a0: Vec<u8>,
    a2: Vec<u8>,
    initial: bool,
}
impl Transport for SfpImage {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((page, bank), (0, 0));
        let data = match slave {
            0x50 if self.initial && offset == 0 && buf.len() == 2 => {
                self.initial = false;
                &self.a0
            }
            0xa0 => &self.a0,
            0xa2 => &self.a2,
            _ => panic!("incorrect SFP slave 0x{slave:02x}"),
        };
        buf.copy_from_slice(&data[usize::from(offset)..usize::from(offset) + buf.len()]);
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}
fn counting(stem: &str) -> (Xcvr, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    let opts = OpenOptions::default();
    let h = if stem == SFP {
        open_transport(
            Counting {
                inner: SfpImage {
                    a0: load(stem, "a0h"),
                    a2: load(stem, "a2h"),
                    initial: true,
                },
                calls: calls.clone(),
            },
            opts,
        )
    } else {
        open_transport(
            Counting {
                inner: BufTransport::from_slice(&dense(&pages(stem))),
                calls: calls.clone(),
            },
            opts,
        )
    }
    .unwrap();
    (h, calls)
}
fn assert_vendor(identity: &Identity, vendor: &VendorInfo, form: &str) {
    assert_eq!(identity.vendor_name.as_deref(), Some(vendor.name.as_str()));
    assert_eq!(
        identity.part_number.as_deref(),
        Some(vendor.part_number.as_str())
    );
    assert_eq!(
        identity.hardware_revision.as_deref(),
        Some(vendor.rev.as_str())
    );
    assert_eq!(
        identity.serial_number.as_deref(),
        Some(vendor.serial_number.as_str())
    );
    let oui = vendor
        .oui
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    assert_eq!(identity.vendor_oui.as_deref(), Some(oui.as_str()));
    let date = identity.date_code.as_ref().unwrap();
    assert_eq!(
        date.year,
        Some(2000 + vendor.date_code[..2].parse::<u64>().unwrap())
    );
    assert_eq!(
        date.month,
        Some(vendor.date_code[2..4].parse::<u64>().unwrap())
    );
    assert_eq!(
        date.day,
        Some(vendor.date_code[4..6].parse::<u64>().unwrap())
    );
    assert_eq!(
        date.lot.as_deref(),
        vendor.date_code.get(6..).filter(|s| !s.is_empty())
    );
    assert_eq!(
        identity.form_factor.as_ref().unwrap().value.unwrap().name(),
        form
    );
}

#[test]
#[allow(deprecated)]
fn fixture_identities_and_standards_match_family_adapters() {
    for (stem, family, rev, form) in [
        (CMIS, Family::Cmis, Rev::CMIS_5_3, "osfp"),
        (QSFP, Family::Sff8636, Rev::SFF8636_2_5, "qsfp28_sff8636"),
        (SFP, Family::Sff8472, Rev::SFF8472_10_2, "sfp_sff8472"),
    ] {
        let module = match family {
            Family::Cmis => UnifiedModule::open_custom(
                openxcvr::CmisModule::new(BufTransport::from_slice(&dense(&pages(stem)))).unwrap(),
            ),
            Family::Sff8636 => UnifiedModule::open_sff8636_mmap(
                file(stem, "lower"),
                file(stem, "page-00h"),
                file(stem, "page-01h"),
                file(stem, "page-02h"),
                file(stem, "page-03h"),
            )
            .unwrap(),
            _ => UnifiedModule::open_sff8472_mmap(file(stem, "a0h"), file(stem, "a2h")).unwrap(),
        };
        let label = if family == Family::Sff8472 {
            "a0h"
        } else {
            "lower"
        };
        let (standard, identity) =
            result(open_path(file(stem, label), OpenOptions::default()).unwrap());
        let byte = load(stem, label)[if family == Family::Sff8472 { 94 } else { 1 }];
        assert_eq!(
            standard,
            Standard {
                family,
                reported_revision: byte,
                decoded_revision: rev,
                assumed: false
            }
        );
        assert_eq!(identity.standard, standard);
        assert_vendor(&identity, &module.vendor_info().unwrap(), form);
    }
}

#[test]
#[allow(deprecated)]
fn flat_transport_preserves_sfp_identity_but_refuses_diagnostics() {
    let stem = "sff-8472/synthetic-sfp28-25g-sr";
    let capture = UnifiedModule::open_sff8472_mmap(file(stem, "a0h"), file(stem, "a2h")).unwrap();
    assert_eq!(capture.temperature_celsius().unwrap(), Some(30.0));

    let a0h = load(stem, "a0h");
    let concatenated = dense(&pages(stem));
    // Even a 512-byte slice with A2h bytes appended is not an A0h/A2h transport.
    for image in [&a0h, &concatenated] {
        let mut transport = BufTransport::from_slice(image);
        let detected = openxcvr::unified::detect(&mut transport).unwrap();
        assert_eq!(detected.kind, openxcvr::unified::SpecKind::Sff8472);
        assert_eq!(detected.rev, Rev::SFF8472_10_4);

        let mut handle =
            open_transport(BufTransport::from_slice(image), OpenOptions::default()).unwrap();
        assert_eq!(
            handle.identity().unwrap().vendor_name.as_deref(),
            Some("OPENXCVR")
        );

        let adapter = openxcvr::Sff8472Module::open(transport).unwrap();
        assert_eq!(adapter.detected_rev(), Some(Rev::SFF8472_10_4));
        assert_eq!(adapter.identifier().unwrap(), capture.identifier().unwrap());
        let reading = adapter.temperature_celsius();
        assert!(
            matches!(reading, Err(ModuleError::Io(_))),
            "flat transport with {} bytes returned {reading:?}",
            image.len()
        );
    }
}

#[test]
fn all_opening_layouts_are_identical_for_every_family() {
    for stem in [CMIS, QSFP, SFP] {
        let parts = pages(stem);
        let expected = result(open_pages(&parts));
        let options = OpenOptions::default();
        assert_eq!(result(open_path(fixture(stem), options).unwrap()), expected);
        let sibling = if stem == SFP { "a2h" } else { "page-01h" };
        assert_eq!(
            result(open_path(file(stem, sibling), options).unwrap()),
            expected
        );
        let temp = Temp::new();
        temp.copy(stem, "capture");
        assert_eq!(result(open_path(&temp.0, options).unwrap()), expected);
        let image = dense(&parts);
        assert_eq!(
            result(open_bytes(Bytes::Flat(&image), options).unwrap()),
            expected
        );
        std::fs::write(temp.0.join("dense.bin"), &image).unwrap();
        assert_eq!(
            result(open_path(temp.0.join("dense.bin"), options).unwrap()),
            expected
        );
        let dense_dir = Temp::new();
        std::fs::write(dense_dir.0.join("capture.bin"), &image).unwrap();
        assert_eq!(result(open_path(&dense_dir.0, options).unwrap()), expected);
        let (handle, calls) = counting(stem);
        assert_eq!(result(handle), expected);
        assert_eq!((calls.borrow().writes, calls.borrow().probes), (0, 0));
        if stem == SFP {
            let reads = &calls.borrow().reads;
            assert_eq!(
                reads[0],
                Read {
                    slave: 0x50,
                    page: 0,
                    bank: 0,
                    offset: 0,
                    len: 2
                }
            );
            assert_eq!(
                reads[1],
                Read {
                    slave: 0xa0,
                    page: 0,
                    bank: 0,
                    offset: 94,
                    len: 1
                }
            );
            assert!(reads[2..].iter().all(|r| r.slave == 0xa0));
        }
    }
}

#[test]
fn identity_is_passive_minimal_and_reacquired_without_a_cache() {
    let (mut h, calls) = counting(CMIS);
    calls.borrow_mut().reads.clear();
    let first = h.identity().unwrap();
    let reads = calls.borrow().reads.clone();
    assert!(!reads.is_empty());
    for read in &reads {
        let range = Range {
            address: read.slave,
            bank: read.bank,
            page: read.page,
            offset: read.offset,
            len: read.len as u16,
        };
        assert!(check_passive(h.standard(), &[range]).is_ok());
        assert_eq!((read.slave, read.bank, read.page), (0x50, 0, 0));
        for offset in usize::from(read.offset)..usize::from(read.offset) + read.len {
            assert!(
                offset <= 1 || (129..200).contains(&offset),
                "unrequested byte {offset}"
            );
            assert_ne!(offset, 8, "CMIS 5.3 clear-on-read byte");
        }
    }
    assert_eq!(h.identity().unwrap(), first);
    let calls = calls.borrow();
    assert_eq!(
        calls.reads.len(),
        reads.len() * 2,
        "each call must read again"
    );
    assert_eq!(&calls.reads[reads.len()..], reads.as_slice());
    assert_eq!((calls.writes, calls.probes), (0, 0));
}

#[test]
fn capabilities_and_supports_read_advertisements_never_data() {
    let (mut h, calls) = counting(QSFP);
    calls.borrow_mut().reads.clear();
    h.capabilities().unwrap();
    let reads = calls.borrow().reads.clone();
    assert!(!reads.is_empty());
    // SFF-8636 revision byte plus CLEI and page-02h advertisement bytes.
    assert!(reads.iter().any(|r| r.offset == 195));
    for read in reads {
        assert_eq!(
            (read.slave, read.page, read.bank, read.len),
            (0x50, 0, 0, 1)
        );
        assert!([1, 129, 195].contains(&read.offset));
    }
    calls.borrow_mut().reads.clear();
    h.supports(Concept::Clei).unwrap();
    assert!(calls
        .borrow()
        .reads
        .iter()
        .all(|r| r.page == 0 && [1, 129, 195].contains(&r.offset) && r.len == 1));
    calls.borrow_mut().reads.clear();
    assert_eq!(h.supports(Concept::VendorName).unwrap(), Support::Supported);
    assert!(calls
        .borrow()
        .reads
        .iter()
        .all(|r| r.page == 0 && r.offset == 1 && r.len == 1));
    assert_eq!((calls.borrow().writes, calls.borrow().probes), (0, 0));
}

fn assert_support(h: &mut Xcvr, concept: Concept, expected: Support) {
    assert_eq!(h.supports(concept).unwrap(), expected, "{concept:?}");
    let bulk = h.capabilities().unwrap();
    assert_eq!(
        bulk.iter().find(|c| c.concept == concept).unwrap().support,
        expected,
        "{concept:?} in capabilities()"
    );
}

#[test]
fn missing_pages_and_short_images_are_absent_not_transport_failures() {
    let lower = load(CMIS, "lower");
    for mut h in [
        open_bytes(Bytes::Pages(&[("lower", &lower)]), OpenOptions::default()).unwrap(),
        open_bytes(Bytes::Flat(&lower), OpenOptions::default()).unwrap(),
    ] {
        let identity = h.identity().unwrap();
        assert!(identity.vendor_name.is_none());
        assert!(identity.part_number.is_none());
        assert_eq!(
            h.get(Concept::VendorName).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        assert_support(
            &mut h,
            Concept::VendorName,
            Support::Unsupported(Reason::NotSupplied),
        );
    }
    let temp = Temp::new();
    std::fs::write(temp.0.join("cmis.lower.bin"), &lower).unwrap();
    let mut h = open_path(temp.0.join("cmis.lower.bin"), OpenOptions::default()).unwrap();
    assert_support(
        &mut h,
        Concept::VendorName,
        Support::Unsupported(Reason::NotSupplied),
    );

    std::fs::write(temp.0.join("sfp.a0h.bin"), load(SFP, "a0h")).unwrap();
    let mut h = open_path(temp.0.join("sfp"), OpenOptions::default()).unwrap();
    assert!(h.identity().unwrap().vendor_name.is_some());
    assert_support(&mut h, Concept::VendorName, Support::Supported);
    assert_eq!(
        h.supports(Concept::Clei).unwrap(),
        Support::Unsupported(Reason::FamilyHasNone)
    );
}

#[test]
fn partial_upper_slice_only_supports_fields_whose_bytes_fit() {
    // The CMIS 5.3 VendorName field uses upper-page-00h indices 1..17.
    let options = OpenOptions::default();
    let lower = load(CMIS, "lower");
    let upper = load(CMIS, "page-00h");
    let mut complete = open_pages(&pages(CMIS));
    let expected_name = complete.get(Concept::VendorName).unwrap();
    let expected_identity = complete.identity().unwrap();
    assert!(expected_identity.vendor_name.is_some());
    assert!(expected_identity.part_number.is_some());
    assert_support(&mut complete, Concept::VendorName, Support::Supported);
    assert_support(&mut complete, Concept::PartNumber, Support::Supported);

    let short = &upper[..16];
    let mut h = open_bytes(Bytes::Flat(&[&lower, short].concat()), options).unwrap();
    assert_support(
        &mut h,
        Concept::VendorName,
        Support::Unsupported(Reason::NotSupplied),
    );
    assert_eq!(
        h.get(Concept::VendorName).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    assert!(h.identity().unwrap().vendor_name.is_none());

    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &upper[..17])]),
        options,
    )
    .unwrap();
    assert_support(&mut h, Concept::VendorName, Support::Supported);
    assert_support(
        &mut h,
        Concept::PartNumber,
        Support::Unsupported(Reason::NotSupplied),
    );
    assert_eq!(h.get(Concept::VendorName).unwrap(), expected_name);
    let identity = h.identity().unwrap();
    assert_eq!(identity.vendor_name, expected_identity.vendor_name);
    assert!(identity.part_number.is_none());
}

#[test]
fn missing_advertisement_is_not_a_negative_advertisement() {
    let lower = [0x11, 0x0a]; // SFF-8636 2.12
    let mut upper = [0; 68];
    upper[1] = 0x10; // CLEI present (byte 129)
    let hidden = upper;
    upper[67] = 0x80; // Page 02h present (byte 195)
    for (upper, supplied_data, expected, kind) in [
        (
            &hidden[..],
            false,
            Reason::NotAdvertised,
            ErrorKind::Unsupported,
        ),
        (
            &upper[..],
            false,
            Reason::NotSupplied,
            ErrorKind::NotSupplied,
        ),
        (
            &upper[..67],
            true,
            Reason::NotSupplied,
            ErrorKind::NotSupplied,
        ),
    ] {
        let mut pages = vec![("lower", &lower[..]), ("page-00h", upper)];
        if supplied_data {
            pages.push(("page-02h", b"ABCDEFGHIJ"));
        }
        let mut h = open_bytes(Bytes::Pages(&pages), OpenOptions::default()).unwrap();
        assert_support(&mut h, Concept::Clei, Support::Unsupported(expected));
        assert_eq!(h.get(Concept::Clei).unwrap_err().kind(), kind);
    }
}

#[test]
fn transport_failures_are_not_absence_and_name_the_exact_range() {
    let (mut h, calls) = counting(CMIS);
    calls.borrow_mut().fail = true;
    let error = h.identity().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Transport);
    let read = calls.borrow().reads.last().unwrap().clone();
    let subject = format!(
        "address=0x{:02x} bank={} page=0x{:02x} offset={} length={}",
        read.slave, read.bank, read.page, read.offset, read.len
    );
    assert_eq!(error.subject(), Some(subject.as_str()));
    assert!(error.message().contains("bus stuck: injected read failure"));
    assert_eq!((calls.borrow().writes, calls.borrow().probes), (0, 0));
    calls.borrow_mut().fail = false;
    assert!(h.identity().unwrap().vendor_name.is_some());
    let calls = Rc::new(RefCell::new(Calls {
        fail: true,
        ..Calls::default()
    }));
    let error = open_transport(
        Counting {
            inner: BufTransport::from_slice(&[]),
            calls,
        },
        OpenOptions::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert!(error.subject().unwrap().contains("offset=0 length=2"));
}

#[test]
fn unknown_revisions_and_identifiers_are_refused_with_explicit_opt_in_only() {
    for (stem, offset, unknown) in [(CMIS, 1, 0x55), (QSFP, 1, 0xff), (SFP, 94, 0xff)] {
        let mut image = dense(&pages(stem));
        image[offset] = unknown;
        let error = open_bytes(Bytes::Flat(&image), OpenOptions::default())
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::UnknownRevision);
        let mut h = open_bytes(
            Bytes::Flat(&image),
            OpenOptions::default().with_assume_nearest_revision(true),
        )
        .unwrap();
        assert!(h.standard().assumed);
        assert_eq!(h.standard().reported_revision, unknown);
        assert!(h.identity().unwrap().standard.assumed);
        assert!(h.identity().unwrap().vendor_name.is_some());
    }
    let error = open_bytes(
        Bytes::Flat(&[0xff, 0x53]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), ErrorKind::UnknownIdentifier);
}

#[test]
fn invalid_paths_and_ambiguous_directories_name_the_sources() {
    let temp = Temp::new();
    let nonexistent = temp.0.join("nonexistent");
    let error = open_path(&nonexistent, OpenOptions::default())
        .err()
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    assert_eq!(error.subject(), Some(nonexistent.to_str().unwrap()));
    let error = open_path(nonexistent.join("child"), OpenOptions::default())
        .err()
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    std::fs::write(temp.0.join("only.md"), b"not a capture").unwrap();
    assert_eq!(
        open_path(&temp.0, OpenOptions::default())
            .err()
            .unwrap()
            .kind(),
        ErrorKind::InvalidRequest
    );
    temp.copy(CMIS, "first");
    temp.copy(SFP, "second");
    let error = open_path(&temp.0, OpenOptions::default()).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    assert!(error.message().contains("first") && error.message().contains("second"));
}

#[test]
fn page_labels_are_exact_and_duplicates_or_mixed_layouts_are_invalid() {
    for pages in [
        vec![("page-0h", &[0u8][..])],
        vec![("page-FFh", &[0][..])],
        vec![("lower", &[0][..]), ("lower", &[0][..])],
        vec![("lower", &[0][..]), ("a0h", &[0][..])],
    ] {
        assert_eq!(
            open_bytes(Bytes::Pages(&pages), OpenOptions::default())
                .err()
                .unwrap()
                .kind(),
            ErrorKind::InvalidRequest
        );
    }
}

fn open_err(pages: &[(&str, &[u8])], options: OpenOptions) -> ErrorKind {
    match open_bytes(Bytes::Pages(pages), options) {
        Ok(mut h) => panic!("opened as {:?}", h.identity()),
        Err(error) => error.kind(),
    }
}

#[test]
fn labelled_pages_refuse_an_address_model_the_header_contradicts() {
    // A lone A0h whose header is CMIS 5.2 must not serve its upper half as
    // CMIS page 00h vendor data.
    let mut a0 = vec![0u8; 256];
    a0[..2].copy_from_slice(&[0x18, 0x52]);
    a0[129..145].copy_from_slice(b"UNRELATED_A0DATA");
    let (cmis_lower, cmis_upper) = (load(CMIS, "lower"), load(CMIS, "page-00h"));
    let (qsfp_lower, qsfp_upper) = (load(QSFP, "lower"), load(QSFP, "page-00h"));
    let cmis = [&cmis_lower[..], &cmis_upper].concat();
    let qsfp = [&qsfp_lower[..], &qsfp_upper].concat();
    let sfp = load(SFP, "a0h");
    let a2 = load(SFP, "a2h");
    let refused: [&[(&str, &[u8])]; 9] = [
        &[("a0h", &a0)],
        &[("a0h", &cmis)],
        &[("a0h", &cmis), ("a2h", &a2)],
        &[("a0h", &qsfp)],
        &[("a2h", &a2), ("a0h", &qsfp[..2])],
        &[("lower", &sfp)],
        &[("lower", &sfp), ("page-00h", &cmis_upper)],
        &[("page-00h", &cmis_upper), ("lower", &sfp[..2])],
        &[("lower", &[0x02, 0x00])],
    ];
    let mut accepted = Vec::new();
    for (case, pages) in refused.into_iter().enumerate() {
        for options in [
            OpenOptions::default(),
            OpenOptions::default().with_assume_nearest_revision(true),
        ] {
            match open_bytes(Bytes::Pages(pages), options) {
                Err(error) if error.kind() == ErrorKind::InvalidRequest => {}
                outcome => accepted.push(format!(
                    "case {case} {options:?}: {:?}",
                    outcome.map(|h| h.standard())
                )),
            }
        }
    }
    assert!(accepted.is_empty(), "{accepted:#?}");
}

#[test]
fn labelled_pages_keep_matching_partial_short_and_unknown_headers() {
    let options = OpenOptions::default();
    let opted = options.with_assume_nearest_revision(true);
    // A partial A0h ending at the SFF-8472 compliance byte 94.
    let mut sfp = load(SFP, "a0h")[..95].to_vec();
    sfp[94] = 0x0A;
    let mut h = open_bytes(Bytes::Pages(&[("a0h", &sfp)]), options).unwrap();
    assert_eq!(h.standard().family, Family::Sff8472);
    assert_eq!(h.standard().decoded_revision, Rev::SFF8472_12_5);
    assert!(h.identity().unwrap().vendor_name.is_some());
    let h = open_bytes(Bytes::Pages(&[("lower", &[0x18, 0x52])]), options).unwrap();
    assert_eq!(h.standard().decoded_revision, Rev::CMIS_5_2);
    let h = open_bytes(Bytes::Pages(&[("lower", &[0x11, 0x0a])]), options).unwrap();
    assert_eq!(h.standard().family, Family::Sff8636);

    // A header shorter than two bytes, or none, is not a mismatch.
    for pages in [
        &[("a0h", &[0x18][..])][..],
        &[("lower", &[0x03][..])],
        &[("a0h", &[][..])],
        &[("a2h", &[0x18, 0x52][..])],
        &[("page-00h", &[0x03, 0x04][..])],
        &[],
    ] {
        assert_eq!(open_err(pages, options), ErrorKind::NotSupplied);
    }

    // Unknown identifiers keep their own error under either label.
    for label in ["a0h", "lower"] {
        for options in [options, opted] {
            assert_eq!(
                open_err(&[(label, &[0xff, 0x53])], options),
                ErrorKind::UnknownIdentifier
            );
        }
    }

    // A matching label with an unknown revision is still a revision decision.
    let mut sfp = load(SFP, "a0h");
    sfp[94] = 0xff;
    let mut cmis = load(CMIS, "lower");
    cmis[1] = 0x55;
    for (label, data) in [("a0h", &sfp), ("lower", &cmis)] {
        assert_eq!(
            open_err(&[(label, data)], options),
            ErrorKind::UnknownRevision
        );
        let h = open_bytes(Bytes::Pages(&[(label, data)]), opted).unwrap();
        assert!(h.standard().assumed);
    }
}

#[test]
fn get_vendor_name_reads_only_the_named_value_and_revision_gate() {
    let (mut h, calls) = counting(CMIS);
    calls.borrow_mut().reads.clear();
    let vendor = h.get(Concept::VendorName).unwrap();
    assert_eq!(vendor.concept, Concept::VendorName);
    assert_eq!(vendor.standard, h.standard());
    assert_eq!(vendor.value, openxcvr::xcvr::Value::Text("METAZR".into()));
    let calls = calls.borrow();
    assert_eq!(
        calls.reads,
        [
            Read {
                slave: 0x50,
                page: 0,
                bank: 0,
                offset: 1,
                len: 1
            },
            Read {
                slave: 0x50,
                page: 0,
                bank: 0,
                offset: 129,
                len: 16
            },
        ]
    );
    assert_eq!((calls.writes, calls.probes), (0, 0));
}

#[test]
fn get_date_code_reads_only_the_named_record_and_revision_gate() {
    let (mut h, calls) = counting(CMIS);
    calls.borrow_mut().reads.clear();
    h.get(Concept::DateCode).unwrap();
    let calls = calls.borrow();
    assert_eq!(
        calls.reads,
        [(1, 1), (182, 8)].map(|(offset, len)| Read {
            slave: 0x50,
            page: 0,
            bank: 0,
            offset,
            len,
        })
    );
    assert_eq!((calls.writes, calls.probes), (0, 0));
}

#[cfg(unix)]
#[test]
fn os_read_errors_are_transport_errors_not_invalid_requests_or_absence() {
    let temp = Temp::new();
    let path = temp.0.join("unreadable.bin");
    // A Unix socket exists and can be stat'ed, but cannot be read as a file.
    // Unlike chmod this witness is deterministic even for a privileged runner.
    let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let error = open_path(&path, OpenOptions::default()).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert_eq!(error.subject(), Some(path.to_str().unwrap()));
}
